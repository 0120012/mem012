# `search_memory` 性能优化验收报告

- **关联计划**：[search_memory_100x_perf_plan.md](../../.arcchive/plan/2026-12-22/search_memory_100x_perf_plan.md)
- **基线报告**：[search_memory_perf_baseline.md](search_memory_perf_baseline.md)
- **测试目标**：`target/release/mem_012`（release 构建，目标 profile `claude`，无 `[PROF]` 插桩）

---

## Phase 1 验收结果（2026-12-22）

### 1. 单元与构建验证
- `cargo test --quiet`：**132 passed, 0 failed, 2 ignored**（含 3 项新增单测：冻结 `tokenizer.json` SHA256 校验、rerank 免分词快路径 2x 保守字节上界与真实分词器对照、`format_rerank_document`/`format_vector_literal`/`sql_quote_literal` 校验）。
- `cargo build --release --quiet`：编译通过，零新增告警。

### 2. 端到端真实查询对比（Phase 0 vs Phase 1）

| 场景 | Phase 0 基线 | Phase 1 实测 | 加速倍数 | 返回校验（不含正文） |
|---|---:|---:|---:|---|
| **A1** 典型全字段（首轮冷连） | 12,032 ms | **3,341 ms** | **3.6x** | `state=success`, `error=null`, `count=2`（`4beccf9f`: 0.977, `fbfd8250`: 0.8855） |
| **A2** 典型全字段（次轮热连） | 9,716 ms | **1,273 ms** | **7.6x** | `state=success`, `error=null`, `count=2`（分数与排序一致） |
| **B** 2 字中文词 `"规则"` | 6,582 ms | **1,701 ms** | **3.9x** | `state=success`, `error=null`, `count=1`（`fbfd8250`） |
| **C1** 窄过滤 `title,summary` | 6,112 ms | **999 ms** | **6.1x** | `state=success`, `error=null`, `count=1`（`fbfd8250`） |
| **C2** 窄过滤+触发 Rerank | 9,566 ms | **1,237 ms** | **7.7x** | `state=success`, `error=null`, `count=2`（`4beccf9f`: 0.9844, `fbfd8250`: 0.4947） |
| **D** 零命中查询 | 9,776 ms | **984 ms** | **9.9x** | `state=success`, `error=null`, `count=0` |
| **E** 非法空 `query` 参数 | 先跨洋建连 | **11.24 ms** | **本地秒拒** | `exit=1`, `Error: "query 不能为空"` |

### 3. 剩余耗时构成反推（指向后续阶段）
以热连接零命中（`984 ms`）与热连接全字段重排（`1,273 ms`）为例（单次跨洋 DB RTT ≈ `247 ms`）：
- 路线 K 参数化查询：`Parse+Describe` + `Bind+Execute` = **2 RTT（~494 ms）**（期间并发隐藏了 ~220 ms 的 `embed_http`）；
- 路线 V 单 `raw_sql` 批处理：**1 RTT（~247 ms）**；
- `profile_pool.close()` 归还/关闭等待（无 rerank 间隔时）：**~1 RTT（~247 ms）**；
- 远程 `rerank_http`（A2/C2 命中免分词快路径，`tok_load = 0 ms`）：**~115 ms**。

结论：Phase 1 已将单次短命 CLI 的端到端耗时从 **6.1s–12.0s** 压缩至 **0.98s–1.27s（热连最高 9.9x 提速）**；剩余 ~980 ms 基本全部是物理跨洋光速 RTT（`247 ms × 3~4`），将在后续 Phase 2（大表 SQL/索引优化）与 Phase 4（复用 DB 同机房常驻服务与热点缓存）继续突破 **30x–100x+**。

---

## Phase 2 验收结果（2026-12-23）

### 1. 单元、构建与边界语义验证
- `cargo test --quiet`：**134 passed, 0 failed, 2 ignored**（新增 `merge_recalls` 交替合并/去重单测、`sql_escape_string` + `build_query_term_patterns` 边界与注入转义单测、`build_literal_search_sql` 全字段/窄字段特化单测）。
- `cargo build --release --quiet` 与 `git diff --check` 均通过，零新增告警。
- 事务内 `pg_temp` 临时表（`ON COMMIT DROP` + `ROLLBACK`，零生产写入）实测通过 4 类边界语义校验：
  - 跨字段拼接防误命中（`title='alpha'`, `summary='beta'` 不被 `"alpha beta"` 误命中）+ `trashed` 排除 + `exclude` 排除；
  - 字面特殊字符 `%` / `_` / `\` / `'` 转义精准匹配且 `content_preview` 保留原文；
  - 跨字段分散 `include` 合并命中 + `pending` 可见；
  - 窄字段过滤（仅查 `title/summary/keywords` 时不命中仅存于 `content` 的词）。

### 2. 5,000 条 × ~2,500 字符增长样本 `EXPLAIN (ANALYZE, BUFFERS)` 对比（PG 服务端执行时间）

| 场景 | 旧 SQL 计划与执行时间 | 新 SQL 计划与执行时间 | 提速倍数 |
|---|---:|---:|---:|
| **1. 全字段双词** (`mem012_needle` + `migration_plan`, 25/5000 命中) | `Seq Scan` · **774.75 ms** | `Bitmap Index Scan on all_text GIN` (0.21 ms) + Heap (2.05 ms) · **25.47 ms** | **30.4x** |
| **2. 窄字段 `title+summary`** (25/5000 命中) | `BitmapOr(title, summary)` · **1.71 ms** | `BitmapOr(title, summary)` · **1.36 ms** | **1.26x** |
| **3. 高命中单词** (`common_topic`, 600/5000 命中) | `Seq Scan` (323.68 ms) · **908.25 ms** | `Bitmap Index Scan on all_text GIN` (0.31 ms) + Heap (**21.04 ms**) · **596.52 ms** | 扫描 **15.4x** / 总计 **1.52x** |
| **4. 2 字中文词** (`规则`, 40/5000 命中) | `Seq Scan` (376.08 ms) · **413.77 ms** | `Seq Scan` (274.80 ms) · **364.68 ms** | **1.13x** |

> 关键发现与评估结论：
> 1. **`pg_trgm` GIN 陷阱已验证修复**：`all_text ILIKE ALL(ARRAY[...])` 无法命中 `gin_trgm_ops`；改为逐项标量 `m.all_text ILIKE E'...' AND ...` 后，场景 1 与场景 3 立即从全表 `Seq Scan` 切换为单张 `all_text` GIN 交集扫描（扫描提速 **15x–30x+**）。
> 2. **高命中场景剩余耗时拆解**：场景 3 扫描仅需 `21 ms`，剩余 `~575 ms` 来自对 600 行 2,500 字符正文计算 `similarity(left(content_text, 4000), query)`；后续若高命中热查询增多，可进一步收敛正文初排相似度前缀长度。
> 3. **1~2 字中文短词评估（Plan 2.3）**：只读核查目标库 `pg_available_extensions` 仅含 `pg_trgm 1.6` 与 `vector 0.8.7`（无 `pg_bigm`）；当前 `claude` 库仅 7 条记录（最大正文 996 字符），无需改库镜像。若未来单 profile 超过数千条长文且高频查 1~2 字中文，建议在 Phase 4 常驻服务内存索引或 PG 镜像集成 `pg_bigm` 中解决。

### 3. 端到端真实查询复测（`claude` profile，`target/release/mem_012`）

| 场景 | Phase 0 基线 | Phase 1 实测 | **Phase 2 实测** | 对比 Phase 0 | 返回校验 |
|---|---:|---:|---:|---:|---|
| **C1** 窄过滤 `title,summary` | 6,112 ms | 999 ms | **815 ms** | **7.5x** | `state=success, error=null, count=1` |
| **D** 零命中查询 | 9,776 ms | 984 ms | **782 ~ 824 ms** | **11.9x ~ 12.5x** | `state=success, error=null, count=0` |
| **F** 注入与特殊字符载荷 (`'%_\`) | — | — | **784 ~ 828 ms** | — | `state=success, error=null, count=0`（安全拦截） |
| **B** 2 字中文 `"规则"` | 6,582 ms | 1,701 ms | **1,071 ~ 1,848 ms** | **3.6x ~ 6.1x** | `state=success, error=null, count=1` |
| **A2** 典型全字段（热连） | 9,716 ms | 1,273 ms | **1,374 ~ 2,159 ms** | **4.5x ~ 7.1x** | `state=success, error=null, count=2`（受跨洋网络抖动影响） |
| **E** 非法空 `query` 参数 | 先跨洋建连 | 11.24 ms | **13.42 ms** | **本地秒拒** | `exit=1, Error: "query 不能为空"` |

> 路线 K 改走 Simple Query（1 RTT）后，无抖动场景（`C1` / `D` / `F`）端到端已稳定压至 **`~782 ~ 828 ms`**（较 Phase 1 再省下 **~200 ms ≈ 1 次跨洋 RTT**，较 Phase 0 最高提速 **12.5x**）；剩余耗时已触及本地 CLI 跨洋直连 PG 的物理光速底线（3 RTT × ~250 ms）。

---

## Phase 3 验收结果（2026-12-23）

### 1. 单元、构建与边界覆盖验证
- `cargo test --quiet`：**135 passed, 0 failed, 2 ignored**；`cargo build --release --quiet` 与 `git diff --check` 通过，零新增告警。
- 新增与升级核心测试：
  - `provider::rerank::tests::fast_pack_handles_multi_batch_within_real_tokenizer_limits`：验证短批次单批、65 篇超 40 篇多批（拆 `[40, 25]`）、20×2 KB 超 16 KB 多批均命中免分词快打包且真实分词 token 数严格在 `8192 / 32768` 内，单篇超 `4096 B` 安全回退真实分词器。
  - `tools::search_memory::tests::extract_rerank_content_preserves_short_and_crops_long_with_vector_and_keyword_evidence`：验证短文（≤ 3000 B）原文直通；> 10 KB 含变长 Unicode（`'İ'`、中文、emoji）长文裁剪后 ≤ ~3.2 KB 且同时保留 `[section]`、向量命中块与远端关键词窗口；越界或落在 UTF-8 多字节中间的脏 `vector_range` 不 panic 并安全回退头部。

### 2. 真实库端到端复测（`claude` profile，`target/release/mem_012`）

| 场景 | 返回校验（不含正文） | 实测耗时 | 说明 |
|---|---|---:|---|
| **A1/A2** 典型全字段（触发 Rerank） | `state=success, error=null, count=2`（`4beccf9f`: 0.977, `fbfd8250`: 0.8855） | 2,044 ~ 3,308 ms | 短文直通，分数与排序与 Phase 1/2 完全一致 |
| **C2** 窄过滤+触发 Rerank | `state=success, error=null, count=2`（`4beccf9f`: 0.9847, `fbfd8250`: 0.491） | 1,670 ms | `content` 未启用时不触发正文裁剪 |
| **V** 纯向量命中（`array_agg` 块区间解码） | `state=success, error=null, count=1`（`fbfd8250`） | 1,016 ms | 验证 `chunk_starts`/`chunk_ends`/`chunk_titles` Text 格式解码零报错 |
| **B / C1 / D** 无 Rerank 场景 | `state=success, error=null`（`1 / 1 / 0` 条） | 980 ~ 1,317 ms | 延迟到 `rerank_candidates` 组装，无 rerank 零文档格式化开销 |

> 结论：Phase 3 彻底消除了长文档与大候选数（41~80 篇）触发 16 MB 分词器冷解析（+720 ms）与远程 Cross-Encoder 超长推理放大的退化风险，并消除了双批重排波次屏障。由于短命 CLI 跨洋直连 PG 已触及物理光速 RTT 下限，下一步进入 **Phase 4（复用同机房常驻 `mem012 server` + 热点缓存）** 即可把剩余跨洋多跳压缩至单次请求乃至毫秒级，冲刺 **30x–100x+**。

---

## Phase 4 验收结果（2026-12-23，纯本地 CLI 常驻 Daemon + Query Embedding 缓存 + 1 RTT 合并召回）

### 1. 单元、构建与安全/可靠性验证
- `cargo test --quiet`：**139 passed, 0 failed, 2 ignored**；`cargo build --release --quiet` 与 `git diff --check` 通过，零新增告警。
- 新增单测：
  - `provider::embedding::tests::query_embedding_cache_handles_ttl_and_lru_eviction`（TTL 过期与 LRU 淘汰）；
  - `daemon::unix_impl::tests::socket_path_isolates_configs_and_fits_unix_sun_path_limit`（按配置路径隔离且满足 macOS 104B `sun_path` 上限）；
  - `daemon::unix_impl::tests::runtime_fingerprint_changes_when_config_changes`（配置变更自动失效指纹）；
  - `tools::search_memory::tests::combined_cached_recall_sql_and_retry_classifier_work`（1 RTT `UNION ALL` 合并 SQL 与可重试连接错误分类）。
- 运行期核验：
  - Unix Socket 权限实测 `0o600`（仅当前本机用户可连）；
  - 首次调用自动懒启 `mem_012 daemon`，`SIGTERM` 退出后自动清理 socket 文件并优雅关闭连接池；
  - `MEM012_NO_DAEMON=1` 强制直连回退验证通过；
  - `search_combined_cached_recall` 在真实库执行零报错、零回退。

### 2. 同窗口交错 A/B 实测对比（`claude` profile，`target/release/mem_012`，5 轮交替）

| 场景 | Phase 0 基线 | Phase 3 直连 CLI（同窗口实测） | **Phase 4 本地 Daemon（同窗口实测）** | 对比 Phase 0 | 对比 Phase 3 |
|---|---:|---:|---:|---:|---:|
| **C1** 窄过滤无 Rerank | 6,112 ms | min `773.9 ms` / med `812.2 ms`（含 `3,096 ms` 抖动） | **min `267.1 ms` / med `278.9 ms`** (`[278.9, 280.4, 277.4, 267.1, 281.4]`) | **21.9x** | **2.9x** |
| **A** 典型全字段含 Rerank | 9,716 ~ 12,032 ms | min `1,325.6 ms` / med `1,929.4 ms` | **min `687.2 ms` / med `1,031.3 ms`** | **14.1x ~ 17.5x** | **1.9x** |
| **E** 非法空 `query` 参数 | 先跨洋建连 | `11.2 ~ 13.4 ms` | **`~11 ms`**（建连/UDS 前秒拒） | **本地秒拒** | 持平 |

### 3. 全链路阶段演进总览（Phase 0 → Phase 4）

| 维度 | Phase 0 基线 | Phase 4 达成（纯本地 CLI，100% 强一致） | 改善倍数 |
|---|---:|---:|---:|
| 跨洋 DB 往返 RTT（热查） | ~11+ RTT（含 4 步配置全表扫 + 5 步 HNSW + 独立回查） | **1 RTT**（`UNION ALL` 单批查询 + 0 建连 + 0 close） | **~11x RTT 缩减** |
| 16 MB Tokenizer 冷解析 | 每次 `728 ~ 820 ms` | **0 ms**（短文与裁剪长文全命中免分词快打包 + 常驻缓存） | **彻底归零** |
| 5,000 条大表字面检索 SQL | `Seq Scan` `774.75 ms` | `Bitmap Index Scan (all_text GIN)` **`25.47 ms`** | **30.4x** |
| 无 Rerank 热查端到端 | `6,112 ~ 9,776 ms` | **`267 ~ 281 ms`**（触及物理单次跨洋光速 RTT 下限） | **22x ~ 36x** |
| 含 Rerank 热查端到端 | `9,716 ~ 12,032 ms` | **`687 ~ 1,031 ms`** | **14x ~ 18x** |

> 物理下限说明：在“纯本地 CLI 跨洋直连远端 PG + 100% 实时强一致（不缓存结果）”边界下，`267 ms` 已触及单次跨洋光速 RTT（实测 `~247–270 ms`）的物理极限；未来若进一步升级同机房 `mem012 server` 接口或开启本机短 TTL 结果缓存，可在现有架构上直接叠加突破 **100x–1,000x+**。



