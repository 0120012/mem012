// What：承载 search_memory 搜索工具入口。
// Why：先把工具路由接通，后续查询逻辑集中在独立模块里迭代。
use std::fmt::Write as _;

use serde::Deserialize;
use sqlx::Row;

type ToolResult<T> = Result<T, Box<dyn std::error::Error>>;

// 候选预算独立于最终 limit；在小规模 tune 验收后冻结，质量范围见验收记录。
const CANDIDATE_BUDGET: i32 = 40;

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

fn sql_quote_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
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
    loop {
        let mut exhausted = true;
        for route in &mut routes {
            if let Some(candidate) = route.next() {
                exhausted = false;
                if let Some(existing) = results.iter_mut().find(|item| item.memory_uuid == candidate.memory_uuid) {
                    existing.vector_range.extend(candidate.vector_range);
                    for field in candidate.matched_fields {
                        if !existing.matched_fields.contains(&field) { existing.matched_fields.push(field); }
                    }
                } else { results.push(candidate); }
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

async fn search_literal_candidates(
    context: &super::ToolContext<'_>,
    plan: &SearchPlan,
) -> ToolResult<SearchOutcome> {
    // What：从 memory_search_index 做第一段字面候选召回。
    // Why：正文和关键词仍消费派生投影，工作态只补齐更新时间与可见性。
    let field_enabled = |name: &str| plan.fields.iter().any(|field| field == name);
    let rows = sqlx::query_as::<
        _,
        (
            String,
            String,
            String,
            String,
            Option<String>,
            Vec<String>,
            f32,
            String,
            String,
            String,
            String,
        ),
    >(
        r#"
        WITH query_terms AS (
            SELECT term, '%' || replace(replace(replace(term, E'\\', E'\\\\'), '%', E'\\%'), '_', E'\\_') || '%' AS pattern
            FROM regexp_split_to_table($1, '\s+') AS terms(term)
        ), scoped AS (
            SELECT *,
                concat_ws(' ',
                    CASE WHEN $2 THEN title_text END,
                    CASE WHEN $3 THEN summary_text END,
                    CASE WHEN $4 THEN keywords_text END,
                    CASE WHEN $5 THEN content_text END,
                    CASE WHEN $6 THEN recall_when_text END
                ) AS search_text
            FROM memory_search_index
            WHERE status IN ('active', 'pending')
                AND (($2 AND title_text ILIKE ANY($7::text[]))
                    OR ($3 AND summary_text ILIKE ANY($7::text[]))
                    OR ($4 AND keywords_text ILIKE ANY($7::text[]))
                    OR ($5 AND content_text ILIKE ANY($7::text[]))
                    OR ($6 AND recall_when_text ILIKE ANY($7::text[])))
        )
        SELECT memory_uuid::text, title_text, scoped.status, summary_text,
            CASE WHEN $11 AND $5 AND (content_text % $1 OR content_text ILIKE $12
                    OR EXISTS (SELECT 1 FROM query_terms WHERE content_text ILIKE pattern))
                THEN left(content_text, 120)
            END AS content_preview,
            ARRAY_REMOVE(ARRAY[
                CASE WHEN $2 AND EXISTS (SELECT 1 FROM unnest($7::text[]) t WHERE title_text ILIKE t) THEN 'title' END,
                CASE WHEN $3 AND EXISTS (SELECT 1 FROM unnest($7::text[]) t WHERE summary_text ILIKE t) THEN 'summary' END,
                CASE WHEN $4 AND EXISTS (SELECT 1 FROM unnest($7::text[]) t WHERE keywords_text ILIKE t) THEN 'keywords' END,
                CASE WHEN $5 AND EXISTS (SELECT 1 FROM unnest($7::text[]) t WHERE content_text ILIKE t) THEN 'content' END,
                CASE WHEN $6 AND EXISTS (SELECT 1 FROM unnest($7::text[]) t WHERE recall_when_text ILIKE t) THEN 'recall_when' END
            ]::text[], NULL) AS matched_fields,
            (
                SELECT count(DISTINCT lower(term))::real
                FROM query_terms
                WHERE btrim(term) <> '' AND search_text ILIKE pattern
            ) + GREATEST(
                CASE WHEN $2 THEN similarity(title_text, $1) ELSE 0 END,
                CASE WHEN $3 THEN similarity(summary_text, $1) ELSE 0 END,
                CASE WHEN $4 THEN similarity(keywords_text, $1) ELSE 0 END,
                CASE WHEN $5 THEN similarity(content_text, $1) ELSE 0 END,
                CASE WHEN $6 THEN similarity(recall_when_text, $1) ELSE 0 END
            ) AS score, u.updated_at::text AS updated_at,
            CASE WHEN $4 THEN keywords_text ELSE '' END AS rerank_keywords,
            CASE WHEN $5 THEN content_text ELSE '' END AS rerank_content,
            CASE WHEN $6 THEN recall_when_text ELSE '' END AS rerank_recall_when
        FROM scoped JOIN memory_units u ON u.uuid = scoped.memory_uuid AND u.status IN ('active', 'pending')
        WHERE NOT EXISTS (SELECT 1 FROM unnest($7::text[]) AS terms(term) WHERE NOT (
                ($2 AND title_text ILIKE term)
                OR ($3 AND summary_text ILIKE term)
                OR ($4 AND keywords_text ILIKE term)
                OR ($5 AND content_text ILIKE term)
                OR ($6 AND recall_when_text ILIKE term)))
            AND NOT EXISTS (SELECT 1 FROM unnest($8::text[]) AS terms(term) WHERE
                ($2 AND title_text ILIKE term)
                OR ($3 AND summary_text ILIKE term)
                OR ($4 AND keywords_text ILIKE term)
                OR ($5 AND content_text ILIKE term)
                OR ($6 AND recall_when_text ILIKE term))
            AND (cardinality($9::text[]) = 0 OR EXISTS (SELECT 1 FROM unnest($9::text[]) AS terms(term) WHERE search_text ILIKE term))
        ORDER BY score DESC, title_text ASC, memory_uuid ASC
        LIMIT $10
        "#,
    )
    .bind(&plan.query)
    .bind(field_enabled("title"))
    .bind(field_enabled("summary"))
    .bind(field_enabled("keywords"))
    .bind(field_enabled("content"))
    .bind(field_enabled("recall_when"))
    .bind(plan.terms.all.iter().map(|term| literal_pattern(term)).collect::<Vec<_>>())
    .bind(plan.terms.none.iter().map(|term| literal_pattern(term)).collect::<Vec<_>>())
    .bind(plan.terms.any.iter().map(|term| literal_pattern(term)).collect::<Vec<_>>())
    .bind(CANDIDATE_BUDGET)
    .bind(!plan.query.is_empty())
    .bind(literal_pattern(&plan.query))
    .fetch_all(context.profile_pool)
    .await?;
    Ok(SearchOutcome {
        rerank: false,
        errors: Vec::new(),
        results: rows
            .into_iter()
            .map(
                |(
                    memory_uuid,
                    title_norm,
                    status,
                    summary,
                    content_preview,
                    matched_fields,
                    score,
                    updated_at,
                    rerank_keywords,
                    rerank_content,
                    rerank_recall_when,
                )| {
                    let rerank_document = format_rerank_document(
                        &plan.fields,
                        &title_norm,
                        &summary,
                        &rerank_keywords,
                        &rerank_content,
                        &rerank_recall_when,
                    );
                    SearchCandidate {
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
                    }
                },
            )
            .collect(),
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
    let model_literal = sql_quote_literal(&settings.model);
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
        SearchCandidate, SearchTermsPlan, apply_rerank_results, build_semantic_query,
        format_rerank_document, format_vector_literal, parse_search_request, sql_quote_literal,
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
        assert_eq!(sql_quote_literal("a'b"), "'a''b'");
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
