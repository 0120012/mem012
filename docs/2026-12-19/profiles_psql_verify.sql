-- What：输出同一 psql 会话维护前后的可审阅结果。
-- Why：只输出校验布尔值与数量，保留指纹私密性并量化关系空间变化。
WITH after_tables AS (
    SELECT relname,pg_total_relation_size(relid) AS bytes,n_live_tup,n_dead_tup
    FROM pg_stat_user_tables WHERE schemaname='public' AND relname IN ('memory_units','memory_search_index','memory_embeddings','memory_usage')
)
SELECT json_build_object(
    'database',current_database(),
    'before_memory_count',current_setting('mem012_maint.memory_count')::bigint,
    'memory_count',(SELECT count(*) FROM public.memory_units),
    'usage_count',(SELECT count(*) FROM public.memory_usage),
    'memory_rows_unchanged',(SELECT md5(COALESCE(string_agg(row_to_json(u)::text,'' ORDER BY uuid),'')) FROM public.memory_units u)=current_setting('mem012_maint.memory_hash'),
    'usage_rows_unchanged',(SELECT md5(COALESCE(string_agg(row_to_json(u)::text,'' ORDER BY memory_uuid),'')) FROM public.memory_usage u)=current_setting('mem012_maint.usage_hash'),
    'removed_indexes',current_setting('mem012_maint.drop_count')::int,
    'redundant_remaining',(SELECT count(*) FROM pg_indexes WHERE schemaname='public' AND indexname IN ('memory_units_title_norm_trgm_idx','memory_units_summary_trgm_idx','memory_units_content_trgm_idx')),
    'kept_indexes_valid',(SELECT count(*)=7 FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relname IN ('memory_embeddings_embedding_hnsw_idx','memory_search_index_title_text_trgm_idx','memory_search_index_summary_text_trgm_idx','memory_search_index_keywords_text_trgm_idx','memory_search_index_content_text_trgm_idx','memory_search_index_recall_when_text_trgm_idx','memory_search_index_all_text_trgm_idx') AND i.indisvalid AND i.indisready),
    'before_total_bytes',current_setting('mem012_maint.total_bytes')::bigint,
    'after_total_bytes',(SELECT sum(bytes) FROM after_tables),
    'reduced_bytes',current_setting('mem012_maint.total_bytes')::bigint-(SELECT sum(bytes) FROM after_tables),
    'tables',(SELECT json_agg(json_build_array(relname,bytes,n_live_tup,n_dead_tup)) FROM after_tables)
);
