// What：承载 search_memory 搜索工具入口。
// Why：先把工具路由接通，后续查询逻辑集中在独立模块里迭代。
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use serde::Deserialize;
use sqlx::Row;

type ToolResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

// 候选预算独立于最终 limit；在小规模 tune 验收后冻结，质量范围见验收记录。
const CANDIDATE_BUDGET: i32 = 40;
// Why：限制超长正文参与初排 similarity 的前缀长度，封顶大文档 CPU 开销，长文终排仍由 rerank 决定。
const CONTENT_SIMILARITY_PREFIX_CHARS: usize = 4000;
// Why：短文直通零改动；长文裁剪后正文 <= 3000B，使候选稳定落入 rerank 免分词快路径 (4096B)。
const RERANK_CONTENT_CROP_THRESHOLD_BYTES: usize = 3000;
const RERANK_CONTENT_BUDGET_BYTES: usize = 3000;
const RERANK_KEYWORD_WINDOW_RADIUS_BYTES: usize = 360;
const RERANK_WINDOW_MERGE_GAP_BYTES: usize = 64;
const RERANK_LINE_SNAP_BYTES: usize = 80;
const RERANK_FALLBACK_HEAD_BYTES: usize = 1200;
const RERANK_MIN_WINDOW_BYTES: usize = 120;
const VECTOR_HIT_CHUNKS_PER_MEMORY: usize = 3;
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct VectorHitRange {
    start_byte: usize,
    end_byte: usize,
    title_path: String,
}

#[derive(Default)]
struct RerankSource {
    keywords: String,
    content: String,
    recall_when: String,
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
    vector_range: Vec<VectorHitRange>,
    rerank_source: RerankSource,
}

struct LowerTextIndex {
    lower: String,
    orig_bounds: Vec<(usize, usize)>,
}

impl LowerTextIndex {
    fn new(text: &str) -> Self {
        // What：构建小写文本及每个小写字节到原文字节范围的映射表。
        // Why：Unicode 小写转换可能改变字节长度（如 'İ'），显式映射可保证回切原文永不 panic。
        let mut lower = String::with_capacity(text.len());
        let mut orig_bounds = Vec::with_capacity(text.len());
        for (orig_start, ch) in text.char_indices() {
            let orig_end = orig_start + ch.len_utf8();
            for lc in ch.to_lowercase() {
                let before = lower.len();
                lower.push(lc);
                for _ in before..lower.len() {
                    orig_bounds.push((orig_start, orig_end));
                }
            }
        }
        Self { lower, orig_bounds }
    }

    fn find_spans(&self, needle: &str, max_hits: usize) -> Vec<(usize, usize)> {
        let lower_needle = needle.to_lowercase();
        if lower_needle.is_empty() || max_hits == 0 {
            return Vec::new();
        }
        let mut spans = Vec::new();
        let mut offset = 0;
        while spans.len() < max_hits && offset < self.lower.len() {
            let Some(found) = self.lower[offset..].find(&lower_needle) else {
                break;
            };
            let start_idx = offset + found;
            let end_idx = start_idx + lower_needle.len();
            let orig_start = self.orig_bounds[start_idx].0;
            let orig_end = self.orig_bounds[end_idx - 1].1;
            spans.push((orig_start, orig_end));
            offset = end_idx;
        }
        spans
    }
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut pos = idx.min(s.len());
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

fn ceil_char_boundary(s: &str, idx: usize) -> usize {
    let mut pos = idx.min(s.len());
    while pos < s.len() && !s.is_char_boundary(pos) {
        pos += 1;
    }
    pos
}

fn snap_window_bounds(content: &str, start: usize, end: usize) -> (usize, usize) {
    let mut s = floor_char_boundary(content, start);
    let mut e = ceil_char_boundary(content, end);
    if s > 0 {
        let search_from = floor_char_boundary(content, s.saturating_sub(RERANK_LINE_SNAP_BYTES));
        if let Some(rel) = content[search_from..s].rfind('\n') {
            s = search_from + rel + 1;
        }
    }
    if e < content.len() {
        let search_to = ceil_char_boundary(content, e.saturating_add(RERANK_LINE_SNAP_BYTES));
        if let Some(rel) = content[e..search_to].find('\n') {
            e += rel;
        }
    }
    (s, e.max(s))
}

fn merge_intervals(mut intervals: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    if intervals.len() <= 1 {
        return intervals;
    }
    intervals.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(intervals.len());
    for (start, end) in intervals {
        if let Some(last) = merged.last_mut()
            && start <= last.1.saturating_add(RERANK_WINDOW_MERGE_GAP_BYTES)
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}

fn total_covered_bytes(intervals: &[(usize, usize)]) -> usize {
    intervals.iter().map(|(s, e)| e.saturating_sub(*s)).sum()
}

fn try_add_budgeted_window(
    content: &str,
    windows: &mut Vec<(usize, usize)>,
    start: usize,
    end: usize,
    anchor: Option<(usize, usize)>,
    budget: usize,
) {
    let used = total_covered_bytes(windows);
    let remaining = budget.saturating_sub(used);
    if remaining < RERANK_MIN_WINDOW_BYTES {
        return;
    }
    let (mut s, mut e) = snap_window_bounds(content, start, end);
    if e <= s {
        return;
    }
    if e - s > remaining {
        if let Some((anchor_s, anchor_e)) = anchor {
            let anchor_s = floor_char_boundary(content, anchor_s).clamp(s, e);
            let anchor_e = ceil_char_boundary(content, anchor_e).clamp(anchor_s, e);
            let anchor_len = anchor_e.saturating_sub(anchor_s);
            if anchor_len >= remaining {
                s = anchor_s;
                e = floor_char_boundary(content, anchor_s.saturating_add(remaining)).max(anchor_s);
            } else {
                let extra = remaining - anchor_len;
                let left_pad = extra / 2;
                let mut new_s = anchor_s.saturating_sub(left_pad).max(s);
                let mut new_e = new_s.saturating_add(remaining).min(e);
                if new_e < anchor_e {
                    new_e = anchor_e;
                    new_s = new_e.saturating_sub(remaining).max(s);
                } else if new_e == e {
                    new_s = e.saturating_sub(remaining).max(s);
                }
                s = ceil_char_boundary(content, new_s).min(anchor_s);
                e = floor_char_boundary(content, new_e).max(anchor_e);
            }
        } else {
            e = floor_char_boundary(content, s + remaining);
        }
        if e <= s {
            return;
        }
    }
    windows.push((s, e));
    *windows = merge_intervals(std::mem::take(windows));
}

fn extract_rerank_content<'a>(
    content: &'a str,
    vector_ranges: &[VectorHitRange],
    include_terms: &[String],
    query: &str,
) -> Cow<'a, str> {
    // What：短文原文直通；超长正文按 vector_range -> include 词 -> query 词 -> 头部兜底提取证据窗。
    // Why：大幅压缩远程 Cross-Encoder 负载并保住免分词快路径，同时优先保留语义命中块与关键词证据。
    if content.len() <= RERANK_CONTENT_CROP_THRESHOLD_BYTES {
        return Cow::Borrowed(content);
    }
    let lower_index = LowerTextIndex::new(content);
    let mut query_terms: Vec<&str> = Vec::new();
    let mut seen_terms: HashSet<String> = include_terms.iter().map(|t| t.to_lowercase()).collect();
    for term in query.split_whitespace() {
        if seen_terms.insert(term.to_lowercase()) {
            query_terms.push(term);
        }
    }
    let include_hits: Vec<Vec<(usize, usize)>> = include_terms
        .iter()
        .map(|term| lower_index.find_spans(term, 3))
        .collect();
    let query_hits: Vec<Vec<(usize, usize)>> = query_terms
        .iter()
        .map(|term| lower_index.find_spans(term, 2))
        .collect();

    let mut windows: Vec<(usize, usize)> = Vec::new();
    let mut sections: Vec<&str> = Vec::new();

    // 1. 优先保留向量命中的语义块（按距离由近到远）
    for vr in vector_ranges {
        if vr.start_byte >= vr.end_byte || vr.end_byte > content.len() {
            continue;
        }
        let s = floor_char_boundary(content, vr.start_byte);
        let e = ceil_char_boundary(content, vr.end_byte);
        if e <= s {
            continue;
        }
        let title_path = vr.title_path.trim();
        if !title_path.is_empty() && !sections.contains(&title_path) {
            sections.push(title_path);
        }
        let remaining = RERANK_CONTENT_BUDGET_BYTES.saturating_sub(total_covered_bytes(&windows));
        if remaining < RERANK_MIN_WINDOW_BYTES {
            break;
        }
        if e - s <= remaining {
            try_add_budgeted_window(content, &mut windows, s, e, None, RERANK_CONTENT_BUDGET_BYTES);
        } else {
            // 单块超预算时优先围绕块内关键词命中点截取，无命中则取块头
            let mut matched_in_chunk = false;
            for spans in include_hits.iter().chain(&query_hits) {
                if let Some(&(hs, he)) = spans.iter().find(|&&(hs, he)| hs >= s && he <= e) {
                    let ws = hs.saturating_sub(RERANK_KEYWORD_WINDOW_RADIUS_BYTES).max(s);
                    let we = he.saturating_add(RERANK_KEYWORD_WINDOW_RADIUS_BYTES).min(e);
                    try_add_budgeted_window(
                        content,
                        &mut windows,
                        ws,
                        we,
                        Some((hs, he)),
                        RERANK_CONTENT_BUDGET_BYTES,
                    );
                    matched_in_chunk = true;
                }
            }
            if !matched_in_chunk {
                try_add_budgeted_window(
                    content,
                    &mut windows,
                    s,
                    s + remaining,
                    None,
                    RERANK_CONTENT_BUDGET_BYTES,
                );
            }
        }
    }

    // 2. 补充关键词窗口：先保每个 include 词首命中，再补 query 词首命中，最后补其余命中
    for spans in &include_hits {
        if let Some(&(hs, he)) = spans.first() {
            try_add_budgeted_window(
                content,
                &mut windows,
                hs.saturating_sub(RERANK_KEYWORD_WINDOW_RADIUS_BYTES),
                he.saturating_add(RERANK_KEYWORD_WINDOW_RADIUS_BYTES),
                Some((hs, he)),
                RERANK_CONTENT_BUDGET_BYTES,
            );
        }
    }
    for spans in &query_hits {
        if let Some(&(hs, he)) = spans.first() {
            try_add_budgeted_window(
                content,
                &mut windows,
                hs.saturating_sub(RERANK_KEYWORD_WINDOW_RADIUS_BYTES),
                he.saturating_add(RERANK_KEYWORD_WINDOW_RADIUS_BYTES),
                Some((hs, he)),
                RERANK_CONTENT_BUDGET_BYTES,
            );
        }
    }
    for spans in &include_hits {
        for &(hs, he) in spans.iter().skip(1) {
            try_add_budgeted_window(
                content,
                &mut windows,
                hs.saturating_sub(RERANK_KEYWORD_WINDOW_RADIUS_BYTES),
                he.saturating_add(RERANK_KEYWORD_WINDOW_RADIUS_BYTES),
                Some((hs, he)),
                RERANK_CONTENT_BUDGET_BYTES,
            );
        }
    }

    // 3. 兜底：长文仅命中标题/摘要且无向量块时保留正文开篇
    if windows.is_empty() {
        let head_end = floor_char_boundary(content, RERANK_FALLBACK_HEAD_BYTES);
        windows.push((0, head_end));
    }

    let mut out = String::with_capacity(total_covered_bytes(&windows) + 64);
    if !sections.is_empty() {
        let _ = writeln!(&mut out, "[section] {}", sections.join(" | "));
    }
    for (idx, (s, e)) in windows.into_iter().enumerate() {
        if idx > 0 {
            out.push_str("\n...\n");
        }
        out.push_str(&content[s..e]);
    }
    Cow::Owned(out)
}

fn build_candidate_rerank_document(plan: &SearchPlan, candidate: &SearchCandidate) -> String {
    let cropped_content = if plan.fields.iter().any(|f| f == "content") {
        extract_rerank_content(
            &candidate.rerank_source.content,
            &candidate.vector_range,
            &plan.terms.all,
            &plan.query,
        )
    } else {
        Cow::Borrowed("")
    };
    format_rerank_document(
        &plan.fields,
        &candidate.title_norm,
        &candidate.summary,
        &candidate.rerank_source.keywords,
        cropped_content.as_ref(),
        &candidate.rerank_source.recall_when,
    )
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
    // Why：延迟到 merge_recalls 后统一组装，既省去独立回查 RTT，又让 K+V 合并后的候选共享 vector_range。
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

pub(crate) fn validate_request_args(args: &serde_json::Value) -> Result<(), Box<dyn std::error::Error>> {
    parse_search_request(args)
        .map(|_| ())
        .map_err(|error| -> Box<dyn std::error::Error> { error })
}

fn is_retryable_readonly_db_error(error: &sqlx::Error) -> bool {
    matches!(
        error,
        sqlx::Error::Io(_) | sqlx::Error::Protocol(_) | sqlx::Error::PoolTimedOut
    )
}

async fn fetch_all_readonly_with_retry(
    pool: &sqlx::PgPool,
    sql: &str,
    is_tx_batch: bool,
) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
    // What：执行只读 Simple Query，连接瞬断重试一次；含显式事务的批处理出错时清理事务状态再归还连接池。
    // Why：raw_sql 里的 BEGIN 报错会跳过 COMMIT，不显式 ROLLBACK/关闭连接会把 aborted 事务放回 PgPool 引发 25P02。
    for attempt in 0..2 {
        let mut conn = match pool.acquire().await {
            Ok(conn) => conn,
            Err(error) if attempt == 0 && is_retryable_readonly_db_error(&error) => continue,
            Err(error) => return Err(error),
        };
        match sqlx::Executor::fetch_all(&mut *conn, sqlx::raw_sql(sql)).await {
            Ok(rows) => return Ok(rows),
            Err(error) => {
                let retryable = is_retryable_readonly_db_error(&error);
                if retryable {
                    let _ = conn.close().await;
                    if attempt == 0 {
                        continue;
                    }
                    return Err(error);
                }
                if is_tx_batch
                    && sqlx::Executor::execute(&mut *conn, sqlx::raw_sql("ROLLBACK"))
                        .await
                        .is_err()
                {
                    let _ = conn.close().await;
                }
                return Err(error);
            }
        }
    }
    unreachable!("两轮尝试必返回结果或错误")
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
                    if existing.content_preview.is_none() {
                        existing.content_preview = candidate.content_preview;
                    }
                    for range in candidate.vector_range {
                        if !existing.vector_range.contains(&range) {
                            existing.vector_range.push(range);
                        }
                    }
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

pub async fn run(
    context: &super::ToolContext<'_>,
    args: &serde_json::Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let response = execute(context, args)
        .await
        .map_err(|error| -> Box<dyn std::error::Error> { error })?;
    println!("{response}");
    Ok(())
}

pub(crate) async fn execute(
    context: &super::ToolContext<'_>,
    args: &serde_json::Value,
) -> ToolResult<serde_json::Value> {
    // What：串联 search_memory 的参数、召回、重排和响应组装，返回规范 JSON 对象。
    // Why：查询向量已缓存时合并两路 SQL 为单次 1 RTT；否则并行发字面 SQL 与 embedding HTTP。
    let request = parse_search_request(args)?;
    let plan = build_search_plan(context, request)?;
    let (keyword, vector) = if let Some(settings) = context.embedding_settings
        && let Some(embedding) =
            crate::provider::embedding::cached_embedding_interactive(settings, &plan.semantic_query)
    {
        match search_combined_cached_recall(context, &plan, settings, &embedding).await {
            Ok((k, v)) => (Ok(k), Ok(v)),
            Err(error) => {
                eprintln!("search_memory combined_cached_recall_fallback: {error}");
                tokio::join!(
                    search_literal_candidates(context, &plan),
                    search_embedding_fallback(context, &plan)
                )
            }
        }
    } else {
        tokio::join!(
            search_literal_candidates(context, &plan),
            search_embedding_fallback(context, &plan)
        )
    };
    let (results, errors) = merge_recalls(keyword, vector);
    let mut outcome = SearchOutcome { results, errors, rerank: false };
    if outcome.results.len() > 1 {
        outcome = rerank_candidates(context, &plan, outcome).await?;
    }
    outcome.results.truncate(plan.effective_limit as usize);
    Ok(build_search_response(context.profile, outcome))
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
    let rows = fetch_all_readonly_with_retry(context.profile_pool, &sql, false).await?;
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
            rerank_source: RerankSource {
                keywords: rerank_keywords,
                content: rerank_content,
                recall_when: rerank_recall_when,
            },
        });
    }
    Ok(SearchOutcome {
        rerank: false,
        errors: Vec::new(),
        results,
    })
}

fn vector_guard_preamble_sql(chunk_budget: i32, dimension: i32, model_literal: &str) -> String {
    // What：在只读事务中加表级 ACCESS SHARE 锁、设置 HNSW 搜索宽度，并核验表维度与已存模型一致。
    // Why：阻止并发换表撕裂，且通过 LIMIT 1 O(1) 采样识别同维度异模型配置错误，避免静默零召回与全表扫描。
    format!(
        r#"
        BEGIN READ ONLY;
        LOCK TABLE memory_embeddings IN ACCESS SHARE MODE;
        SET LOCAL hnsw.ef_search = {chunk_budget};
        DO $$ BEGIN
            IF NOT EXISTS (
                SELECT 1 FROM pg_attribute a
                WHERE a.attrelid = 'memory_embeddings'::regclass
                  AND a.attname = 'embedding'
                  AND a.atttypid = 'vector'::regtype
                  AND NOT a.attisdropped
                  AND a.atttypmod = {dimension}
            ) OR EXISTS (
                SELECT 1 FROM (SELECT embedding_model FROM memory_embeddings LIMIT 1) sample
                WHERE sample.embedding_model IS DISTINCT FROM {model_literal}
            ) THEN
                RAISE EXCEPTION 'embedding 配置与当前向量表不一致';
            END IF;
        END $$;
        "#
    )
}

fn build_combined_cached_recall_sql(
    plan: &SearchPlan,
    settings: &crate::config::EmbeddingSettings,
    embedding: &[f32],
) -> ToolResult<String> {
    // What：在查询向量已缓存时，将字面召回与向量召回合并为单次 1 RTT Simple Query 批处理。
    // Why：避免在跨洋隧道或 PgBouncer pool_size=1 下支付两次串行 RTT，并减半网络尾延迟概率。
    let dimension = i32::try_from(settings.dimension)
        .ok()
        .filter(|value| (1..=2000).contains(value))
        .ok_or("配置中的 embedding 维度超出范围")?;
    if settings.model.trim().is_empty()
        || !(0.0..=2.0).contains(&settings.fallback_max_distance)
    {
        return Err("embedding 配置无效".into());
    }
    let literal_sql = build_literal_search_sql(plan)?;
    let vector = format_vector_literal(embedding)?;
    let model_literal = sql_escape_string(&settings.model)?;
    let field_enabled = |name: &str| plan.fields.iter().any(|field| field == name);
    let rerank_keywords = if field_enabled("keywords") { "keywords_text" } else { "''::text" };
    let rerank_content = if field_enabled("content") { "content_text" } else { "''::text" };
    let rerank_recall_when = if field_enabled("recall_when") { "recall_when_text" } else { "''::text" };
    let chunk_budget = CANDIDATE_BUDGET * 4;
    let preamble = vector_guard_preamble_sql(chunk_budget, dimension, &model_literal);
    Ok(format!(
        r#"
        {preamble}
        WITH
        v_scoped AS MATERIALIZED (
            SELECT e.memory_uuid, u.updated_at, e.chunk_index,
                e.content_start_byte, e.content_end_byte, e.title_path,
                (e.embedding <=> '{vector}'::vector) AS distance
            FROM memory_embeddings e
            JOIN memory_units u ON u.uuid = e.memory_uuid AND u.revision = e.source_revision
            WHERE e.embedding_model = {model_literal} AND e.embedding_dimension = {dimension}
                AND u.status IN ('active', 'pending')
            ORDER BY e.embedding <=> '{vector}'::vector
            LIMIT {chunk_budget}
        ),
        k_rows AS (
            SELECT 'k'::text AS route, row_number() OVER ()::bigint AS ord,
                memory_uuid, title_text, status, summary_text,
                content_preview, matched_fields, score, updated_at,
                keywords_text, content_text, recall_when_text,
                ARRAY[]::bigint[] AS chunk_starts,
                ARRAY[]::bigint[] AS chunk_ends,
                ARRAY[]::text[] AS chunk_titles
            FROM ({literal_sql}) k_sub
        ),
        v_rows AS (
            SELECT 'v'::text AS route, row_number() OVER ()::bigint AS ord,
                v_sub.*
            FROM (
                SELECT memory_uuid::text AS memory_uuid, title_text, status, summary_text,
                    NULL::text AS content_preview, ARRAY[]::text[] AS matched_fields,
                    (1 - distance)::real AS score, memories.updated_at::text AS updated_at,
                    {rerank_keywords} AS keywords_text,
                    {rerank_content} AS content_text,
                    {rerank_recall_when} AS recall_when_text,
                    memories.chunk_starts, memories.chunk_ends, memories.chunk_titles
                FROM (
                    SELECT memory_uuid, min(distance) AS distance, max(updated_at) AS updated_at,
                        (array_agg(content_start_byte ORDER BY distance ASC, chunk_index ASC))[1:{VECTOR_HIT_CHUNKS_PER_MEMORY}] AS chunk_starts,
                        (array_agg(content_end_byte ORDER BY distance ASC, chunk_index ASC))[1:{VECTOR_HIT_CHUNKS_PER_MEMORY}] AS chunk_ends,
                        (array_agg(title_path ORDER BY distance ASC, chunk_index ASC))[1:{VECTOR_HIT_CHUNKS_PER_MEMORY}] AS chunk_titles
                    FROM v_scoped WHERE distance <= {max_distance} GROUP BY memory_uuid
                ) memories
                JOIN memory_search_index USING (memory_uuid)
                WHERE status IN ('active', 'pending')
                ORDER BY distance ASC, title_text ASC, memory_uuid ASC
                LIMIT {CANDIDATE_BUDGET}
            ) v_sub
        )
        SELECT route, memory_uuid, title_text, status, summary_text,
            content_preview, matched_fields, score, updated_at,
            keywords_text, content_text, recall_when_text,
            chunk_starts, chunk_ends, chunk_titles
        FROM (
            SELECT * FROM k_rows
            UNION ALL
            SELECT * FROM v_rows
        ) combined
        ORDER BY route ASC, ord ASC;
        COMMIT;
        "#,
        max_distance = settings.fallback_max_distance,
    ))
}

async fn search_combined_cached_recall(
    context: &super::ToolContext<'_>,
    plan: &SearchPlan,
    settings: &crate::config::EmbeddingSettings,
    embedding: &[f32],
) -> ToolResult<(SearchOutcome, SearchOutcome)> {
    let sql = build_combined_cached_recall_sql(plan, settings, embedding)?;
    let rows = fetch_all_readonly_with_retry(context.profile_pool, &sql, true).await?;
    let mut keyword_results = Vec::new();
    let mut vector_results = Vec::new();
    for row in rows {
        let route: String = row.try_get(0)?;
        let memory_uuid: String = row.try_get(1)?;
        let title_norm: String = row.try_get(2)?;
        let status: String = row.try_get(3)?;
        let summary: String = row.try_get(4)?;
        let content_preview: Option<String> = row.try_get(5)?;
        let matched_fields: Vec<String> = row.try_get(6)?;
        let score: f32 = row.try_get(7)?;
        let updated_at: String = row.try_get(8)?;
        let keywords: String = row.try_get(9)?;
        let content: String = row.try_get(10)?;
        let recall_when: String = row.try_get(11)?;
        let chunk_starts: Vec<i64> = row.try_get(12)?;
        let chunk_ends: Vec<i64> = row.try_get(13)?;
        let chunk_titles: Vec<String> = row.try_get(14)?;
        let vector_range = chunk_starts
            .into_iter()
            .zip(chunk_ends)
            .zip(chunk_titles)
            .filter_map(|((start, end), title_path)| {
                let start_byte = usize::try_from(start).ok()?;
                let end_byte = usize::try_from(end).ok()?;
                (end_byte > start_byte).then_some(VectorHitRange {
                    start_byte,
                    end_byte,
                    title_path,
                })
            })
            .collect();
        let candidate = SearchCandidate {
            memory_uuid,
            title_norm,
            status,
            summary,
            content_preview,
            matched_fields,
            score,
            updated_at,
            vector_range,
            rerank_source: RerankSource {
                keywords,
                content,
                recall_when,
            },
        };
        if route == "k" {
            keyword_results.push(candidate);
        } else {
            vector_results.push(candidate);
        }
    }
    Ok((
        SearchOutcome {
            rerank: false,
            errors: Vec::new(),
            results: keyword_results,
        },
        SearchOutcome {
            rerank: false,
            errors: Vec::new(),
            results: vector_results,
        },
    ))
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
    .await?;
    let vector = format_vector_literal(&embedding)?;
    let model_literal = sql_escape_string(&settings.model)?;
    let field_enabled = |name: &str| plan.fields.iter().any(|field| field == name);
    let rerank_keywords = if field_enabled("keywords") { "keywords_text" } else { "''::text" };
    let rerank_content = if field_enabled("content") { "content_text" } else { "''::text" };
    let rerank_recall_when = if field_enabled("recall_when") { "recall_when_text" } else { "''::text" };
    let chunk_budget = CANDIDATE_BUDGET * 4;
    let preamble = vector_guard_preamble_sql(chunk_budget, dimension, &model_literal);
    let sql = format!(
        r#"
        {preamble}
        WITH scoped AS MATERIALIZED (
            SELECT e.memory_uuid, u.updated_at, e.chunk_index,
                e.content_start_byte, e.content_end_byte, e.title_path,
                (e.embedding <=> '{vector}'::vector) AS distance
            FROM memory_embeddings e
            JOIN memory_units u ON u.uuid = e.memory_uuid AND u.revision = e.source_revision
            WHERE e.embedding_model = {model_literal} AND e.embedding_dimension = {dimension}
                AND u.status IN ('active', 'pending')
            ORDER BY e.embedding <=> '{vector}'::vector
            LIMIT {chunk_budget}
        )
        SELECT memory_uuid::text, title_text, status, summary_text,
            (1 - distance)::real AS score, memories.updated_at::text,
            {rerank_keywords}, {rerank_content}, {rerank_recall_when},
            memories.chunk_starts, memories.chunk_ends, memories.chunk_titles
        FROM (
            SELECT memory_uuid, min(distance) AS distance, max(updated_at) AS updated_at,
                (array_agg(content_start_byte ORDER BY distance ASC, chunk_index ASC))[1:{VECTOR_HIT_CHUNKS_PER_MEMORY}] AS chunk_starts,
                (array_agg(content_end_byte ORDER BY distance ASC, chunk_index ASC))[1:{VECTOR_HIT_CHUNKS_PER_MEMORY}] AS chunk_ends,
                (array_agg(title_path ORDER BY distance ASC, chunk_index ASC))[1:{VECTOR_HIT_CHUNKS_PER_MEMORY}] AS chunk_titles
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
    let rows = fetch_all_readonly_with_retry(context.profile_pool, &sql, true).await?;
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
        let chunk_starts: Vec<i64> = row.try_get(9)?;
        let chunk_ends: Vec<i64> = row.try_get(10)?;
        let chunk_titles: Vec<String> = row.try_get(11)?;
        let vector_range = chunk_starts
            .into_iter()
            .zip(chunk_ends)
            .zip(chunk_titles)
            .filter_map(|((start, end), title_path)| {
                let start_byte = usize::try_from(start).ok()?;
                let end_byte = usize::try_from(end).ok()?;
                (end_byte > start_byte).then_some(VectorHitRange {
                    start_byte,
                    end_byte,
                    title_path,
                })
            })
            .collect();
        results.push(SearchCandidate {
            memory_uuid,
            title_norm,
            status,
            summary,
            content_preview: None,
            matched_fields: Vec::new(),
            score,
            updated_at,
            vector_range,
            rerank_source: RerankSource {
                keywords,
                content,
                recall_when,
            },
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
    // What：在合并完 K/V 候选与 vector_range 后组装裁剪证据文档，调用 rerank provider 重排并按阈值过滤。
    // Why：消除独立回查 DB RTT，并让 K+V 双命中候选都能利用 vector_range 裁剪超长正文。
    let Some(settings) = context.rerank_settings else {
        eprintln!("search_memory rerank_failed: configuration unavailable");
        outcome.errors.push("rerank_failed");
        return Ok(outcome);
    };
    let documents = outcome
        .results
        .iter()
        .map(|candidate| build_candidate_rerank_document(plan, candidate))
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

fn build_search_response(profile: &str, outcome: SearchOutcome) -> serde_json::Value {
    // What：将两路召回携带的候选字段组装为规范的 search_memory JSON 响应。
    // Why：以召回时的可见状态为准，避免输出阶段额外查询工作态，并供 CLI 与 daemon 共享。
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
    serde_json::json!({
        "state": if failed { "error" } else { "success" },
        "tool": "search_memory",
        "data": {
            "results": results,
            "count": count
        },
        "error": error,
        "profile": profile
    })
}

#[cfg(test)]
mod tests {
    use super::{
        RERANK_CONTENT_BUDGET_BYTES, RerankSource, SearchCandidate, SearchOutcome, SearchPlan,
        SearchTermsPlan, VectorHitRange, apply_rerank_results, build_combined_cached_recall_sql,
        build_literal_search_sql, build_query_term_patterns, build_semantic_query,
        extract_rerank_content, format_rerank_document, format_vector_literal,
        is_retryable_readonly_db_error, merge_recalls, parse_search_request, sql_escape_string,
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
        let hit = VectorHitRange {
            start_byte: 10,
            end_byte: 40,
            title_path: "架构 > 索引".to_string(),
        };
        v1.vector_range = vec![hit.clone()];
        v1.matched_fields = vec!["title".to_string(), "summary".to_string()];
        let v2 = test_candidate("u3");
        let (merged, errors) = merge_recalls(
            Ok(SearchOutcome { results: vec![k1, k2], rerank: false, errors: vec![] }),
            Ok(SearchOutcome { results: vec![v1, v2], rerank: false, errors: vec![] }),
        );
        assert!(errors.is_empty());
        let ids = merged.iter().map(|c| c.memory_uuid.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, vec!["u1", "u2", "u3"]);
        assert_eq!(merged[0].vector_range, vec![hit]);
        assert_eq!(merged[0].matched_fields, vec!["title", "summary"]);

        // 向量排在关键词前时，双命中仍应保留关键词路的 content_preview
        let v_first = test_candidate("u_dual");
        let mut k_second = test_candidate("u_dual");
        k_second.matched_fields = vec!["content".to_string()];
        k_second.content_preview = Some("命中的正文预览".to_string());
        let k_other = test_candidate("u_other");
        let (merged2, _) = merge_recalls(
            Ok(SearchOutcome { results: vec![k_other, k_second], rerank: false, errors: vec![] }),
            Ok(SearchOutcome { results: vec![v_first], rerank: false, errors: vec![] }),
        );
        let dual = merged2.iter().find(|c| c.memory_uuid == "u_dual").unwrap();
        assert_eq!(dual.content_preview.as_deref(), Some("命中的正文预览"));
        assert_eq!(dual.matched_fields, vec!["content"]);
    }

    #[test]
    fn extract_rerank_content_keeps_keyword_match_when_remaining_budget_is_narrow() {
        // What：剩余预算小于窗口半径（如 300B < 360B）时，裁剪窗口仍必须包含命中词本身。
        // Why：避免从左边界硬截断导致整窗只保留关键词之前的无关文本。
        let vec_chunk = "A".repeat(2700);
        let gap = "B".repeat(2300);
        let needle = "UNIQUE_NEEDLE_5000";
        let tail = "C".repeat(1000);
        let doc = format!("{vec_chunk}{gap}{needle}{tail}");
        let ranges = vec![VectorHitRange {
            start_byte: 0,
            end_byte: vec_chunk.len(),
            title_path: String::new(),
        }];
        let cropped = extract_rerank_content(&doc, &ranges, &[needle.to_string()], "查找关键证据");
        assert!(cropped.contains(needle), "剩余预算不足 360B 时不应丢失命中关键词");
        assert!(cropped.len() <= RERANK_CONTENT_BUDGET_BYTES + 128);
    }

    #[test]
    fn extract_rerank_content_preserves_short_and_crops_long_with_vector_and_keyword_evidence() {
        // 1) 短文原文直通
        let short = "短记忆正文🧠不裁剪";
        let out_short = extract_rerank_content(short, &[], &["记忆".to_string()], "短记忆");
        assert_eq!(out_short.as_ref(), short);

        // 2) 长文：带 vector_range + title_path + 远端关键词（含变长小写 Unicode 'İ'）
        let head = "前言背景段落\n".repeat(120); // ~2400B
        let vec_marker = "关键语义段落：使用 HNSW 与原子换表。\n";
        let vec_start = head.len();
        let mid_chunk = format!("{vec_marker}{}", "常规说明文字。\n".repeat(20));
        let vec_end = vec_start + mid_chunk.len();
        let filler = format!("İstanbul 变长字符🧠{}\n", "无关填充行\n".repeat(300));
        let kw_marker = "远端关键词证据：NEEDLE_ALPHA 配置详情。\n";
        let tail = "尾部噪音。\n".repeat(200);
        let long_doc = format!("{head}{mid_chunk}{filler}{kw_marker}{tail}");
        assert!(long_doc.len() > 10_000);

        let ranges = vec![VectorHitRange {
            start_byte: vec_start,
            end_byte: vec_end,
            title_path: "设计 > 索引切换".to_string(),
        }];
        let cropped = extract_rerank_content(
            &long_doc,
            &ranges,
            &["needle_alpha".to_string()],
            "如何安全切换索引",
        );
        assert!(cropped.contains("[section] 设计 > 索引切换"));
        assert!(cropped.contains(vec_marker.trim()));
        assert!(cropped.contains("NEEDLE_ALPHA"));
        assert!(cropped.len() <= RERANK_CONTENT_BUDGET_BYTES + 256);

        // 3) 越界或落在 UTF-8 多字节中间的脏 vector_range 绝不 panic，且无正文命中时兜底返回头部
        let dirty = vec![
            VectorHitRange { start_byte: 999_999, end_byte: 1_000_010, title_path: String::new() },
            VectorHitRange { start_byte: 1, end_byte: 5, title_path: String::new() },
        ];
        let fallback = extract_rerank_content(&long_doc, &dirty, &["不存在的词xyz".to_string()], "无匹配");
        assert!(!fallback.is_empty());
        assert!(fallback.len() <= RERANK_CONTENT_BUDGET_BYTES + 128);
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

    #[test]
    fn combined_cached_recall_sql_and_retry_classifier_work() {
        let plan = SearchPlan {
            query: "mem012 索引".to_string(),
            semantic_query: "mem012 索引".to_string(),
            effective_limit: 5,
            fields: vec!["title".to_string(), "summary".to_string()],
            terms: SearchTermsPlan {
                all: vec!["mem012".to_string()],
                none: Vec::new(),
                any: Vec::new(),
            },
        };
        let settings = crate::config::EmbeddingSettings {
            api: "http://example".into(),
            api_type: "embeddings".into(),
            key: String::new(),
            model: "BAAI/bge-m3".into(),
            dimension: 2,
            fallback_max_distance: 0.5,
            proxy: None,
        };
        let sql = build_combined_cached_recall_sql(&plan, &settings, &[0.5, -0.5]).unwrap();
        assert!(sql.contains("BEGIN READ ONLY;"));
        assert!(sql.contains("LOCK TABLE memory_embeddings IN ACCESS SHARE MODE;"));
        assert!(sql.contains("SET LOCAL hnsw.ef_search = 160;"));
        assert!(sql.contains("SELECT embedding_model FROM memory_embeddings LIMIT 1"));
        assert!(sql.contains("UNION ALL"));
        assert!(sql.contains("SELECT * FROM k_rows"));
        assert!(sql.contains("SELECT * FROM v_rows"));
        assert!(sql.contains("COMMIT;"));
        assert!(is_retryable_readonly_db_error(&sqlx::Error::PoolTimedOut));
        assert!(!is_retryable_readonly_db_error(&sqlx::Error::RowNotFound));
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
            rerank_source: RerankSource::default(),
        }
    }
}
