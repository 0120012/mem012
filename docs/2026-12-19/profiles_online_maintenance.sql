-- What：对已核查的单个 profile 数据库执行在线索引治理和常规清理。
-- Why：保留读写可用性，减少重复索引开销；每条语句须使用 autocommit。
-- 执行前核对目标、usage 结构、索引定义和权限；不包含 VACUUM FULL。
SET lock_timeout = '2s';
SET statement_timeout = '2min';
CREATE INDEX CONCURRENTLY IF NOT EXISTS memory_usage_use_count_idx ON public.memory_usage (use_count);
CREATE INDEX CONCURRENTLY IF NOT EXISTS memory_usage_last_used_at_idx ON public.memory_usage (last_used_at);
DROP INDEX CONCURRENTLY IF EXISTS public.memory_units_title_norm_trgm_idx;
DROP INDEX CONCURRENTLY IF EXISTS public.memory_units_summary_trgm_idx;
DROP INDEX CONCURRENTLY IF EXISTS public.memory_units_content_trgm_idx;
REINDEX INDEX CONCURRENTLY public.memory_embeddings_embedding_hnsw_idx;
REINDEX INDEX CONCURRENTLY public.memory_search_index_title_text_trgm_idx;
REINDEX INDEX CONCURRENTLY public.memory_search_index_summary_text_trgm_idx;
REINDEX INDEX CONCURRENTLY public.memory_search_index_keywords_text_trgm_idx;
REINDEX INDEX CONCURRENTLY public.memory_search_index_content_text_trgm_idx;
REINDEX INDEX CONCURRENTLY public.memory_search_index_recall_when_text_trgm_idx;
REINDEX INDEX CONCURRENTLY public.memory_search_index_all_text_trgm_idx;
VACUUM (ANALYZE) public.memory_embeddings;
VACUUM (ANALYZE) public.memory_units;
VACUUM (ANALYZE) public.memory_search_index;
VACUUM (ANALYZE) public.memory_usage;
