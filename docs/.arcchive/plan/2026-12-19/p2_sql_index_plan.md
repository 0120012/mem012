# P2：SQL 与索引治理

## 基线与目标

- Git 基线：`e5b691d9af322dc0a096f44aa739f56e3c456bb9`（P1 已提交）。
- 向量召回先按余弦距离排序并限制块候选数，再过滤距离并聚合记忆，使 HNSW 可参与规划。
- 字面召回改为保留字面子串语义的 ILIKE，并在投影表扫描层提供可索引的正向条件。
- 停止创建搜索未使用的 memory_units 三个重复 trgm 索引，明确旧库维护范围和空间回收条件。

## 约束

- 单一职责切片，逻辑 diff 小于 35 行；本轮片间汇报、连续推进。
- 保留大小写不敏感的匹配、include 全部命中、exclude 任一排除及字段过滤语义；转义 `%`、`_` 和反斜杠。
- 保留向量模型、维度、source_revision、物理代与可见状态检查；块预算初值为 CANDIDATE_BUDGET * 4。
- HNSW 为近似召回，预算会影响多块记忆与强过滤条件下的召回率；验收须明确这一限制。
- 数据库维护先只读核查；删除须核对索引定义与实际消费者，VACUUM FULL 需明确目标和锁表窗口。
- 不输出凭据或记忆正文。计划主线仅在用户明确要求时提交。

## 验收标准

- 统一 Rust 测试通过，SQL 真实执行成功；特殊字符与分散字段匹配符合原语义。
- 在目标库用 EXPLAIN 验证 HNSW / GIN 可用；小表自然选择顺序扫描不视为失败，强制索引只用于能力诊断。
- 索引治理不破坏其他 API、工具或约束消费者。
- 实际维护单独记录目标、命令与前后大小；未执行则明确原因，不能宣称已回收空间。

## 步骤

- [x] 记录 P1 提交与 Git 基线。
- [x] 向量 SQL 调整排序、块预算与外层距离过滤，并同步 ef_search。
- [x] include 条件及正向预过滤改为 ILIKE，保留字面转义。
- [x] exclude / any 条件改为 ILIKE。
- [x] 查询词计分与预览条件改为 ILIKE。
- [x] 核对其他消费者，停止创建重复 memory_units trgm 索引并同步就绪检查。
- [x] 统一测试并执行真实 SQL / EXPLAIN 验收，结果见 [p2_sql_index_validation.md](../../../report/2026-12-19/p2_sql_index_validation.md)。
- [x] 完成 claude 试点与其余八个 profile 的在线维护，结果见 [p2_claude_maintenance.md](../../../report/2026-12-19/p2_claude_maintenance.md) 和 [profiles_maintenance_report.md](../../../report/2026-12-19/profiles_maintenance_report.md)；VACUUM FULL 留待维护窗口。
