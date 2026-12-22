# P2 验收记录

## 代码与 SQL

- Git 基线：`e5b691d9af322dc0a096f44aa739f56e3c456bb9`。
- `cargo test --locked --quiet`：125 通过、0 失败、2 按原标记跳过；保留原有 dead_code 警告。
- `git diff --check` 通过。
- 当前两路召回 SQL 已在 `mem_codex.public` 成功执行。
- 连接内临时表的新旧 SQL 对比：跨字段 include、字面 `%`、字面 `_`、反斜杠、exclude、限定字段、无命中，7 组均通过；预览仍能返回字面反斜杠命中。
- 向量临时样本验证：距离阈值、trashed 状态、过时 source_revision、多块最小距离聚合，以及合并锁表/ef_search 设置均通过。
- 临时表随连接关闭自动删除，无实际记忆表写入。

## 索引计划

- `mem_codex.public` 仅 109 个向量块，少于 160 的块预算；规划器在小表上选顺序扫描或 B-tree，不强制运行期计划。
- 单列诊断确认标量 ILIKE、ILIKE ANY、数组首项均可使用现有 GIN。
- 5,000 条、正文 768 字符的临时增长样本：完整字面 SQL 自然使用五个字段 GIN；完整向量 SQL 自然使用 HNSW。
- 极短正文的同规模样本仍可能选择顺序扫描，这是成本选择；不能宣称所有数据分布都必走索引。

```text
向量块 -> 距离排序/预算 160 -> 距离阈值 -> 按记忆聚合 -> 最终预算 40
             HNSW/ef=160

include -> 字面转义 -> GIN 正向预筛 -> 全 include / exclude 校验 -> 排序
```

- HNSW 为近似召回；多块占用预算或模型、版本、状态过滤较强时，不保证返回 40 条。

## 维护边界

- 用户确认先以 `claude` 试点，只执行在线方案。
- `VACUUM FULL` 留待明确维护窗口，本轮不执行表重写。
- claude 在线试点成功，执行结果见 p2_claude_maintenance.md；已完成维护的临时 SQL 与未执行的 FULL 模板已清理，通用重建定义保存在 Git 提交 `8a47344`。
- 三个工作态 trgm 索引未发现当前运行代码的搜索消费者；列表搜索使用投影 all_text。移除创建项时同步收敛初始化就绪检查。
- 主线源码与本验收记录一并提交；其他 profile 的在线维护结果见 profiles_maintenance_report.md。
