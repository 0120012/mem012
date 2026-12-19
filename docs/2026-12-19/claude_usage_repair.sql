-- What：按既有 schema 补齐 mem_claude.public 的使用统计表与索引。
-- Why：恢复初始化完整性检查要求的结构，避免缺表持续阻断索引初始化。
BEGIN;
SET LOCAL lock_timeout = '2s';
SET LOCAL statement_timeout = '30s';
CREATE TABLE public.memory_usage (
    memory_uuid UUID PRIMARY KEY REFERENCES public.memory_units(uuid) ON DELETE CASCADE,
    use_count INT NOT NULL DEFAULT 0,
    last_used_at TIMESTAMPTZ,
    CHECK (use_count >= 0)
);
CREATE INDEX memory_usage_use_count_idx ON public.memory_usage (use_count);
CREATE INDEX memory_usage_last_used_at_idx ON public.memory_usage (last_used_at);
COMMIT;
