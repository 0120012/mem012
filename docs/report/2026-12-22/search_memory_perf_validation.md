# `search_memory` 性能优化验收报告

- **关联计划**：[search_memory_100x_perf_plan.md](../../cook/2026-12-22/search_memory_100x_perf_plan.md)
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
