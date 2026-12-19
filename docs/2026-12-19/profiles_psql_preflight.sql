-- What：在同一 psql 会话中核查索引，并保存私有的维护前快照。
-- Why：防止错误索引被删除；指纹只在会话中使用，不输出正文或指纹。
SET lock_timeout = '2s';
SET statement_timeout = '2min';
SELECT set_config('mem012_maint.memory_hash',md5(COALESCE(string_agg(row_to_json(u)::text,'' ORDER BY uuid),'')),false) AS memory_hash,set_config('mem012_maint.memory_count',count(*)::text,false) AS memory_count FROM public.memory_units u \gset audit_
SELECT set_config('mem012_maint.usage_hash',md5(COALESCE(string_agg(row_to_json(u)::text,'' ORDER BY memory_uuid),'')),false) AS usage_hash,set_config('mem012_maint.usage_count',count(*)::text,false) AS usage_count FROM public.memory_usage u \gset audit_
SELECT set_config('mem012_maint.total_bytes',COALESCE(sum(pg_total_relation_size(relid)),0)::text,false) AS total_bytes FROM pg_stat_user_tables WHERE schemaname='public' AND relname IN ('memory_units','memory_search_index','memory_embeddings','memory_usage') \gset audit_
SELECT set_config('mem012_maint.drop_count',count(*)::text,false) AS drop_count FROM pg_indexes WHERE schemaname='public' AND indexname IN ('memory_units_title_norm_trgm_idx','memory_units_summary_trgm_idx','memory_units_content_trgm_idx') \gset audit_
DO $$
DECLARE idx RECORD;
BEGIN
    FOR idx IN SELECT * FROM (VALUES
        ('memory_units_title_norm_trgm_idx','title_norm'),
        ('memory_units_summary_trgm_idx','summary'),
        ('memory_units_content_trgm_idx','content')
    ) AS expected(name,column_name) LOOP
        IF to_regclass('public.'||idx.name) IS NOT NULL AND pg_get_indexdef(to_regclass('public.'||idx.name)) <> format('CREATE INDEX %I ON public.memory_units USING gin (%I gin_trgm_ops)',idx.name,idx.column_name) THEN
            RAISE EXCEPTION '待删除索引定义不符：%',idx.name;
        END IF;
    END LOOP;
    IF (SELECT count(*) FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relname IN ('memory_embeddings_embedding_hnsw_idx','memory_search_index_title_text_trgm_idx','memory_search_index_summary_text_trgm_idx','memory_search_index_keywords_text_trgm_idx','memory_search_index_content_text_trgm_idx','memory_search_index_recall_when_text_trgm_idx','memory_search_index_all_text_trgm_idx') AND i.indisvalid AND i.indisready AND pg_has_role(c.relowner,'USAGE')) <> 7 THEN
        RAISE EXCEPTION '保留索引不完整、无效或缺乏维护权限';
    END IF;
END $$;
