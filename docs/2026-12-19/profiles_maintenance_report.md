# 其他 profile 在线维护记录

## 范围与结果

- 用户确认处理 config.toml 中除 claude 外的全部 profile；实际为 8 个独立数据库，无重复维护。
- 用户指定 nous、riko 从 VPS 本机连接；在 mem012-postgres 容器中执行 psql。其余六库沿用已有连接，保留现有 profile 配置和账号。
- 八库 memory_usage 均已存在，字段、默认值、主键、级联外键和非负约束符合既有 schema，本轮无需补表。
- 每库删除 3 个重复工作态 trgm 索引、并发重建 7 个保留索引，完成 memory_units / memory_search_index / memory_embeddings / memory_usage 的 VACUUM ANALYZE。
- 合计删除 24 个索引、重建 56 个索引；所有库记忆与 usage 行内容聚合校验一致，保留索引有效、就绪。
- 每条语句 autocommit；lock_timeout 2 秒、statement_timeout 2 分钟。预先保存索引重建 SQL，失败时停止该库并恢复已删索引；本轮无执行失败。
- 未执行 VACUUM FULL；维护后四张关系的 dead tuples 统计均为 0。

## 关系大小

统计口径为四张关系含索引和 TOAST 的总大小，单位 MiB；这是数据库关系空间计量，未测服务端 RSS 或请求 RTT。数量取每库维护开始时快照，维护前后保持一致。

| profile | 数据库 | 记忆数量 | 维护前 MiB | 维护后 MiB | 减少 MiB | 执行路径 |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| codex | mem_codex | 83 | 7.867 | 4.445 | 3.422 | 已有连接 |
| deep | mem_deep | 0 | 0.266 | 0.219 | 0.047 | 已有连接 |
| demo | mem_demo | 0 | 0.266 | 0.219 | 0.047 | 已有连接 |
| gemini | mem_gemini | 3 | 0.875 | 0.750 | 0.125 | 已有连接 |
| mem012 | mem_mem012 | 0 | 0.266 | 0.219 | 0.047 | 已有连接 |
| nous | mem_nous | 268 | 113.586 | 88.242 | 25.344 | VPS 本机容器 |
| omp | mem_omp | 0 | 0.266 | 0.219 | 0.047 | 已有连接 |
| riko | mem_riko | 0 | 0.266 | 0.219 | 0.047 | VPS 本机容器 |
| 合计 | 8 个独立库 | 354 | 123.656 | 94.531 | 29.125 | |

- 维护前 129662976 bytes，维护后 99123200 bytes，减少 30539776 bytes。
- 八库 usage 均为 0 条统计记录，前后保持一致；未回填虚构的使用次数。
- 没有删除记忆、字段或向量数据；维护语句仅涉及索引及 VACUUM，记忆与 usage 内容校验值不保存、不输出。

## 可复核材料

- profiles_online_maintenance.sql：单库在线维护语句。
- profiles_index_rollback.sql：原三个工作态索引的重建定义。
- profiles_psql_preflight.sql / profiles_psql_verify.sql：VPS psql 同会话前后校验；先在 riko 上仅执行校验语句验证通过，再执行完整维护。
- 直连六库额外核对保留索引的定义、有效/就绪状态和维护权限，前后符合预期。
- 本轮未修改 Rust 源码；独立提交本轮维护材料，既有 P2 主线代码保持未提交状态。

