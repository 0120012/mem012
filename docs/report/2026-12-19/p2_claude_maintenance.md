# Claude 在线维护试点

- 用户确认：先处理 claude，执行在线方案，VACUUM FULL 留待维护窗口。
- 实际目标：`mem_claude.public`，执行角色 `claude`；记忆数量 7。
- 删除前已核对三个 GIN 的表、列、operator class、所有者、有效/就绪状态，定义与预期一致。
- 原始索引的重建定义与通用材料一致，保存在 Git 提交 `8a47344`；临时 SQL 已清理，维护记录保留。

| 对象 | 维护前总大小（bytes） | 维护后总大小（bytes） |
| --- | ---: | ---: |
| memory_units | 704512 | 196608 |
| memory_search_index | 1327104 | 671744 |
| memory_embeddings | 360448 | 303104 |
| 三表合计（含索引/TOAST） | 2392064 | 1171456 |

- 待删索引：title_norm 40960、summary 57344、content 425984 bytes，合计 524288 bytes。
- 执行顺序：删除三个冗余索引 → 并发 REINDEX → 三表 VACUUM ANALYZE。
- 每条语句 autocommit，lock_timeout 2 秒、statement_timeout 2 分钟；发生错误停止后续语句，并按回滚脚本恢复已删索引。
- 执行前后比较记忆数量与行内容聚合指纹，仅报告是否一致，不保存或输出正文与指纹。
- 执行状态：完成。删除 3 个索引、并发重建 7 个保留索引，三表 VACUUM ANALYZE 均成功；未执行 VACUUM FULL。
- 三表关系总大小减少 1220608 bytes，约 1.16 MiB；这是关系空间计量，不是服务端 RSS 降幅。
- 记忆数量仍为 7，前后行内容聚合指纹一致；保留索引的定义、有效/就绪状态与所有权均保持一致。
- 维护后三表统计的 dead tuples 均为 0。本记录对应 Claude 试点阶段；后续 usage 补齐和其他 profile 的维护分别见 claude_usage_repair.md 与 profiles_maintenance_report.md。
