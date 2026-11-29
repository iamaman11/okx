# Adding a typed Research operation

This guide implements [#537](https://github.com/iamaman11/okx/issues/537) and [#684](https://github.com/iamaman11/okx/issues/684). It is not a second catalog or roadmap.

Research owns pure strategy mathematics. Engine owns live trading decisions, the financial SQLite writer and risk. CONTROL owns installation and process lifecycle. Edge owns authentication and strict request projection. An operation must not transfer execution or financial authority between owners.

## One existing path

1. Declare the versioned wire ID in `okx-research-protocol/src/strategy_contract.rs::SeriesOp` and the finite `SeriesOp::ALL` list.
2. Extend the **existing** `okx-strategy-core/src/query_plan.rs::series_operation_contract` with input/output units, parameter rules, warmup, null behavior, cost, causal status and supported graph routes. `CheckedComposition::compile` checks the actual upstream units and dependency order **before** source I/O.
3. Implement one pure numerical rule using the existing `query_plan` batch and `stream` incremental evaluators. Share the numerical primitive when the same formula already exists. Never add another evaluator, registry, executor or job store.
4. Extend the strict MCP schema in `cloudflare/okx-mcp/src/execution_tools.ts`. The Native contract remains the admission authority; Worker validation is a bounded, early rejection, not a mathematical executor.
5. Verify Rust descriptor/catalog parity, independent mathematical oracles, batch/stream agreement, missing-data behavior, future-tail invariance, MCP positive/negative validation and exact refusal reason.

## Examples

`scale_series(input=stddev, factor=2)` uses a **dimensionless** finite factor and preserves the input unit. `add_series(mean, twice_stddev)` accepts only matching numeric units; `Price + Ratio` fails compilation. `ema_series(close, period=9)` and `ema_series(close, period=21)` are separate stateful nodes. EMA seeds from the first closed value, withholds output until the full period and restarts warmup on a missing sample; its recurrence is shared with the registered Research EMA kernel.

The contract version of `add_series` advances to `2` for same-unit algebra, while all previous `Ratio + Ratio` graphs retain the same numeric semantics and the unchanged `okx.market.composition/v1` wire version. New operators start at contract version `1`.

## Composable logic (P0-C)

`not(Boolean)` inverts a known condition and keeps unknown unknown. `if_else(input=true_arm, other=false_arm, when=Boolean)` requires two branches with exactly the same causal unit; a missing *unused* arm does not invalidate the selected result or its null-cause trace. **This is value selection, not lazy source admission**: both graph branches are reachable and may be computed or require source reads even when one is not selected. `rolling_min(Boolean, period=N)` already expresses N consecutive true closed bars, so it is not a separate operator. Its strict complete window returns unknown until warmup ends and whenever any input in the window is missing. `rolling_max(Boolean,N)` similarly expresses any true observation in a fully known window. Their wider Boolean contracts are version `2`.

`rising_edge(Boolean)` converts a level into an event; `cooldown(Event, period=N)` permits events at least N observed closed bars apart. An unknown event remains unknown and resets the gate. The original `and`/`or` keep their v1 strict-null semantics (one unknown operand yields unknown); changing this truth table would require an explicitly versioned wire contract. Timestamp monotonicity alone does not prove that every expected time slot was observed: the graph never invents missing bars.

## One diagnostic chain

Keep the existing `request_id → Research invocation → job_id → source/graph step → persisted result` identities. Preserve `reason_code`, `first_unproven_fact`, `quality`, `next_action`, owner and provenance where observed. A read-only explanation must not fetch market data, start a process or write financial state. Missing retained evidence stays `UNKNOWN` / `NOT_EVALUATED`, never a fabricated historical success.

Readiness is reported independently as **CODE**, **INSTALLED**, **PHYSICAL** and **REAL**. Green unit tests never imply an accepted Windows release or a supported historical source.

## GraphGrid v2 — bounded export verification

`research.graph_grid` evaluates typed scalar overrides of one causal graph on a single immutable SHA-pinned OHLCV dataset. Its separate common train-prefix ranking selects a candidate without consulting holdout outcomes. A verified train selection **alone** does not establish the validity of every saved train/holdout leaf.

When a completed GraphGrid v2 `research.result(view="export")` is read, Research first checks the immutable batch/leaf provenance and train-selection lineage, then may perform a **read-only bounded full semantic proof**. It reuses the existing native single-result export verifier for every published variant, independently replaying train and holdout, trade/equity pages, cashflow accounting and dataset hashes. No second GraphGrid calculator or financial state is introduced. The result reports:

| Export field | Meaning |
| --- | --- |
| `integrity.train_selection_semantic_reexecution_verified` | Common train-only candidate selection recomputed; says nothing about untouched OOS results by itself. |
| `integrity.semantic_reexecution_verified` | `true` only if the entire eligible GraphGrid v2 batch and **all** leaf replays verify. |
| `integrity.semantic_reexecution_variants_verified` | Number of fully reexecuted leaves; zero when a full proof is not performed. |
| `integrity.reason_code` | Explicit bounded proof unavailability (`GRAPH_GRID_REEXECUTION_BUDGET_EXCEEDED`, `GRAPH_GRID_REPLAY_CODE_VERSION_UNSUPPORTED`, etc.), or `null` on success. A SHA-valid but semantically forged result must fail, never become a successful `NotPerformed`. |
| `integrity.historical_publication_verified` | Still `false`: SHA integrity and replay do **not** prove when an exchange observation became public. |

Full-proof admission allows no more than 8,192 bars, 16 variants and 65,536 aggregate work units (`declared_graph_cells × 4`); it is intentionally stricter than valid grid execution. Budget and version admission precede expensive source-page reads. Over-budget or incompatible older results remain readable with an explicit **`NotPerformed`**, not a fabricated positive verification. The fast immutable `Decision/v3` write path does not trigger batch-wide heavy replay. None of these fields grants live trading authority or statistical significance.

The dated [physical MCP evidence register](acceptance/537/mcp-action-evidence.md) distinguishes merged code, CI, installed Research, authenticated Edge/CONTROL checks and a retained two-variant live canary. Larger grids, historical publication timing and production load stability require separate evidence.

### GraphGrid v2 — descriptive train/OOS comparison

The existing paginated `research.result(view="variants")` can additionally project `oos_comparison` for every v2 variant. Its common train score comes **only** from the immutable, train-only selection artifact; its holdout score comes from the SHA-bound variant leaf. Candidate identity is joined by declared variant ID, graph hash and leaf result, never by page or rank position. The response includes scored bar counts and per-bar-normalized trade intensity/turnover, because train and holdout have different durations. It does **not** rank or select a new winner on holdout.

`oos_comparison.evidence_scope="sha_bound_recorded_summary"` means **structural recorded evidence**, not a replay of those calculations. The expensive semantic proof remains exclusively in `view="export"` and can return `NotPerformed` for old kernels or excessive budgets. The added projection is read-only, creates no new artifact/job, and uses the existing signed variant cursors and response-size limit. The result makes no claim of statistical significance, historical source publication time, future returns, or Engine trading permission.
