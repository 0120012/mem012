// What：承载 search_memory 搜索工具入口。
// Why：先把工具路由接通，后续查询逻辑集中在独立模块里迭代。
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use serde::Deserialize;
use sqlx::Row;

type ToolResult<T> = Result<T, Box<dyn std::error::Error>>;

// 候选预算独立于最终 limit；在小规模 tune 验收后冻结，质量范围见验收记录。
const CANDIDATE_BUDGET: i32 = 40;
// Why：限制超长正文参与初排 similarity 的前缀长度，封顶大文档 CPU 开销，长文终排仍由 rerank 决定。
const CONTENT_SIMILARITY_PREFIX_CHARS: usize = 4000;
const FIELD_COLUMNS: [(&str, &str); 5] = [
    ("title", "title_text"),
    ("summary", "summary_text"),
    ("keywords", "keywords_text"),
    ("content", "content_text"),
    ("recall_when", "recall_when_text"),
];
// Why：OR 链将巨型 content_text 置末，命中短字段时短路跳过 TOAST 解压。
const SHORT_CIRCUIT_FIELDS: [(&str, &str); 5] = [
    ("title", "m.title_text"),
    ("summary", "m.summary_text"),
    ("keywords", "m.keywords_text"),
    ("recall_when", "m.recall_when_text"),
    ("content", "m.content_text"),
];

#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchRequest {
    query: Option<String>,
    limit: Option<i32>,
    terms: Option<SearchTerms>,
    filters: Option<Vec<String>>,
}

#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchTerms {
    include: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
}

#[allow(dead_code)]
struct SearchPlan {
    query: String,
    semantic_query: String,
    effective_limit: i32,
    fields: Vec<String>,
    terms: SearchTermsPlan,
}

#[allow(dead_code)]
struct SearchTermsPlan {
    all: Vec<String>,
    none: Vec<String>,
    any: Vec<String>,
}

#[allow(dead_code)]
struct SearchCandidate {
    memory_uuid: String,
    title_norm: String,
    status: String,
    summary: String,
    content_preview: Option<String>,
    matched_fields: Vec<String>,
    score: f32,
    updated_at: String,
    vector_range: Vec<(usize, usize)>,
    rerank_document: String,
}

fn format_rerank_document(
    fields: &[String],
    title: &str,
    summary: &str,
    keywords: &str,
    content: &str,
    recall_when: &str,
) -> String {
    // What：按 plan.fields 顺序与标签格式组装单条候选的重排文档。
    // Why：在两路召回时直接随查询结果构造，省去独立的跨洋回查 RTT 并保持与原文档逐字节一致。
    ["title", "summary", "keywords", "content", "recall_when"]
        .into_iter()
        .zip([title, summary, keywords, content, recall_when])
        .filter(|(name, _)| fields.iter().any(|field| field == *name))
        .map(|(name, text)| format!("[{name}]\n{text}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_vector_literal(embedding: &[f32]) -> ToolResult<String> {
    // What：校验向量有限性并以预分配缓冲序列化为 pgvector 字面量。
    // Why：避免为每个维度分配临时 String，同时在拼入单往返查询前确保无非有限值。
    let mut output = String::with_capacity(embedding.len().saturating_mul(12).saturating_add(2));
    output.push('[');
    for (index, value) in embedding.iter().enumerate() {
        if !value.is_finite() {
            return Err("embedding 向量包含非有限值".into());
        }
        if index > 0 {
            output.push(',');
        }
        let _ = write!(&mut output, "{value}");
    }
    output.push(']');
    Ok(output)
}

fn sql_escape_string(value: &str) -> ToolResult<String> {
    // What：将 UTF-8 字符串编码为 PostgreSQL Escape String Constant（E'...'），并拒绝 NUL 字节。
    // Why：Simple Query 单往返查询不依赖 standard_conforming_strings 配置，必须在词法层彻底隔离注入风险。
    if value.as_bytes().contains(&0) {
        return Err("查询参数包含非法空字符".into());
    }
    let mut out = String::with_capacity(value.len().saturating_add(8));
    out.push_str("E'");
    for ch in value.chars() {
        match ch {
            '\'' => out.push_str("''"),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out.push('\'');
    Ok(out)
}

fn build_query_term_patterns(query: &str) -> Vec<String> {
    // What：在 Rust 侧按空白拆分 query，按小写去重后转为 ILIKE 字面模式。
    // Why：替代 PG 内 regexp_split_to_table 与多层 replace，避免每行重复正则拆分和去重。
    let mut seen = HashSet::new();
    let mut patterns = Vec::new();
    for term in query.split_whitespace() {
        if seen.insert(term.to_lowercase()) {
            patterns.push(literal_pattern(term));
        }
    }
    patterns
}

pub(crate) fn validate_request_args(args: &serde_json::Value) -> ToolResult<()> {
    parse_search_request(args).map(|_| ())
}

struct SearchOutcome {
    results: Vec<SearchCandidate>,
    rerank: bool,
    errors: Vec<&'static str>,
}

fn merge_recalls(
    keyword: ToolResult<SearchOutcome>,
    vector: ToolResult<SearchOutcome>,
) -> (Vec<SearchCandidate>, Vec<&'static str>) {
    // What：按关键词、向量交替顺序合并候选，并收集召回故障。
    // Why：两路分数不可比较，UUID 去重必须保持可复现的回退顺序。
    let mut errors = Vec::new();
    let mut routes = Vec::new();
    for (result, code) in [(keyword, "keyword_recall_failed"), (vector, "vector_recall_failed")] {
        routes.push(match result {
            Ok(outcome) => outcome.results.into_iter(),
            Err(_) => { errors.push(code); Vec::new().into_iter() }
        });
    }
    let mut results: Vec<SearchCandidate> = Vec::new();
    let mut index_by_uuid: HashMap<String, usize> = HashMap::new();
    loop {
        let mut exhausted = true;
        for route in &mut routes {
            if let Some(candidate) = route.next() {
                exhausted = false;
                if let Some(&idx) = index_by_uuid.get(&candidate.memory_uuid) {
                    let existing = &mut results[idx];
                    existing.vector_range.extend(candidate.vector_range);
                    for field in candidate.matched_fields {
                        if !existing.matched_fields.contains(&field) {
                            existing.matched_fields.push(field);
                        }
                    }
                } else {
                    index_by_uuid.insert(candidate.memory_uuid.clone(), results.len());
                    results.push(candidate);
                }
            }
        }
        if exhausted { break; }
    }
    (results, errors)
}

pub async fn run(context: &super::ToolContext<'_>, args: &serde_json::Value) -> ToolResult<()> {
    // What：串联 search_memory 的参数、召回、重排和响应阶段。
    // Why：先固定执行骨架，避免后续实现时把输入校验、查询和输出格式混在一起。
    let request = parse_search_request(args)?;
    let plan = build_search_plan(context, request)?;
    let (keyword, vector) = tokio::join!(
        search_literal_candidates(context, &plan),
        search_embedding_fallback(context, &plan)
    );
    let (results, errors) = merge_recalls(keyword, vector);
    let mut outcome = SearchOutcome { results, errors, rerank: false };
    if outcome.results.len() > 1 {
        outcome = rerank_candidates(context, &plan, outcome).await?;
    }
    outcome.results.truncate(plan.effective_limit as usize);
    print_search_response(context, outcome).await
}

fn parse_search_request(args: &serde_json::Value) -> ToolResult<SearchRequest> {
    // 1. 按 SearchRequest schema 解析 params；直接借用 Value 反序列化避免整树 clone。
    let mut request = SearchRequest::deserialize(args)?;

    // 2. 规范化 query 的首尾空白。
    request.query = request.query.map(|query| query.trim().to_string());

    // 3. 校验 limit 下界；超过默认值的截断留给 build_search_plan 使用 context 处理。
    if matches!(request.limit, Some(limit) if limit < 1) {
        return Err("limit 必须大于 0".into());
    }

    // What：聚合搜索同时要求自然语言 query 和非空 include。
    // Why：query 只表达相关性意图，不解析其中的 AND/OR 为过滤指令。
    if request.query.as_deref().unwrap_or_default().is_empty() {
        return Err("query 不能为空".into());
    }
    let terms = request.terms.as_ref().ok_or("terms 必须提供")?;
    if terms.include.is_empty() {
        return Err("terms.include 必须非空".into());
    }
    if args.get("filters").is_some_and(serde_json::Value::is_null) {
        return Err("filters 必须是数组".into());
    }

    // 7. filters 只能来自文档定义的可搜索字段白名单。
    if let Some(filters) = &request.filters {
        validate_filters(filters)?;
    }

    // include 已保证非空，此处继续拒绝 include/exclude 中的空白字符串。
    if let Some(terms) = &request.terms {
        validate_terms(terms)?;
    }
    Ok(request)
}

fn validate_filters(filters: &[String]) -> ToolResult<()> {
    for filter in filters {
        if !matches!(
            filter.as_str(),
            "title" | "summary" | "keywords" | "content" | "recall_when"
        ) {
            return Err(format!("未知 filters 值: {filter}").into());
        }
    }
    Ok(())
}

fn validate_terms(terms: &SearchTerms) -> ToolResult<()> {
    let mut has_term = false;
    for (field, values) in [
        ("terms.include", &terms.include),
        ("terms.exclude", &terms.exclude),
    ] {
        if values.iter().any(|value| value.trim().is_empty()) {
            return Err(format!("{field} 不能为空").into());
        }
        has_term |= !values.is_empty();
    }
    has_term
        .then_some(())
        .ok_or_else(|| "terms.include、terms.exclude 至少一个必须非空".into())
}

fn build_semantic_query(query: &str, terms: &SearchTermsPlan) -> String {
    if !query.is_empty() {
        return query.to_string();
    }
    terms
        .all
        .iter()
        .chain(&terms.any)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ")
}

fn build_search_plan(
    context: &super::ToolContext<'_>,
    request: SearchRequest,
) -> ToolResult<SearchPlan> {
    // What：把已校验请求转换成后续召回阶段共享的搜索计划。
    // Why：limit 截断、默认字段和 terms 规范化必须只解释一次，避免后续阶段语义分叉。
    let default_limit = context.search_default_limit.max(1);
    let fields = request.filters.unwrap_or_default();
    let fields = if fields.is_empty() {
        ["title", "summary", "keywords", "content", "recall_when"]
            .into_iter()
            .map(str::to_string)
            .collect()
    } else {
        fields
    };
    let terms = request.terms.unwrap_or(SearchTerms {
        include: Vec::new(),
        exclude: Vec::new(),
    });

    let query = request.query.unwrap_or_default();
    let terms = SearchTermsPlan {
        all: terms
            .include
            .into_iter()
            .map(|value| value.trim().to_string())
            .collect(),
        none: terms
            .exclude
            .into_iter()
            .map(|value| value.trim().to_string())
            .collect(),
        any: Vec::new(),
    };
    let semantic_query = build_semantic_query(&query, &terms);

    Ok(SearchPlan {
        query,
        semantic_query,
        effective_limit: request.limit.unwrap_or(default_limit).min(default_limit),
        fields,
        terms,
    })
}

fn literal_pattern(term: &str) -> String {
    // What：构造不区分大小写的字面子串匹配模式。
    // Why：转义通配符和反斜杠，避免 ILIKE 改变原有字面匹配语义。
    format!("%{}%", term.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))
}

fn any_field_ilike_expr(cols: &[&str], escaped_pattern: &str) -> String {
    cols.iter()
        .map(|col| format!("{col} ILIKE {escaped_pattern}"))
        .collect::<Vec<_>>()
        .join(" OR ")
}

fn build_literal_where_clause(
    enabled_cols: &[&str],
    content_enabled: bool,
    include_lits: &[String],
    exclude_lits: &[String],
) -> String {
    // What：按启用字段组合生成可被 GIN 索引的标量 ILIKE 预过滤与精确 include/exclude 谓词。
    // Why：pg_trgm GIN 仅支持标量 ILIKE（不支持 ILIKE ALL(ARRAY)），拆为逐项 AND 才能命中单张 all_text GIN 交集。
    let mut clauses = vec!["m.status IN ('active', 'pending')".to_string()];
    if enabled_cols.len() == 1 {
        for pat in include_lits {
            clauses.push(format!("{} ILIKE {pat}", enabled_cols[0]));
        }
    } else {
        if content_enabled {
            for pat in include_lits {
                clauses.push(format!("m.all_text ILIKE {pat}"));
            }
        }
        for pat in include_lits {
            clauses.push(format!("({})", any_field_ilike_expr(enabled_cols, pat)));
        }
    }
    for pat in exclude_lits {
        clauses.push(format!("NOT ({})", any_field_ilike_expr(enabled_cols, pat)));
    }
    clauses.join("\n            AND ")
}

fn build_literal_score_expr(
    enabled_cols: &[&str],
    query_lit: &str,
    query_term_lits: &[String],
) -> String {
    // What：构造无 concat_ws 拷贝的字面初排计分表达式（词命中数 + 最大字段相似度）。
    // Why：查询词不含空白，逐列 OR 短路等价于拼接串匹配，同时封顶长正文 similarity 计算量。
    let term_hits = if query_term_lits.is_empty() {
        "0".to_string()
    } else {
        query_term_lits
            .iter()
            .map(|pat| format!("(CASE WHEN ({}) THEN 1 ELSE 0 END)", any_field_ilike_expr(enabled_cols, pat)))
            .collect::<Vec<_>>()
            .join(" + ")
    };
    let sim_terms = enabled_cols
        .iter()
        .map(|col| {
            if *col == "m.content_text" {
                format!("similarity(left(m.content_text, {CONTENT_SIMILARITY_PREFIX_CHARS}), {query_lit})")
            } else {
                format!("similarity({col}, {query_lit})")
            }
        })
        .collect::<Vec<_>>();
    let sim_expr = if sim_terms.len() == 1 {
        sim_terms[0].clone()
    } else {
        format!("GREATEST({})", sim_terms.join(", "))
    };
    format!("(({term_hits})::real + ({sim_expr})::real)::real")
}

fn build_literal_search_sql(plan: &SearchPlan) -> ToolResult<String> {
    // What：为路线 K 生成单往返字面召回 SQL，并将预览、命中字段与重排文本推迟到 LIMIT 40 后计算。
    // Why：去除 $bool 死分支与 PG 侧正则拆分，走 Simple Query 省去 Parse+Describe 跨洋 RTT。
    let field_enabled = |name: &str| plan.fields.iter().any(|field| field == name);
    let enabled_cols = SHORT_CIRCUIT_FIELDS
        .iter()
        .filter(|(name, _)| field_enabled(name))
        .map(|(_, col)| *col)
        .collect::<Vec<_>>();
    if enabled_cols.is_empty() {
        return Err("可搜索字段不能为空".into());
    }
    let query_lit = sql_escape_string(&plan.query)?;
    let query_pat_lit = sql_escape_string(&literal_pattern(&plan.query))?;
    let include_lits = plan
        .terms
        .all
        .iter()
        .map(|t| sql_escape_string(&literal_pattern(t)))
        .collect::<ToolResult<Vec<_>>>()?;
    let exclude_lits = plan.terms.none.iter().map(|t| sql_escape_string(&literal_pattern(t))).collect::<ToolResult<Vec<_>>>()?;
    let query_term_lits = build_query_term_patterns(&plan.query)
        .into_iter()
        .map(|p| sql_escape_string(&p))
        .collect::<ToolResult<Vec<_>>>()?;

    let content_enabled = field_enabled("content");
    let where_sql = build_literal_where_clause(&enabled_cols, content_enabled, &include_lits, &exclude_lits);
    let score_sql = build_literal_score_expr(&enabled_cols, &query_lit, &query_term_lits);
    let proj_keywords = if field_enabled("keywords") { "m.keywords_text" } else { "''::text AS keywords_text" };
    let proj_content = if content_enabled { "m.content_text" } else { "''::text AS content_text" };
    let proj_recall_when = if field_enabled("recall_when") { "m.recall_when_text" } else { "''::text AS recall_when_text" };
    let preview_sql = if content_enabled {
        let mut conds = vec![format!("content_text % {query_lit}"), format!("content_text ILIKE {query_pat_lit}")];
        for pat in &query_term_lits {
            if pat != &query_pat_lit {
                conds.push(format!("content_text ILIKE {pat}"));
            }
        }
        format!("CASE WHEN ({}) THEN left(content_text, 120) END", conds.join(" OR "))
    } else {
        "NULL::text".to_string()
    };
    let matched_cases = FIELD_COLUMNS
        .iter()
        .filter(|(name, _)| field_enabled(name))
        .map(|(name, col)| {
            let cond = include_lits.iter().map(|pat| format!("{col} ILIKE {pat}")).collect::<Vec<_>>().join(" OR ");
            format!("CASE WHEN ({cond}) THEN '{name}' END")
        })
        .collect::<Vec<_>>()
        .join(", ");

    Ok(format!(
        r#"
        WITH ranked AS MATERIALIZED (
            SELECT m.memory_uuid, m.title_text, m.status, m.summary_text,
                {score_sql} AS score, u.updated_at::text AS updated_at,
                {proj_keywords}, {proj_content}, {proj_recall_when}
            FROM memory_search_index m
            JOIN memory_units u ON u.uuid = m.memory_uuid AND u.status IN ('active', 'pending')
            WHERE {where_sql}
            ORDER BY score DESC, m.title_text ASC, m.memory_uuid ASC
            LIMIT {CANDIDATE_BUDGET}
        )
        SELECT memory_uuid::text, title_text, status, summary_text,
            {preview_sql} AS content_preview,
            ARRAY_REMOVE(ARRAY[{matched_cases}]::text[], NULL) AS matched_fields,
            score, updated_at, keywords_text, content_text, recall_when_text
        FROM ranked
        ORDER BY score DESC, title_text ASC, memory_uuid ASC
        "#
    ))
}

async fn search_literal_candidates(
    context: &super::ToolContext<'_>,
    plan: &SearchPlan,
) -> ToolResult<SearchOutcome> {
    // What：通过单往返 Simple Query 从 memory_search_index 召回字面候选并组装重排文档。
    // Why：消除 Parse+Describe 跨洋 RTT、动态 $bool 死分支与全量 concat_ws/预览计算。
    let sql = build_literal_search_sql(plan)?;
    let rows = sqlx::raw_sql(&sql)
        .fetch_all(context.profile_pool)
        .await?;
    let mut results = Vec::with_capacity(rows.len());
    for row in rows {
        let memory_uuid: String = row.try_get(0)?;
        let title_norm: String = row.try_get(1)?;
        let status: String = row.try_get(2)?;
        let summary: String = row.try_get(3)?;
        let content_preview: Option<String> = row.try_get(4)?;
        let matched_fields: Vec<String> = row.try_get(5)?;
        let score: f32 = row.try_get(6)?;
        let updated_at: String = row.try_get(7)?;
        let rerank_keywords: String = row.try_get(8)?;
        let rerank_content: String = row.try_get(9)?;
        let rerank_recall_when: String = row.try_get(10)?;
        let rerank_document = format_rerank_document(
            &plan.fields,
            &title_norm,
            &summary,
            &rerank_keywords,
            &rerank_content,
            &rerank_recall_when,
        );
        results.push(SearchCandidate {
            memory_uuid,
            title_norm,
            status,
            summary,
            content_preview,
            matched_fields,
            score,
            updated_at,
            vector_range: Vec::new(),
            rerank_document,
        });
    }
    Ok(SearchOutcome {
        rerank: false,
        errors: Vec::new(),
        results,
    })
}

async fn search_embedding_fallback(
    context: &super::ToolContext<'_>,
    plan: &SearchPlan,
) -> ToolResult<SearchOutcome> {
    // What：并发请求 query 向量，并在单次 Simple Query 事务内校验维度、设置 ef_search 与执行 HNSW 召回。
    // Why：省去前置 read_current_embedding_config 的全表扫描和 ~8 次串行 RTT，使 embedding HTTP 与路线 K 真正重叠。
    let settings = context.embedding_settings.ok_or("embedding 配置缺失")?;
    let dimension = i32::try_from(settings.dimension)
        .ok()
        .filter(|value| (1..=2000).contains(value))
        .ok_or("配置中的 embedding 维度超出范围")?;
    if settings.model.trim().is_empty()
        || !(0.0..=2.0).contains(&settings.fallback_max_distance)
    {
        return Err("embedding 配置无效".into());
    }
    let embedding = crate::provider::embedding::request_embedding_interactive(
        settings,
        &plan.semantic_query,
    )
    .await
    .map_err(|error| -> Box<dyn std::error::Error> { error })?;
    let vector = format_vector_literal(&embedding)?;
    let model_literal = sql_escape_string(&settings.model)?;
    let field_enabled = |name: &str| plan.fields.iter().any(|field| field == name);
    let rerank_keywords = if field_enabled("keywords") { "keywords_text" } else { "''::text" };
    let rerank_content = if field_enabled("content") { "content_text" } else { "''::text" };
    let rerank_recall_when = if field_enabled("recall_when") { "recall_when_text" } else { "''::text" };
    let chunk_budget = CANDIDATE_BUDGET * 4;
    let sql = format!(
        r#"
        BEGIN READ ONLY;
        SET LOCAL hnsw.ef_search = {chunk_budget};
        DO $$ BEGIN
            IF NOT EXISTS (
                SELECT 1 FROM pg_attribute a
                WHERE a.attrelid = 'memory_embeddings'::regclass
                  AND a.attname = 'embedding'
                  AND a.atttypid = 'vector'::regtype
                  AND NOT a.attisdropped
                  AND a.atttypmod = {dimension}
            ) THEN
                RAISE EXCEPTION 'embedding 配置维度与当前向量表不一致';
            END IF;
        END $$;
        WITH scoped AS MATERIALIZED (
            SELECT e.memory_uuid, u.updated_at, (e.embedding <=> '{vector}'::vector) AS distance
            FROM memory_embeddings e
            JOIN memory_units u ON u.uuid = e.memory_uuid AND u.revision = e.source_revision
            WHERE e.embedding_model = {model_literal} AND e.embedding_dimension = {dimension}
                AND u.status IN ('active', 'pending')
            ORDER BY e.embedding <=> '{vector}'::vector
            LIMIT {chunk_budget}
        )
        SELECT memory_uuid::text, title_text, status, summary_text,
            (1 - distance)::real AS score, memories.updated_at::text,
            {rerank_keywords}, {rerank_content}, {rerank_recall_when}
        FROM (
            SELECT memory_uuid, min(distance) AS distance, max(updated_at) AS updated_at
            FROM scoped WHERE distance <= {max_distance} GROUP BY memory_uuid
        ) memories
        JOIN memory_search_index USING (memory_uuid)
        WHERE status IN ('active', 'pending')
        ORDER BY distance ASC, title_text ASC, memory_uuid ASC
        LIMIT {CANDIDATE_BUDGET};
        COMMIT;
        "#,
        max_distance = settings.fallback_max_distance,
    );
    let rows = sqlx::raw_sql(&sql)
        .fetch_all(context.profile_pool)
        .await?;
    let mut results = Vec::with_capacity(rows.len());
    for row in rows {
        let memory_uuid: String = row.try_get(0)?;
        let title_norm: String = row.try_get(1)?;
        let status: String = row.try_get(2)?;
        let summary: String = row.try_get(3)?;
        let score: f32 = row.try_get(4)?;
        let updated_at: String = row.try_get(5)?;
        let keywords: String = row.try_get(6)?;
        let content: String = row.try_get(7)?;
        let recall_when: String = row.try_get(8)?;
        let rerank_document = format_rerank_document(
            &plan.fields,
            &title_norm,
            &summary,
            &keywords,
            &content,
            &recall_when,
        );
        results.push(SearchCandidate {
            memory_uuid,
            title_norm,
            status,
            summary,
            content_preview: None,
            matched_fields: Vec::new(),
            score,
            updated_at,
            vector_range: Vec::new(),
            rerank_document,
        });
    }
    Ok(SearchOutcome {
        rerank: false,
        errors: Vec::new(),
        results,
    })
}

async fn rerank_candidates(
    context: &super::ToolContext<'_>,
    plan: &SearchPlan,
    mut outcome: SearchOutcome,
) -> ToolResult<SearchOutcome> {
    // What：复用召回阶段已按 plan.fields 组装好的重排文档，调用 rerank provider 重排并按阈值过滤。
    // Why：消除独立回查 DB RTT；provider 失败或缺失配置时保留原召回结果。
    let Some(settings) = context.rerank_settings else {
        eprintln!("search_memory rerank_failed: configuration unavailable");
        outcome.errors.push("rerank_failed");
        return Ok(outcome);
    };
    let documents = outcome
        .results
        .iter()
        .map(|candidate| candidate.rerank_document.clone())
        .collect::<Vec<_>>();
    let Ok(ranked) =
        crate::provider::rerank::rerank_text_documents(settings, &plan.semantic_query, &documents)
            .await
    else {
        eprintln!("search_memory rerank_failed: provider request or score validation failed");
        outcome.errors.push("rerank_failed");
        return Ok(outcome);
    };
    if ranked.is_empty() {
        eprintln!("search_memory rerank_failed: provider returned no scores");
        outcome.errors.push("rerank_failed");
        return Ok(outcome);
    }
    let mut results = apply_rerank_results(outcome.results, ranked);
    results.retain(|candidate| candidate.score >= settings.min_score);
    Ok(SearchOutcome {
        results,
        rerank: true,
        errors: outcome.errors,
    })
}

fn apply_rerank_results(
    candidates: Vec<SearchCandidate>,
    ranked: Vec<crate::provider::rerank::RerankResult>,
) -> Vec<SearchCandidate> {
    // What：按 provider 排名重建候选列表并写回 rerank 分数。
    // Why：provider 返回原始索引，需恢复对应候选；阈值由调用方按配置统一过滤。
    let mut remaining = candidates.into_iter().map(Some).collect::<Vec<_>>();
    let mut results = Vec::with_capacity(remaining.len());
    for item in ranked {
        if let Some(slot) = remaining.get_mut(item.index)
            && let Some(mut candidate) = slot.take()
        {
            candidate.score = item.score;
            results.push(candidate);
        }
    }
    results
}

async fn print_search_response(
    context: &super::ToolContext<'_>,
    outcome: SearchOutcome,
) -> ToolResult<()> {
    // What：直接输出两路召回携带的候选字段。
    // Why：以召回时的可见状态为准，避免输出阶段额外查询工作态。
    let rerank = outcome.rerank;
    let failed = outcome.errors.contains(&"keyword_recall_failed")
        && outcome.errors.contains(&"vector_recall_failed");
    let error = match outcome.errors.as_slice() {
        [] => serde_json::Value::Null,
        [code] => serde_json::json!(code),
        codes => serde_json::json!(codes),
    };
    let results = outcome
        .results
        .into_iter()
        .map(|candidate| {
            let mut result = serde_json::json!({
                "memory_uuid": candidate.memory_uuid,
                "title_norm": candidate.title_norm,
                "status": candidate.status,
                "summary": candidate.summary,
                "updated_at": candidate.updated_at,
                "matched_fields": candidate.matched_fields
            });
            if let Some(content_preview) = candidate.content_preview {
                result["content_preview"] = serde_json::json!(content_preview);
            }
            if rerank {
                result["score"] = serde_json::json!(candidate.score);
            }
            result
        })
        .collect::<Vec<_>>();
    let count = results.len();
    println!(
        "{}",
        serde_json::json!({
            "state": if failed { "error" } else { "success" },
            "tool": "search_memory",
            "data": {
                "results": results,
                "count": count
            },
            "error": error,
            "profile": context.profile
        })
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        SearchCandidate, SearchOutcome, SearchPlan, SearchTermsPlan, apply_rerank_results,
        build_literal_search_sql, build_query_term_patterns, build_semantic_query,
        format_rerank_document, format_vector_literal, merge_recalls, parse_search_request,
        sql_escape_string,
    };
    use crate::provider::rerank::RerankResult;

    #[test]
    fn parse_search_request_accepts_supported_shapes() {
        let basic = serde_json::json!({"query": "  尼采深渊  ", "terms": {"include": ["尼采"]}, "limit": 8});
        let request = parse_search_request(&basic).unwrap();
        assert_eq!(request.query.as_deref(), Some("尼采深渊"));

        let advanced = serde_json::json!({
            "query": "导出 AND 保存 OR 归档",
            "terms": {"include": ["导出"], "exclude": []},
            "filters": []
        });
        let request = parse_search_request(&advanced).unwrap();
        assert_eq!(request.query.as_deref(), Some("导出 AND 保存 OR 归档"));
    }

    // Why：参数错误必须在搜索计划前拒绝，避免后续 SQL/provider 阶段承担输入边界。
    #[test]
    fn parse_search_request_rejects_invalid_inputs() {
        let cases = [
            serde_json::json!({"query": ""}),
            serde_json::json!({}),
            serde_json::json!({"query": "a AND b OR c"}),
            serde_json::json!({"query": "", "terms": {"include": ["a"], "exclude": []}, "filters": []}),
            serde_json::json!({"query": "a", "terms": {"include": ["a"], "exclude": []}, "filters": null}),
            serde_json::json!({"query": "a OR b", "terms": {}, "filters": []}),
            serde_json::json!({"query": "a", "terms": {}}),
            serde_json::json!({"query": "a", "filters": []}),
            serde_json::json!({"query": "a", "terms": {}, "filters": ["status"]}),
            serde_json::json!({"query": "a", "terms": {}, "filters": []}),
            serde_json::json!({"terms": {"all": [], "none": [], "any": ["a"]}, "filters": []}),
            serde_json::json!({"query": "a", "terms": {"include": [], "exclude": []}, "filters": []}),
            serde_json::json!({"query": "a", "terms": {"include": [""], "exclude": []}, "filters": []}),
            serde_json::json!({"query": "a", "limit": 0}),
            serde_json::json!({"query": "a", "mode": "semantic"}),
        ];

        for args in cases {
            assert!(parse_search_request(&args).is_err(), "{args}");
        }
    }

    #[test]
    fn build_semantic_query_uses_terms_when_query_is_absent() {
        let terms = SearchTermsPlan {
            all: vec!["饮酒".to_string()],
            none: vec!["送别".to_string()],
            any: vec!["月亮".to_string()],
        };

        assert_eq!(build_semantic_query("", &terms), "饮酒 月亮");
        assert_eq!(build_semantic_query("自然语言", &terms), "自然语言");
    }

    #[test]
    fn apply_rerank_results_preserves_provider_order_and_scores() {
        let results = apply_rerank_results(
            vec![test_candidate("first"), test_candidate("second")],
            vec![
                RerankResult {
                    index: 1,
                    score: 0.9,
                },
                RerankResult {
                    index: 0,
                    score: 0.5,
                },
            ],
        );

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title_norm, "second");
        assert_eq!(results[0].score, 0.9);
        assert_eq!(results[1].title_norm, "first");
        assert_eq!(results[1].score, 0.5);
    }

    #[test]
    fn merge_recalls_interleaves_dedups_and_merges_metadata() {
        let mut k1 = test_candidate("u1");
        k1.matched_fields = vec!["title".to_string()];
        let k2 = test_candidate("u2");
        let mut v1 = test_candidate("u1");
        v1.vector_range = vec![(10, 40)];
        v1.matched_fields = vec!["title".to_string(), "summary".to_string()];
        let v2 = test_candidate("u3");
        let (merged, errors) = merge_recalls(
            Ok(SearchOutcome { results: vec![k1, k2], rerank: false, errors: vec![] }),
            Ok(SearchOutcome { results: vec![v1, v2], rerank: false, errors: vec![] }),
        );
        assert!(errors.is_empty());
        let ids = merged.iter().map(|c| c.memory_uuid.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, vec!["u1", "u2", "u3"]);
        assert_eq!(merged[0].vector_range, vec![(10, 40)]);
        assert_eq!(merged[0].matched_fields, vec!["title", "summary"]);
    }

    #[test]
    fn build_literal_search_sql_specializes_prefilter_and_defers_projections() {
        let full_plan = SearchPlan {
            query: "mem012 规则".to_string(),
            semantic_query: "mem012 规则".to_string(),
            effective_limit: 5,
            fields: vec![
                "title".to_string(),
                "summary".to_string(),
                "keywords".to_string(),
                "content".to_string(),
                "recall_when".to_string(),
            ],
            terms: SearchTermsPlan {
                all: vec!["mem012".to_string(), "100%_\\".to_string()],
                none: vec!["排除'".to_string()],
                any: Vec::new(),
            },
        };
        let full_sql = build_literal_search_sql(&full_plan).unwrap();
        assert!(full_sql.contains("WITH ranked AS MATERIALIZED"));
        assert!(full_sql.contains("m.all_text ILIKE E'%mem012%'"));
        assert!(full_sql.contains("m.all_text ILIKE E'%100\\\\%\\\\_\\\\\\\\%'"));
        assert!(full_sql.contains("similarity(left(m.content_text, 4000)"));
        assert!(full_sql.contains("NOT (m.title_text ILIKE E'%排除''%'"));
        assert!(!full_sql.contains("concat_ws("));
        assert!(!full_sql.contains("regexp_split_to_table"));

        let narrow_plan = SearchPlan {
            fields: vec!["title".to_string(), "summary".to_string()],
            terms: SearchTermsPlan {
                all: vec!["规则".to_string()],
                none: Vec::new(),
                any: Vec::new(),
            },
            ..full_plan
        };
        let narrow_sql = build_literal_search_sql(&narrow_plan).unwrap();
        assert!(!narrow_sql.contains("m.all_text"));
        assert!(!narrow_sql.contains("m.content_text"));
        assert!(narrow_sql.contains("NULL::text AS content_preview"));
        assert!(!narrow_sql.contains("NOT ("));
    }

    #[test]
    fn format_helpers_preserve_document_layout_and_validate_vectors() {
        let doc = format_rerank_document(
            &["summary".to_string(), "title".to_string()],
            "T",
            "S",
            "K",
            "C",
            "R",
        );
        assert_eq!(doc, "[title]\nT\n[summary]\nS");
        assert_eq!(format_vector_literal(&[0.5, -1.25]).unwrap(), "[0.5,-1.25]");
        assert!(format_vector_literal(&[0.5, f32::NAN]).is_err());
        assert_eq!(
            sql_escape_string("a'b\\c\nd\r'; DROP TABLE x; --").unwrap(),
            "E'a''b\\\\c\\nd\\r''; DROP TABLE x; --'"
        );
        assert!(sql_escape_string("bad\0nul").is_err());
        assert_eq!(
            build_query_term_patterns("  Mem012   MEM012 100%_\\x "),
            vec!["%Mem012%".to_string(), "%100\\%\\_\\\\x%".to_string()]
        );
    }

    fn test_candidate(title_norm: &str) -> SearchCandidate {
        SearchCandidate {
            memory_uuid: title_norm.to_string(),
            title_norm: title_norm.to_string(),
            status: "active".to_string(),
            summary: String::new(),
            content_preview: None,
            matched_fields: Vec::new(),
            score: 0.0,
            updated_at: String::new(),
            vector_range: Vec::new(),
            rerank_document: String::new(),
        }
    }
}
