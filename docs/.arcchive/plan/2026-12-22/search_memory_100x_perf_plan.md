# `search_memory` 全链路 100x 性能优化计划

## 基线与目标

- **Git 基线**：`4c69ece4e807c60e88307143a889e997ccee61d3`
  - 工作区已含未提交前置改动：`src/provider/http.rs`（`reqwest::Client` 进程内缓存）、`src/provider/rerank.rs`（`OnceLock` 分词器进程内缓存）。
- **核心目标**：系统性重构与优化 `main.rs` → `search_memory` 整条检索链路，冲刺 **100 倍性能提升**（按 Amdahl 定律分两层达成）：
  - **层 1（单进程 CLI 内代码 + DB + 协议优化）**：本地 CPU 耗时降低 **50x–100x**（消除 16 MB 分词器冷启动与重复分词），跨洋 DB RTT 从 **~11 次压至 2 次**，消除 `memory_embeddings` 全表扫描，解除 Embedding HTTP 前置阻塞。
  - **层 2（架构级常驻复用 + 片段重排 + 缓存）**：通过复用常驻服务消除冷建连/冷 TLS/冷加载，压缩远程 Rerank token 负载，把端到端 wall-clock 推向 **10x–100x** 量级（热点查询进入毫秒级）。

## 现状瓶颈全景与优化目标时序

```text
【现状：短命 CLI + 假并行 + 11 次串行 DB RTT + 16MB 冷解析】
进程/配置: [多线程runtime + 4次TOML解析]
PG建连:      [跨洋TCP+TLS+Auth]
DB(1条):                       [== 路线K大SQL ==][== read_cfg(4RTT+全表扫) ==]            [== HNSW(5RTT) ==][= 回查5列 =]
HTTP(Emb):                                                                    [= 冷TLS+Embed =]
CPU/Rerank:                                                                                                           [16MB SHA256+JSON解析+3次分词][= 80篇全文Rerank =]

【目标：常驻复用 + 真并行 + 2 次 DB RTT + 零冷解析 + 精准片段】
常驻入口:  [Unix/HTTP 复用常驻 PgPool + HTTP Keep-Alive + 内存 Tokenizer] (~0ms 冷启动)
DB(热连):  [== 路线K精简SQL(1RTT) ==]    [== HNSW+单次校验(1RTT) ==]
HTTP(Emb): [====== Embed HTTP ======]  <-- 0ms 立即并发，与路线K 100% 重叠
Rerank:                                  [免分词快路径/单次分词 + 仅命中片段 + 流水线并发]
```

## 约束与待确认门禁

- **切片纪律**：执行期单轮只做单一职责逻辑切片（逻辑 diff < `35` 行），单切片静态审阅、全部切片完成后统一测试回归；启动执行前将本计划移入 `docs/cook/2026-12-22/search_memory_100x_perf_plan.md`。
- **质量红线**：所有检索语义（大小写不敏感、`include` 全部命中、`exclude` 任一排除、`filters` 字段约束、可见态 `active`/`pending`、物理代与模型/维度一致性）不得静默破坏；以 `docs/search_memory_quality_cases.json` 与现有 Rust 单测作为回归底线。
- **数据安全**：不输出密钥、凭据或真实记忆正文；涉及 DB schema/约束变更须先只读核查并在测试库或单 profile 试点验证。
- **阶段门禁（执行对应 Phase 前须与用户确认）**：
  - [x] **门禁 A（口径与基线）**：已完成真实分段计时剖析并产出 `docs/report/2026-12-22/search_memory_perf_baseline.md`。
  - [x] **门禁 B（Schema 演进）**：已确认不修改 9 库 schema，以单往返 `pg_attribute` 校验 + 主键 `JOIN memory_units` 实现零迁移提速。
  - [x] **门禁 C（Rerank 片段与超时策略）**：已确认 3000 B 短文直通 / 长文分级裁剪、并发度 4、及交互式短超时（10s/15s）隔离。
  - [x] **门禁 D（架构级常驻复用）**：已确认暂不改动 `mem012 server`，采用纯本地按需懒启 Unix Socket Daemon + 零脏读 Query Embedding 缓存 + 1 RTT 合并查询（服务端接口留待后续升级方向）。

---

## 分阶段步骤

### Phase 0：真实基线剖析（先量化，再动刀）
- [x] 在临时诊断分支或可开关的计时输出中，测量单次 `search_memory` 9 个阶段的真实毫秒耗时（进程启动/配置解析、PG 建连、路线 K、`read_current_embedding_config`、Embedding HTTP、HNSW 事务、`build_rerank_documents`、Tokenizer 加载与分词、Rerank HTTP）。
- [x] 将基线数据、样本特征与各段耗时占比固化到 [search_memory_perf_baseline.md](../../../report/2026-12-22/search_memory_perf_baseline.md)，确定每阶段收益上限。

### Phase 1：消除 P0 阻断与零语义风险提速（纯代码/协议，不改架构）
- [x] **1.0 消除 `sqlx` 跨洋协议放大（Phase 0 新发现 P0）**（`src/main.rs`, `src/tools/search_memory.rs`）
  - 短命 CLI `PgPoolOptions` 关闭 `test_before_acquire(false)`（消除每次 `acquire()`/`begin()` 白耗 1 RTT = 247ms 的 `PING`）。
  - 向量检索通过单次 `sqlx::raw_sql` 批处理执行，彻底消除 `Parse+Describe` 与多步事务 RTT（注：路线 K 含用户输入，继续保留参数化绑定防注入）。
- [x] **1.1 入口瘦身与参数前移**（`src/main.rs`, `src/config.rs`, `src/tools/mod.rs`, `src/tools/search_memory.rs`）
  - CLI 路径改为 `tokio::runtime::Builder::new_current_thread()`，仅 `server` 使用 `multi_thread`。
  - `config::parse_config_text` 消除双次 `toml::from_str` 解析，并移除搜索链路中重复读盘 `load_config("config.toml")`。
  - 将 `search_memory` 外壳与参数校验前移到 `prepare_profile_command`（建连前失败）；`SearchRequest::deserialize(args)` 直接借用 `Value` 消除 `args.clone()`。
- [x] **1.2 解除假并行 + 消灭 `memory_embeddings` 全表扫描**（`src/tools/search_memory.rs`）
  - 移除 `search_embedding_fallback` 发 HTTP 前的 `read_current_embedding_config` 独立事务（-4 步事务/~8 RTT，消除全表 `vector_dims()` 扫描与二次读盘）。
  - 路线 V 0 ms 立即发出 `request_embedding_interactive` HTTP，与路线 K 在单连接上真正 100% 重叠执行。
  - 向量返回后，在单次 `BEGIN READ ONLY; SET LOCAL hnsw.ef_search = ...; DO $$ pg_attribute维度校验 $$; HNSW SELECT ...; COMMIT;` 批处理中完成 1 RTT 查询。
  - 向量序列化改为预分配 `String` + `write!` 并校验有限值，消除 1024+ 次小字符串堆分配。
- [x] **1.3 消灭 16 MB Tokenizer 冷解析与 3 次重复分词**（`src/provider/rerank.rs`）
  - 移除编译期 `include_bytes!` 在运行期重复执行的 16 MB SHA256 计算（保留在单元测试 `frozen_rerank_tokenizer_sha256_matches` 校验）。
  - 增加基于 UTF-8 字节 2x 安全余量保守上界的免 Tokenizer 快路径（`can_bypass_rerank_tokenizer`）：单批 ≤40 篇、单 pair ≤4096B、整批 ≤16384B 时直接跳过 16 MB 分词器冷加载。
  - 需要分词时：`query` 预算移出循环只算 1 次；短文档 1 次 pair 编码直接放行并回传精确 token 数（3 次分词降为 1 次）；超长文边界回退由 `end -= 1` 改为二分查找。
- [x] **1.4 消除 `build_rerank_documents` 独立 RTT 与冗余列传输**（`src/tools/search_memory.rs`）
  - 路线 K 与路线 V 在 `memory_search_index` 查询中按 `plan.fields` 条件仅传选中列（未启用列返回 `''` 零传输），召回阶段即组装 `rerank_document`，彻底消除独立回查 RTT。
- [x] **1.5 交互式搜索重试与超时隔离**（`src/provider/http.rs`, `src/provider/embedding.rs`, `src/provider/rerank.rs`）
  - `http_client_with_timeout` 按 `(proxy, timeout)` 缓存隔离超时档位；交互式 `request_embedding_interactive` 使用 10s 超时 + 至多 1 次 200ms 退避，`rerank` 使用 15s 超时；后台回填/迁移保留 180s 与 `[5,20,60]s`。

### Phase 2：字面检索 SQL 与索引深度优化（`src/tools/search_memory.rs`）
- [x] **2.1 预过滤索引与单往返收敛**
  - 含 `content` 的多字段搜索改用逐项标量 `m.all_text ILIKE ...` AND 预过滤（实测 `pg_trgm` GIN 不支持 `ILIKE ALL(ARRAY)`，改为标量 AND 后自然命中单张 `all_text` GIN 交集），外层保留逐字段精准校验防跨字段拼接误命中；窄字段仅扫启用列 GIN，不触碰 `all_text` 与 `content_text`。
  - 经门禁 B 确认暂不改动 9 个 profile 库 schema，保留主键 `JOIN memory_units`（实测 25 行仅 0.1 ms）。
  - 路线 K 通过词法层 `sql_escape_string`（`E'...'` 拒绝 NUL、转义 `\`/`'`/`\n`/`\r`）改走 `sqlx::raw_sql`（Simple Query），稳定省去 1 次 `Parse+Describe` 跨洋 RTT（~247 ms）。
- [x] **2.2 消除全量 `similarity(content_text, $1)`、拷贝与重复扫描**
  - 在 Rust 侧实现 `build_query_term_patterns`（空白拆分、小写去重、字面转义），移除 PG `regexp_split_to_table`、死条件 `$9`/`$11` 及动态 `$bool` 分支。
  - 去掉 `scoped` 中 `SELECT *` 与 `concat_ws` 全文大拷贝，OR 链将 `content_text` 置末短路；`content_text` 相似度计算封顶至前 4000 字符；通过 `WITH ranked AS MATERIALIZED (... LIMIT 40)` 将 `content_preview`、`matched_fields` 延迟至最多 40 条候选后计算。
  - `merge_recalls` 改用 `HashMap<String, usize>` 实现 $O(N)$ 去重合并。
- [x] **2.3 1~2 字中文短词索引评估**
  - 已在目标库只读核查：`pg_available_extensions` 仅含 `pg_trgm 1.6` 与 `vector 0.8.7`，未安装 `pg_bigm`；`claude` 库当前仅 7 条记录（最大正文 996 字符）。
  - 5,000 条 × ~2,500 字符临时样本实测：2 字中文词因无可用 trigram 走 Seq Scan（新 SQL `364.7 ms` vs 旧 SQL `413.8 ms`）；当前规模下无需改造 PG 镜像，若未来单库超数千条长文且高频查 1~2 字中文，可在 Phase 4 常驻服务层引入内存索引或为 PG 镜像集成 `pg_bigm`。

### Phase 3：Rerank 载荷裁剪与流水线并发（`src/tools/search_memory.rs`, `src/provider/rerank.rs`，依赖门禁 C）
- [x] **3.1 接通 `vector_range` 与关键词证据窗口**
  - 向量路 `search_embedding_fallback` 在单次 1 RTT 聚合查询中通过 `array_agg(... ORDER BY distance ASC, chunk_index ASC)[1:3]` 带回命中块的 `content_start_byte`、`content_end_byte` 与 `title_path`，填充 `SearchCandidate.vector_range`；`merge_recalls` 合并去重 `vector_range`。
  - 重排文档组装推迟至 `merge_recalls` 之后（仅在触发 `rerank_candidates` 时执行），确保 K+V 双命中候选共享 `vector_range`；短文（≤ 3000 B）原文直通，超长正文（> 3000 B）通过 Unicode 安全的 `LowerTextIndex` 与三级窗口裁剪（`vector_range`+`title_path` → `include`/`query` 关键词窗 → 1200 B 头部兜底）控制在 ~3000 B 内，稳定落入免分词快路径。
- [x] **3.2 分批重排流水线化与免分词多批快打包**
  - 将 `can_bypass_rerank_tokenizer` 升级为 `fast_pack_rerank_batches`（`Cow::Borrowed` 零拷贝）：只要每篇 pair ≤ 4096 B，即便超过 40 篇或总量超过 16 KB 也直接免分词贪心分批，彻底跳过 16 MB Tokenizer 冷解析。
  - 用 `futures_util::stream::buffer_unordered(4)` 替换 `pending` + `paired_scores` + `tokio::try_join!` 双批硬同步屏障，消除批次间等待空洞。

### Phase 4：纯本地常驻 Daemon 与 Query Embedding 缓存（依赖门禁 D；服务端模式留作未来升级方向）
- [x] **4.1 本机懒启 Unix Domain Socket Daemon**（`src/daemon.rs`, `src/main.rs`, `src/parse.rs`, `src/tools/search_memory.rs`, `src/tools/mod.rs`, `Cargo.toml`）
  - 抽离 `search_memory::execute` 供直连 CLI 与本地 Daemon 共用，并为只读 SQL 增加空闲断连自动重试 1 次。
  - 新增内部 `daemon` 子命令，通过用户私有 Unix Socket（目录 `0700`、socket `0600`，按 `config.toml` 规范路径哈希隔离）常驻复用每 profile 热 `PgPool(max=2, idle=120s, test_before_acquire=false)`、Keep-Alive `reqwest::Client` 与常驻 16 MB `Tokenizer`。
  - 引入 `(version, exe_len, exe_mtime, config_mtime)` 运行期指纹：重编译或修改配置自动淘汰旧 daemon 并重启；空闲 30 分钟或收到 SIGINT/SIGTERM 优雅关闭连接池并清理 socket；任何 UDS 不可用或设置 `MEM012_NO_DAEMON=1` 时静默降级直连 CLI。
- [x] **4.2 Query Embedding 进程内缓存 + 1 RTT 合并召回**（`src/provider/embedding.rs`, `src/tools/search_memory.rs`）
  - 在 `provider::embedding` 引入有界 LRU+TTL（256 条 / 30 min）的 Query Embedding 缓存（确定性纯函数，零脏读风险）。
  - 命中 Query Embedding 缓存时，通过 `search_combined_cached_recall` 将字面与向量两路合并为**单次 1 RTT Simple Query (`UNION ALL`)**，彻底消除跨洋双 RTT 与 PgBouncer 单连接排队；异常时自动回退至两路独立召回以保留故障隔离语义。
  - 按门禁 D 决策暂不做短 TTL 搜索结果缓存，保持 100% 强一致实时查询。

---

## 验收标准

- **功能与质量回归**：全部 Rust 单元测试与集成测试通过；`docs/search_memory_quality_cases.json` 离线质量用例不退化（Phase 3 片段裁剪单独输出对比报告）。
- **SQL 与执行计划验证**：在真实/模拟目标库使用 `EXPLAIN (ANALYZE, BUFFERS)` 验证 `memory_embeddings` 零全表扫描、HNSW 与 GIN 索引有效命中、总 DB RTT ≤ 2 次。
- **性能定量验收**：每个 Phase 完成后按 Phase 0 同一组基准查询复测并记录到 `docs/report/2026-12-22/search_memory_perf_validation.md`，对比各阶段毫秒耗时与加速倍数。
- **提交与归档**：全部验收通过后，仅在用户明确要求时提交主线变更，并将本计划归档至 `docs/.arcchive/plan/2026-12-22/search_memory_100x_perf_plan.md`。
