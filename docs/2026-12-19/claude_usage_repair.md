# Claude 使用统计表修复

- 前置核查确认 `mem_claude.public.memory_usage` 不存在；执行角色为 `claude`。
- 依据 `src/psql/init_db.rs` 中既有定义，执行 `claude_usage_repair.sql`，在同一事务内创建表与两个统计索引。
- 字段：`memory_uuid`（UUID 主键）、`use_count`（非空整数，默认 0）、`last_used_at`（可空 timestamptz）。
- 约束：关联 `memory_units.uuid`，删除记忆时级联删除统计；`use_count >= 0`。
- 索引：`memory_usage_pkey`、`memory_usage_use_count_idx`、`memory_usage_last_used_at_idx`，均有效且就绪。
- 只读验收通过：字段、默认值、必要约束及三个索引符合定义；允许目录额外记录正常的 NOT NULL 约束。
- 原有记忆数量仍为 7；新表有 0 条统计记录，没有依据回填历史使用次数。
- 未修改 Rust 源码；此修复 SQL 与记录作为独立缺表修复交付，不提交 P2 主线代码。
