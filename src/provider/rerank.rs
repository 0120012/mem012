#![allow(dead_code)]

use std::borrow::Cow;
use std::time::Duration;

use futures_util::{StreamExt, TryStreamExt, stream};
use serde::Deserialize;

use super::http::{http_client_with_timeout, provider_endpoint};

// 备注：当前已接入 search_memory 重排；provider 协议细节仍需随模型返回格式迭代。

type ProviderResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const RERANK_MAX_PAIR_TOKENS: usize = 8192;
const RERANK_MAX_BATCH_CHUNKS: usize = 40;
const RERANK_MAX_BATCH_TOKENS: usize = 32768;
// Why：与 embedding 并发度保持一致，用有界流式并发消除双批波次屏障。
const RERANK_BATCH_CONCURRENCY: usize = 4;
// Why：XLM-R/BGE 分词下每个 UTF-8 字节最多对应约 1 token；按 2x 安全余量取字节保守上界，
// 常规短文档批次可直接跳过 16MB tokenizer.json 冷加载而不冒险触发模型截断或超限。
const RERANK_FAST_PAIR_BYTES: usize = RERANK_MAX_PAIR_TOKENS / 2;
const RERANK_FAST_BATCH_BYTES: usize = RERANK_MAX_BATCH_TOKENS / 2;
const RERANK_PAIR_OVERHEAD_BYTES: usize = 32;
// Why：rerank 仅服务交互式搜索，15s 超时失败即降级返回召回结果，避免阻塞 180s。
const INTERACTIVE_RERANK_TIMEOUT: Duration = Duration::from_secs(15);
const RERANK_TOKENIZER_BYTES: &[u8] =
    include_bytes!("../../models/bge-reranker-v2-m3/tokenizer.json");

// What：调用外部 rerank provider，对 query 和候选文本做相关性重排。
// Why：搜索工具只应该消费稳定的 index/score 结果，provider 协议细节集中在这一层适配。
pub async fn rerank_text_documents(
    settings: &crate::config::RerankSettings,
    query: &str,
    documents: &[String],
) -> ProviderResult<Vec<RerankResult>> {
    let query = validate_query(query)?;
    if documents.is_empty() {
        return Ok(Vec::new());
    }
    request_chunked_rerank(settings, query, documents).await
}

pub struct RerankResult {
    pub index: usize,
    pub score: f32,
}

struct RerankBatch<'a> {
    chunks: Vec<Cow<'a, str>>,
    owners: Vec<usize>,
}

fn fast_pack_rerank_batches<'a>(
    query: &str,
    documents: &'a [String],
) -> Option<Vec<RerankBatch<'a>>> {
    // What：当每篇文档均落入单 pair 字节安全上界时，免分词直接按 (<=40 篇, <=16KB) 贪心分批。
    // Why：即使候选超过 40 篇或总量超过 16KB，只要无需单篇切块就能彻底跳过 16MB tokenizer 冷解析。
    let mut batches = Vec::new();
    let mut chunks = Vec::new();
    let mut owners = Vec::new();
    let mut batch_bytes = 0usize;
    for (owner, document) in documents.iter().enumerate() {
        let pair_bytes = query
            .len()
            .saturating_add(document.len())
            .saturating_add(RERANK_PAIR_OVERHEAD_BYTES);
        if pair_bytes > RERANK_FAST_PAIR_BYTES {
            return None;
        }
        if !chunks.is_empty()
            && (chunks.len() == RERANK_MAX_BATCH_CHUNKS
                || batch_bytes.saturating_add(pair_bytes) > RERANK_FAST_BATCH_BYTES)
        {
            batches.push(RerankBatch {
                chunks: std::mem::take(&mut chunks),
                owners: std::mem::take(&mut owners),
            });
            batch_bytes = 0;
        }
        chunks.push(Cow::Borrowed(document.as_str()));
        owners.push(owner);
        batch_bytes = batch_bytes.saturating_add(pair_bytes);
    }
    if !chunks.is_empty() {
        batches.push(RerankBatch { chunks, owners });
    }
    Some(batches)
}

fn tokenize_rerank_batches<'a>(
    tokenizer: &tokenizers::Tokenizer,
    query: &str,
    documents: &'a [String],
) -> ProviderResult<Vec<RerankBatch<'a>>> {
    // What：对含超长文档的候选集按精确 pair token 预算切块并打包批次。
    // Why：单篇超过字节安全上界时必须使用真实分词器保证全覆盖且不越过 8192/32768 窗口。
    let reserved = tokenizer.encode((query, ""), true)?.len();
    let capacity = RERANK_MAX_PAIR_TOKENS
        .checked_sub(reserved)
        .filter(|size| *size > 0)
        .ok_or("rerank query 已耗尽模型预算")?;
    let mut batches = Vec::new();
    let mut chunks = Vec::new();
    let mut owners = Vec::new();
    let mut tokens = 0usize;
    for (owner, document) in documents.iter().enumerate() {
        for (chunk, count) in split_rerank_document_with_capacity(tokenizer, query, document, capacity)? {
            if !chunks.is_empty()
                && (chunks.len() == RERANK_MAX_BATCH_CHUNKS
                    || tokens + count > RERANK_MAX_BATCH_TOKENS)
            {
                batches.push(RerankBatch {
                    chunks: std::mem::take(&mut chunks),
                    owners: std::mem::take(&mut owners),
                });
                tokens = 0;
            }
            chunks.push(Cow::Owned(chunk));
            owners.push(owner);
            tokens += count;
        }
    }
    if !chunks.is_empty() {
        batches.push(RerankBatch { chunks, owners });
    }
    Ok(batches)
}

fn ensure_supported_rerank_model(model: &str) -> ProviderResult<()> {
    if !matches!(model, "BAAI/bge-reranker-v2-m3" | "bge-reranker-v2-m3") {
        return Err(format!("尚未冻结 rerank 模型的 tokenizer: {model}").into());
    }
    Ok(())
}

fn split_rerank_document(
    tokenizer: &tokenizers::Tokenizer, query: &str, document: &str,
) -> ProviderResult<Vec<String>> {
    let reserved = tokenizer.encode((query, ""), true)?.len();
    let capacity = RERANK_MAX_PAIR_TOKENS
        .checked_sub(reserved)
        .filter(|size| *size > 0)
        .ok_or("rerank query 已耗尽模型预算")?;
    Ok(split_rerank_document_with_capacity(tokenizer, query, document, capacity)?
        .into_iter()
        .map(|(chunk, _)| chunk)
        .collect())
}

fn split_rerank_document_with_capacity(
    tokenizer: &tokenizers::Tokenizer, query: &str, document: &str, capacity: usize,
) -> ProviderResult<Vec<(String, usize)>> {
    // What：按实际 pair 预算切分原文，保留重叠与全部原文字节，并返回每块精确 token 数。
    // Why：短文档一次 pair 编码直接放行、长文档用二分回退定位边界，消除重复分词与线性扫描。
    let whole_tokens = tokenizer.encode((query, document), true)?.len();
    if whole_tokens <= RERANK_MAX_PAIR_TOKENS {
        return Ok(vec![(document.to_string(), whole_tokens)]);
    }
    let encoding = tokenizer.encode(document, false)?;
    let offsets = encoding.get_offsets();
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < offsets.len() {
        let begin = if start == 0 { 0 } else { offsets[start].0 };
        let initial_end = (start + capacity).min(offsets.len());
        let (end, text, count) = fit_rerank_chunk_end(
            tokenizer, query, document, offsets, start, begin, initial_end,
        )?;
        chunks.push((text.to_string(), count));
        if end == offsets.len() { break; }
        start = end - 80.min((end - start) / 2);
    }
    Ok(chunks)
}

fn fit_rerank_chunk_end<'a>(
    tokenizer: &tokenizers::Tokenizer,
    query: &str,
    document: &'a str,
    offsets: &[(usize, usize)],
    start: usize,
    begin: usize,
    initial_end: usize,
) -> ProviderResult<(usize, &'a str, usize)> {
    // What：在 [start + 1, initial_end] 中寻找满足 8192 token 预算的最大切分终点。
    // Why：先试初值，超限时二分收窄，避免原 end -= 1 在超长文本上退化为上百次全量分词。
    let measure = |end: usize| -> ProviderResult<(&'a str, usize)> {
        let finish = if end == offsets.len() { document.len() } else { offsets[end].0 };
        let text = document.get(begin..finish).ok_or("rerank 分块不是有效 UTF-8 边界")?;
        let count = tokenizer.encode((query, text), true)?.len();
        Ok((text, count))
    };
    let (text, count) = measure(initial_end)?;
    if !text.is_empty() && count <= RERANK_MAX_PAIR_TOKENS {
        return Ok((initial_end, text, count));
    }
    let (mut lo, mut hi) = (start + 1, initial_end.saturating_sub(1));
    let mut best: Option<(usize, &'a str, usize)> = None;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let (text, count) = measure(mid)?;
        if text.is_empty() {
            // Why：相邻零宽/共享偏移 token 产生空切片，必须向右推进 lo，不能误缩 hi。
            lo = mid + 1;
        } else if count <= RERANK_MAX_PAIR_TOKENS {
            best = Some((mid, text, count));
            lo = mid + 1;
        } else {
            if mid == 0 { break; }
            hi = mid - 1;
        }
    }
    best.ok_or_else(|| "rerank 预算无法容纳一个原文字符".into())
}

async fn score_rerank_batch(
    settings: &crate::config::RerankSettings,
    query: &str,
    batch: RerankBatch<'_>,
) -> ProviderResult<Vec<(usize, f32)>> {
    // What：校验一批块的完整评分，并映射为 (原记忆索引, 分数) 列表。
    // Why：返回独立归并结果便于流式并发执行，无需共享可变分数数组或手写双批屏障。
    debug_assert_eq!(batch.chunks.len(), batch.owners.len());
    let response = request_rerank(settings, query, &batch.chunks).await?;
    let normalized = normalize_results(response.results, batch.chunks.len())?;
    Ok(normalized
        .into_iter()
        .map(|result| (batch.owners[result.index], result.score))
        .collect())
}

async fn request_chunked_rerank(
    settings: &crate::config::RerankSettings,
    query: &str,
    documents: &[String],
) -> ProviderResult<Vec<RerankResult>> {
    // What：优先免分词快打包，超长文档再按精确预算分块，并以有界流式并发向 provider 评分。
    // Why：消除双批波次等待空洞，同时在 1-80 篇常规候选上跳过 16MB tokenizer 冷解析。
    ensure_supported_rerank_model(&settings.model)?;
    let batches = match fast_pack_rerank_batches(query, documents) {
        Some(batches) => batches,
        None => {
            let tokenizer = load_rerank_tokenizer(&settings.model)?;
            tokenize_rerank_batches(tokenizer, query, documents)?
        }
    };
    let mut scores = vec![f32::NEG_INFINITY; documents.len()];
    let batch_futs: Vec<_> = batches
        .into_iter()
        .map(|batch| score_rerank_batch(settings, query, batch))
        .collect();
    let batch_scores: Vec<Vec<(usize, f32)>> = stream::iter(batch_futs)
        .buffer_unordered(RERANK_BATCH_CONCURRENCY)
        .try_collect()
        .await?;
    for entries in batch_scores {
        for (owner, score) in entries {
            scores[owner] = scores[owner].max(score);
        }
    }
    debug_assert!(scores.iter().all(|score| score.is_finite()));
    let mut results = scores
        .into_iter()
        .enumerate()
        .map(|(index, score)| RerankResult { index, score })
        .collect::<Vec<_>>();
    results.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.index.cmp(&b.index)));
    Ok(results)
}

pub(crate) fn load_rerank_tokenizer(model: &str) -> ProviderResult<&'static tokenizers::Tokenizer> {
    // What：校验模型后，返回进程内懒加载的共享分词器。
    // Why：避免每次重排重复解析大词表，也避免复制缓存中的分词器。
    ensure_supported_rerank_model(model)?;
    static TOKENIZER: std::sync::OnceLock<ProviderResult<tokenizers::Tokenizer>> =
        std::sync::OnceLock::new();
    TOKENIZER.get_or_init(parse_rerank_tokenizer).as_ref()
        .map_err(|error| error.to_string().into())
}

fn parse_rerank_tokenizer() -> ProviderResult<tokenizers::Tokenizer> {
    // What：解析编译期嵌入的冻结模型分词器，并关闭隐式截断与填充。
    // Why：资源经 include_bytes! 编译进只读段，SHA256 交由单元测试校验，运行期省去 ~90ms 哈希计算。
    let mut tokenizer = tokenizers::Tokenizer::from_bytes(RERANK_TOKENIZER_BYTES)?;
    tokenizer.with_truncation(None)?;
    tokenizer.with_padding(None);
    Ok(tokenizer)
}

#[derive(Deserialize)]
struct RerankResponse {
    results: Vec<RerankResponseItem>,
}

#[derive(Deserialize)]
struct RerankResponseItem {
    index: usize,
    #[serde(alias = "score")]
    relevance_score: f32,
}

fn validate_query(query: &str) -> ProviderResult<&str> {
    let query = query.trim();
    if query.is_empty() {
        Err("rerank query 不能为空".into())
    } else {
        Ok(query)
    }
}

async fn request_rerank(
    settings: &crate::config::RerankSettings,
    query: &str,
    documents: &[Cow<'_, str>],
) -> ProviderResult<RerankResponse> {
    let endpoint = provider_endpoint(&settings.api, &settings.api_type)?;
    let request = http_client_with_timeout(settings.proxy.as_deref(), INTERACTIVE_RERANK_TIMEOUT)?
        .post(endpoint)
        .json(&serde_json::json!({ "model": settings.model, "query": query, "documents": documents, "top_n": documents.len() }));
    let request = if settings.key.trim().is_empty() {
        request
    } else {
        request.bearer_auth(&settings.key)
    };
    Ok(request.send().await?.error_for_status()?.json().await?)
}

fn normalize_results(
    results: Vec<RerankResponseItem>,
    document_count: usize,
) -> ProviderResult<Vec<RerankResult>> {
    // What：要求每份文档恰好对应一个有限评分。
    // Why：部分、重复或畸形评分不能冒充一次完整成功的重排。
    if results.len() != document_count {
        return Err("rerank 评分数量与文档数量不一致".into());
    }
    let mut output = Vec::with_capacity(results.len());
    let mut seen = std::collections::HashSet::new();
    for result in results {
        if result.index >= document_count {
            return Err(format!("rerank 返回越界 index: {}", result.index).into());
        }
        if !seen.insert(result.index) || !result.relevance_score.is_finite() {
            return Err("rerank 返回重复 index 或非有限评分".into());
        }
        output.push(RerankResult {
            index: result.index,
            score: result.relevance_score,
        });
    }
    output.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.index.cmp(&b.index)));
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::{
        RERANK_MAX_BATCH_CHUNKS, RERANK_MAX_BATCH_TOKENS, RERANK_MAX_PAIR_TOKENS,
        RERANK_TOKENIZER_BYTES, fast_pack_rerank_batches, fit_rerank_chunk_end,
        load_rerank_tokenizer, split_rerank_document,
    };

    #[test]
    fn frozen_rerank_tokenizer_sha256_matches() {
        use sha2::{Digest, Sha256};
        assert_eq!(
            format!("{:x}", Sha256::digest(RERANK_TOKENIZER_BYTES)),
            "69564b696052886ed0ac63fa393e928384e0f8caada38c1f4864a9bfbf379c15"
        );
    }

    #[test]
    fn fast_pack_handles_multi_batch_within_real_tokenizer_limits() {
        let tokenizer = load_rerank_tokenizer("BAAI/bge-reranker-v2-m3").unwrap();
        let query = "排查 PostgreSQL 索引与内存优化";
        let docs = vec![
            "中文测试🧠".repeat(200),
            "a!@#$%^&*()_+-=[]{}|;':,./<>?".repeat(100),
            " \n\t".repeat(500),
        ];
        let batches = fast_pack_rerank_batches(query, &docs).expect("短文档应命中免分词快打包");
        assert_eq!(batches.len(), 1);
        for batch in &batches {
            assert!(batch.chunks.len() <= RERANK_MAX_BATCH_CHUNKS);
            let mut total_tokens = 0;
            for chunk in &batch.chunks {
                let count = tokenizer.encode((query, chunk.as_ref()), true).unwrap().len();
                assert!(count <= RERANK_MAX_PAIR_TOKENS);
                total_tokens += count;
            }
            assert!(total_tokens <= RERANK_MAX_BATCH_TOKENS);
        }

        // 超过 40 篇短文档也应免分词拆成多批并保留全部 owner
        let many_short = (0..65).map(|i| format!("doc-{i} 短文本内容")).collect::<Vec<_>>();
        let multi = fast_pack_rerank_batches(query, &many_short).expect("多批短文档应免分词打包");
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].chunks.len(), 40);
        assert_eq!(multi[1].chunks.len(), 25);
        let owners = multi.iter().flat_map(|b| b.owners.iter().copied()).collect::<Vec<_>>();
        assert_eq!(owners, (0..65).collect::<Vec<_>>());

        // 20 篇 2KB 文档（总量 > 16KB）也应免分词拆成多批
        let many_med = (0..20).map(|_| "x".repeat(2000)).collect::<Vec<_>>();
        let med_batches = fast_pack_rerank_batches(query, &many_med).expect("20x2KB 应免分词分批");
        assert!(med_batches.len() >= 3);
        assert_eq!(med_batches.iter().map(|b| b.chunks.len()).sum::<usize>(), 20);

        // 单篇超过 4096B 安全上界时回退到真实分词器
        let oversized = vec!["a".repeat(5000)];
        assert!(fast_pack_rerank_batches(query, &oversized).is_none());
    }

    #[test]
    fn fit_rerank_chunk_end_advances_past_zero_length_shared_offsets() {
        // What：当二分中点落到共享起点的空切片时，应向右推进找到合法非空切分。
        // Why：防止 SentencePiece 零宽 token 导致二分向左侧空区间收缩并误报预算不足。
        let tokenizer = load_rerank_tokenizer("BAAI/bge-reranker-v2-m3").unwrap();
        let long_tail = "word ".repeat(9000);
        let doc = format!("ok {long_tail}");
        // 前 6 个偏移全部共享起点 0，第 7 个在字节 3（"ok "），末尾超出 8192 token
        let offsets = vec![
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (3, 8),
            (doc.len(), doc.len()),
        ];
        let (end, text, count) =
            fit_rerank_chunk_end(tokenizer, "查询", &doc, &offsets, 0, 0, offsets.len()).unwrap();
        assert_eq!(end, 6);
        assert_eq!(text, "ok ");
        assert!(count <= RERANK_MAX_PAIR_TOKENS);
    }

    #[test]
    fn overlapping_chunks_keep_boundary_evidence_together() {
        // What：将唯一证据放在切分边界附近，验证至少一个块完整保留它。
        // Why：全文字节覆盖仍可能拆散短证据，重叠应避免这种相关性损失。
        let tokenizer = load_rerank_tokenizer("BAAI/bge-reranker-v2-m3").unwrap();
        let query = "如何安全升级并回滚";
        let mut document = "background ".repeat(20000);
        let boundary = split_rerank_document(&tokenizer, query, &document).unwrap()[0].len();
        let evidence = "安全升级的完整证据：先备份再原子换表，失败保留旧代。";
        document.insert_str(boundary - 5, evidence);
        let chunks = split_rerank_document(&tokenizer, query, &document).unwrap();
        assert!(chunks.iter().any(|chunk| chunk.contains(evidence)));
    }

    #[test]
    fn short_documents_and_query_budget_are_explicit() {
        // What：短文保持原样，query 耗尽预算时拒绝分块。
        // Why：不能为超长 query 静默裁剪，也不能丢失空白或空文档身份。
        let tokenizer = load_rerank_tokenizer("BAAI/bge-reranker-v2-m3").unwrap();
        for document in ["", "  标题\n原文🧠\n ", "\n\t "] {
            assert_eq!(split_rerank_document(&tokenizer, "查询", document).unwrap(), vec![document]);
        }
        let query = "检索 ".repeat(9000);
        assert!(split_rerank_document(&tokenizer, &query, "原文").is_err());
    }

    #[test]
    fn chunks_cover_unicode_original_within_pair_budget() {
        // What：验证带 emoji、换行和唯一段落的长文覆盖至末尾。
        // Why：分块必须保留原文且能被重新编码，不能漏掉边界或远端证据。
        let tokenizer = load_rerank_tokenizer("BAAI/bge-reranker-v2-m3").unwrap();
        let query = "查找末尾的升级说明";
        let document = (0..4000).map(|i| format!("第{i}段：中文🧠 café e\u{301} 升级资料。\n"))
            .collect::<String>() + "TAIL_RELEVANT\n";
        let chunks = split_rerank_document(&tokenizer, query, &document).unwrap();
        assert!(chunks.len() > 1);
        let (mut covered, mut previous) = (0, 0);
        for chunk in &chunks {
            assert!(tokenizer.encode((query, chunk.as_str()), true).unwrap().len() <= 8192);
            let start = previous + document[previous..].find(chunk.as_str()).unwrap();
            assert!(start <= covered);
            covered = covered.max(start + chunk.len());
            previous = start;
        }
        assert_eq!(covered, document.len());
        assert!(chunks.last().unwrap().ends_with("TAIL_RELEVANT\n"));
    }
}
