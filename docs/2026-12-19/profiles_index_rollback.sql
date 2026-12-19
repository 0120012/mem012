-- What：在维护记录指定的数据库中重建本轮删除的三个工作态索引。
-- Why：保留已核对的原始定义，便于独立恢复某个 profile 的索引结构。
-- 仅执行对应库原先存在的条目；每条命令使用 autocommit。
SET lock_timeout = '2s';
SET statement_timeout = '2min';
CREATE INDEX CONCURRENTLY IF NOT EXISTS memory_units_title_norm_trgm_idx ON public.memory_units USING gin (title_norm gin_trgm_ops);
CREATE INDEX CONCURRENTLY IF NOT EXISTS memory_units_summary_trgm_idx ON public.memory_units USING gin (summary gin_trgm_ops);
CREATE INDEX CONCURRENTLY IF NOT EXISTS memory_units_content_trgm_idx ON public.memory_units USING gin (content gin_trgm_ops);
