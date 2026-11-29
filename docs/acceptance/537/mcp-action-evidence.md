# MCP action evidence register — 2026-11-29

Latest scoped acceptance: [GraphGrid v2 Deep Export Proof PR #703](https://github.com/iamaman11/okx/pull/703), merged `367ac2e1` (tree `e1b00eb4b1383c1d54f812a18d9273ef46538249`). The earlier baseline and 2026-11-28 observations below remain historical snapshots; the dated addendum records what was subsequently installed and observed. No Engine parity or trading acceptance is implied.

Previously observed production baseline: [`main` `16888173684e`](https://github.com/iamaman11/okx/commit/16888173684efcada4933df2a73fc2faa3a3f3e0), tree `111764096e09bc9ae5d85999eb13afa578501b7e`. The **Code/CI roster tracks the current candidate source**, including undeployed P1-A3; the baseline commit identifies earlier live observations, not current source parity. This is a **snapshot of evidence**, not a release acceptance certificate. Change the evidence values only after recording new evidence; the CI roster check merely prevents actions from being added or removed silently.

| Column | Evidence meaning |
| --- | --- |
| Code | `Y`: typed public schema and dispatch exist in this source tree; **not** a runtime pass. |
| CI | `S`: positive/negative strict-schema fixtures run in `execution_tools.test.ts`. `F`: additionally, Worker → fake DO mutation route has both success and refusal in `mcp.test.ts`; **no exchange POST**. These are included in the successful Ready [#5293](https://github.com/iamaman11/okx/actions/runs/46091944154); merged-main [#5294](https://github.com/iamaman11/okx/actions/runs/46092428162) reused its identical tree. |
| Installed | `E`: production Edge matches this tree; Edge-owned governance store needs no changed Windows binary. `R`: Edge and Research runtime are source-compatible with this tree (Research-only diff is test code). `D`: Engine or CONTROL binary is **older** than this tree, so current source is not physically installed. `M`: depends on selected diagnostics view, and includes older owners. |
| Live | `Y`: positive call observed in production; `0`: empty-state success only; `P`: both fresh and partial outcomes were observed; `—`: not observed / not accepted. A read of an existing job is not proof that a new run or a mutation works. |
| Negative | `S`: schema malformed/unknown-field refusal in CI only; `F`: also fake DO owner-refusal route; `L`: specific live negative calls observed (in addition to schema tests). **None** means a destructive production negative was exercised. |

| Action | Code | CI | Installed | Live | Negative |
| --- | :---: | :---: | :---: | :---: | :---: |
| `accounts.list` | Y | S | E | 0 | S |
| `accounts.status` | Y | S | E | — | S |
| `accounts.connect` | Y | S+F | D | — | S+F |
| `accounts.pause` | Y | S+F | E | — | S+F |
| `accounts.resume` | Y | S+F | E | — | S+F |
| `accounts.set_limits` | Y | S+F | E | — | S+F |
| `strategies.list` | Y | S | D | — | S |
| `strategies.status` | Y | S | D | — | S |
| `strategies.create` | Y | S+F | D | — | S+F |
| `strategies.update` | Y | S+F | D | — | S+F |
| `strategies.restore_configuration` | Y | S+F | D | — | S+F |
| `strategies.start` | Y | S+F | D | — | S+F |
| `strategies.stop` | Y | S+F | D | — | S+F |
| `strategies.capital_assign` | Y | S | D | — | S |
| `market.screen` | Y | S | R | — | S |
| `market.compare` | Y | S | R | — | S |
| `market.instruments` | Y | S | R | Y | S |
| `market.snapshot` | Y | S | R | — | S |
| `market.microstructure` | Y | S | R | — | S |
| `market.capabilities` | Y | S | R | Y | S |
| `research.record_decision` | Y | S | R | Y | S |
| `research.decision` | Y | S | R | Y | S+L |
| `research.list` | Y | S | R | Y | S+L |
| `research.backtest` | Y | S | R | — | S |
| `research.grid` | Y | S | R | — | S |
| `research.graph_backtest` | Y | S | R | Y | S |
| `research.graph_grid` | Y | S | R | Y | S |
| `research.compare_results` | Y | S | D | — | S |
| `research.joint_analysis` | Y | S | D | — | S |
| `research.joint_graph_study` | Y | S | D | — | S |
| `research.pair_residual_study` | Y | S | D | — | S |
| `research.benchmark` | Y | S | R | — | S |
| `research.status` | Y | S | R | Y | S |
| `research.cancel` | Y | S | R | — | S |
| `research.result` | Y | S | R | Y | S |
| `research.capabilities` | Y | S | R | Y | S |
| `research.economics` | Y | S | R | — | S |
| `research.validate` | Y | S | R | Y | S+L |
| `trade.preview` | Y | S | D | — | S |
| `trade.execute` | Y | S+F | D | — | S+F |
| `trade.status` | Y | S | D | — | S |
| `trade.cancel` | Y | S+F | D | — | S+F |
| `trade.close` | Y | S+F | D | — | S+F |
| `trade.capabilities` | Y | S | D | — | S |
| `trade.preflight` | Y | S | D | — | S |
| `portfolio.summary` | Y | S | D | — | S |
| `portfolio.history` | Y | S | D | — | S |
| `portfolio.scenario` | Y | S | R | Y | S |
| `diagnostics.explain` | Y | S | M | P | S |
| `diagnostics.runtime` | Y | S | D | Y | S |

**Exact inventory:** 13 MCP tool descriptors (six multi-action tools, seven standalone `trade.*` tools), 50 public action variants. The 50 rows above are checked against runtime `ACTION_SCHEMAS` by `cloudflare/okx-mcp/scripts/test-tool-result.mjs` in CI. `graph_grid` binds one SHA-pinned data source, finite typed parameter overrides and at most 100 variants. The installed/live GraphGrid evidence is the **bounded two-variant immutable canary readback** documented below; it is not a new post-deployment job submission or acceptance of every possible grid. `compare_results` is read-only and restricts result references to immutable artifact IDs, but still has source/strict-schema CI evidence only. The strict `joint_analysis`, `joint_graph_study`, `pair_residual_study` and pinned GraphBacktest inputs have **CI/source evidence only**, not installed or live acceptance; the earlier successful GraphBacktest did not exercise a pinned dataset. The P1-A2 `joint_graph_study` accepts exactly two SHA-pinned, closed-candle ports with a typed Boolean predicate graph per port and a single `and`/`or` counterfactual gate; it grants no trading authority. P1-A3 `pair_residual_study` requires same-timeframe exact closed paired SPOT returns and an explicitly bounded fixed dimensionless beta; no price spread, fitted hedge, cointegration, trading authority or historical publication proof is inferred. MCP `tools/list` publishes the six non-trade descriptors first and the seven trade descriptors after an opaque continuation cursor, keeping both complete strict-schema pages under 24 KiB. `research.result` Live `Y` covers graph backtest pages and the later GraphGrid v2 export. A single graph backtest does not produce grid `variants`. `research.list` Live `S+L` includes invalid limit/cursor/extra-parameter refusals. `diagnostics.explain` Live `P` records intermittent prior `CONTROL_ATTEST_OFFLINE`/`CONTROL_PID_SHA_GENERATION`; the latest passing challenge is documented below, without claiming long-run attestation stability.

### 2026-11-28 live Research acceptance addendum

- Through the production MCP Edge and running Research binary SHA-256 `9cb8628fd354636143ff3f6c776c64e2a676052f7d8ac77b4ac75c172b2e34a7`, a new `graph_backtest` created job `bba934e93f3c48ee8ff0ce1e96b9c2f722b0bee747804b332da3dd8b773e4924` and reached `completed/100%`. No Engine trading action was invoked.
- `research.validate` observed 312/312 closed 1h candles for `BTC-USDT-SWAP`; the live negative `historical_observed` validation returned `blocked`, `HISTORICAL_RULES_AND_FEES_UNAVAILABLE`, and `job_created:false`.
- The graph used closed-price returns and a positive-return comparator for a causal long/flat signal. It produced 156 simulated trades, net PnL `-214.84790052299515968 USDT`, and fees `97.20127852299999968 USDT`. Its export reported `integrity:COMPLETE` and `reexecution:VERIFIED` with matching result hash, including 312 bars, 156 trades and 310 equity points. Trades pagination returned two consecutive 50-row pages using opaque cursors.
- Before writing a decision, the new job returned `DECISION_NOT_FOUND`. A subsequent non-trading `record_decision(rejected)` published decision artifact `sha256:cfb4a7c101ae60c150551c1d2ed26358b46bea67b08e89cfe43b78f7fc631d57`, and an independent readback confirmed `revision:1`, `rejected`, `trading_authority:false`. Re-submitting the exact graph request with the same idempotency key returned the same original job and result without a second execution.
- `diagnostics.runtime` returned PASS. Several successive `diagnostics.explain(view=research, reference=deployment)` probes returned `fresh/PASS` and matched the Research PID/SHA. However, job-specific `diagnostics.explain` reported `history:UNKNOWN`, `reason_code:JOB_SNAPSHOT` and `first_unproven_fact:FULL_CAUSAL_HISTORY`. This is the declared bounded diagnostic contract, not proof of a full durable causal trace or stress stability.
- Eight concurrent read-only calls (four Research status and four deployment explanations) passed, including four fresh CONTROL proofs, but total wall time was about 19.8 seconds; this does **not** establish a latency SLO or stable attestation under heavy load.
- This is a positive **installed Research** and MCP proof for one new graph backtest. It is not acceptance of all 50 now-declared source actions (including GraphGrid, CompareResults, joint analysis and joint graph study), `historical_observed` execution, research cancellation/restart, high-load T10, financial cutover, or parity of older installed Engine/CONTROL with `main`.

### 2026-11-29 GraphGrid v2 Deep Export Proof — code and physical addendum

- [Ready CI #5468](https://github.com/iamaman11/okx/actions/runs/46286588788) **SUCCESS** for Research Windows, IPC, Clippy, component, MCP, architecture and dependency audit. Exact tested HEAD `a71fc3d4b38023b2739c02af3bf2b3f4e4ff9dd8`, tree `e1b00eb4b1383c1d54f812a18d9273ef46538249`; merged [PR #703](https://github.com/iamaman11/okx/pull/703) preserves that tree. A separate [PR #704](https://github.com/iamaman11/okx/pull/704) updated the shared `curve25519-dalek` lock to `5.1.0` after a new RustSec advisory; its full Engine/Research CI also passed. Neither PR changes Engine source code.
- CONTROL `deploy_research` installed the immutable component artifact from Ready #5468 and reported **PASS**, `agent_lifecycle_changed=false`, `engine_installation=not_observed`. Independent Windows readback confirmed the Research process was CONTROL-owned and its installed/active binary SHA-256 matched the deployment receipt. The Engine binary SHA-256 and process identity were unchanged before and after. No Engine install, trade or finance mutation was made.
- Production `diagnostics.explain(view="research", reference="deployment")` returned **`status=completed`, `quality=fresh`, `edge_authenticated_session=PASS`, `control_process_proof=PASS`, `first_unproven_stage=null`**. This is a live authenticated Research WSS observation bound to CONTROL's independent installed process proof, not an inference from a process list alone.
- The retained, previously submitted GraphGrid v2 canary (`job_id=02ba29f6b8c2ed1155ff97011833cb84f8e3e3147247eae8042175be884a9984`, two EMA variants) was read over public MCP using `research.result(view="export")`: `semantic_reexecution_verified=true`, `semantic_reexecution_variants_verified=2`, `train_selection_semantic_reexecution_verified=true`, `checksums_verified=true`, `source_manifest_verified=true`, `reason_code=null`, `side_effects=none`, `trading_authority=false`. This proves this retained result's full train and OOS replay, trade/equity/economic consistency and immutable provenance under the bounded verifier. The read is **not** proof of arbitrary larger grids or a new post-deploy run; its retention expires.
- Export remains **`quality=partial`** because `historical_publication_verified=false`. Historical exchange availability, statistical significance, future profitability, independent mathematical implementation and real trading permission remain **NOT PROVEN**. `Decision/v3` retains its non-heavy path. More extensive stability/load and refusal scenarios remain separate acceptance work.

Installed baseline: [CONTROL issue #12](https://github.com/iamaman11/okx/issues/12) established running Research executable tree `9652f03674790ade9f1d3f6dfffc71d4b9fa31cb`; Engine tree `ed0884d1402565378a7c61265700eeeb42be1ad0`, CONTROL tree `dad0fb6dfb26ebe62d662a1e8a95413704327880`. Production Edge [deploy #125](https://github.com/iamaman11/okx/actions/runs/46093524489) is the source tree above. Version drift is **not** equivalent to a proven failure of an old installed action.

## Acceptance still required

1. **P0 financial cutover:** connect a verified account and import complete all-managed-account USD economic expenses before real RiskBook admission. No live trading/settlement acceptance is claimed here; finance must remain fail-closed.
2. **P0 attestation:** explain and correct intermittent CONTROL proof failures without weakening the PID/SHA/generation checks; record stable on-wire acceptance separately.
3. **P1 analyst workflow:** controlled new `backtest`, `grid`, `graph_backtest`, `market.screen`/`compare`, `economics`, and non-trading decision write/read; verify progress, cancellation, pagination and crash/restart behavior on installed binaries. Existing completed-job reads are insufficient.
4. **P1 installed parity:** update Engine and CONTROL only through separately authorized pinned-artifact deployment; rerun relevant live/negative acceptance after parity.
5. **P1 observability:** extend saved causal provenance past the current bounded operation trace; record physical T10 latency/load/cancellation and resource SLO rather than treating mocked 100-call concurrency as a physical load result.

The CI files `acceptance_composed.test.ts`, `legacy_finance_cutover.test.ts`, and `risk_book.test.ts` are explicitly **retired** and not run as financial acceptance. The active Worker suite has ten test files plus workerd/SQLite integration; `mcp.test.ts` exercises 12 fake mutation routes, but fake financial success is **not real exchange or installed Engine proof**.
