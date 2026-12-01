# Research pinned historical graph replay — acceptance register

This entry tracks a **Research-only**, read-only historical replay against an
immutable, content-addressed OHLCV dataset. It is separate from the current
`research.evaluate_graph_signal` observation contract: historical replay is
**counterfactual evidence**, never a live proposal or trading instruction.

| Acceptance boundary | Status | Required evidence |
| --- | --- | --- |
| Code: typed pinned replay | Accepted in `main` via #759 | Strict request/result versions, immutable manifest and graph/source identities, per-bar outcome or typed diagnostic |
| Code: real Research child | Accepted in `main` via #759 | Existing `ipc_process` child handshake; pinned replay, fail-closed error and reproducible result across EOF/restart |
| CI: #759 pull-request head | Passed | Required CI run `46682667634` succeeded for the exact reviewed PR head; this is code/CI evidence, not physical installation evidence |
| CI: canonical GitHub `main` post-merge | Passed | Required `ci` and selected Research Windows checks succeeded in post-merge push run `46684534924` for the accepted commit/tree |
| Physical: installed Research | Not tested | Exact installed executable identity and isolated pinned replay without modifying installed Engine |
| Physical: deployed Edge | Not applicable to this slice | No new public Edge action or deployment is included |

## Accepted #759 identity and CI provenance

- PR: [#759 — Research pinned historical causal graph replay](https://github.com/iamaman11/okx/pull/759), **merged**.
- Successful reviewed PR HEAD: `1a5aa28d08b757d5cabc3dc6f4858b6ea09bebb9`.
  [GitHub CI run 46682667634](https://github.com/iamaman11/okx/actions/runs/46682667634)
  finished with `success` for that head.
- Accepted canonical `main` merge commit: `0618ec62204b2c924753282211abdb700eb3903d`.
  Its exact Git tree is `db852c132d17079dcc3e806ea5b0da185fd71ebf`.
  The merge commit is a **squash** commit, so its SHA intentionally differs
  from the CI-tested PR head; the merge tree is the code identity to preserve.
- [Post-merge `main` push run 46684534924](https://github.com/iamaman11/okx/actions/runs/46684534924)
  also completed with `success` for this merge commit. The standard accepted
  Research component publication job succeeded; no installed Windows binary,
  deployed Edge or financial execution is thereby accepted.
- The accepted code implements pinned historical replay only. The next
  stepwise/batch proof below has its own Code/CI/Physical status and must not
  inherit #759 CI acceptance automatically.

## Ownership and boundary

- **Research** verifies the dataset manifest, immutable chunks, SPOT OHLCV
  source basis, requested instrument/timeframe/window and graph definition.
  Research performs bounded causal replay and returns typed descriptive
  historical evidence or an explicit unknown/error; it owns no execution.
- **Engine** remains the isolated trading engine. It does not evaluate graphs,
  verify Research manifests, replay historical datasets or produce these
  diagnostics. This slice must not start, call, modify or install Engine.
- **CONTROL** retains installation/lifecycle authority, not graph semantics or
  trading decisions. This slice must not start or modify CONTROL.
- **Edge** is unchanged. The replay is a native Research IPC operation, not a
  new MCP action, network venue read or public routing surface.

The result must identify `historical_counterfactual` mode and disclose that
the underlying public confirmed closed candles have **unverified publication
time** (`publication_time_unverified`). Knowing a candle was eventually closed
does not prove precisely when it became observable. Graph-derived Hold or
SetTarget values in historical rows are descriptive research decisions, not
Engine-admissible orders or live signals.

## Local code/test acceptance matrix

1. Publish a pinned `okx.research.dataset/398.2` SPOT manifest and OHLCV page
   into an isolated `ResearchArtifactStore`, with content-addressed SHA IDs
   and a recomputed dataset hash. No temporary GitHub Actions artifact or
   external market-data source is required.
2. Read the manifest and chunks through the existing Research verifier;
   reject unsupported schema/source basis, incorrect instrument, timeframe or
   range, expired artifacts, tampered bytes and mismatched dataset hash.
3. Enforce replay's bounded candle count **before full dataset materialization**
   and preserve the existing finite memory and IPC-frame limits.
4. Return deterministically ordered, candle-aligned historical rows. Bind the
   dataset artifact/hash, exact graph SHA and exact source SHA. Preserve a
   typed `Unknown` for insufficient warmup rather than manufacturing a Hold.
5. In the **existing** real-child `ipc_process` integration test, assert
   stable replies across Research Worker EOF and restart using the same
   on-disk artifact store, followed by at least one typed negative witness.
   Maintain exactly **10 top-level integration tests**: no new binary,
   target or CI job.
6. Confirm prefix causality: changing a later historical candle must not
   retroactively change any earlier already-computable graph decision.
7. Preserve Windows `research-ipc-windows`, `research-windows`,
   `research-clippy-windows`, `research-component-windows` and single required
   `ci` gate. A protocol-source change may initially require **Full** checks
   under the existing fail-closed owner classifier; do not weaken routing to
   achieve a faster green check.

## Next stage — one Research graph, historical batch vs closed-bar stepwise

This is a **separate code/CI acceptance slice** for #537, not a claim that
historical pinned replay is already live-time equivalent. It extends evidence
for the same immutable dataset and versioned graph, without adding a second
graph interpreter, venue source, Engine entry point or public Edge action.

| Stage boundary | Status | Required evidence |
| --- | --- | --- |
| Code: Research batch/stepwise proof | Implemented in feature branch; independent source review complete, CI pending | One verified graph and pinned input sequence; typed decisions per bar, pure mathematical restoration, finite work and negative controls |
| CI: new code slice | Pending | Exact feature HEAD in GitHub CI, including owner-selected Research Windows and the required `ci`; do not transfer the successful #759 run to this slice |
| Physical: installed Research | Not tested | Read-only installed-child replay with exact binary identity, preserved pinned SHA and unchanged installed Engine; separately authorized |

For acceptance, the same admitted graph/operator versions must drive both the
historical batch evaluation and an **in-memory** stepwise `CausalGraphStream` fed
**one caller-supplied `ClosedBar` at a time**, with source provenance and
closure admitted by the Research input boundary and numeric/timestamp fields
revalidated by the pure stream. The batch/stepwise assertion
must compare every eligible prefix, not merely the last result:

No durable stream session is introduced: recovery reconstructs mathematical
state from the independently verified immutable prefix, not saved mutable
windows or a process-owned cursor.

1. Compare typed `Unknown`/`Warmup`, known and missing signals, `Hold`, and
   explicit `SetTarget(Flat/Long/Short)` individually. An absent observation
   must never be silently converted into `Hold`, `Flat` or an executable order.
   Preserve typed failures for invalid input and unsupported sources/operators.
2. Verify a later changed or appended candle cannot alter already computed
   prefix rows. For a mutated future suffix, use a separately fingerprinted
   fixture; never claim it has the original pinned dataset SHA. Reject
   nonmonotonic/duplicate closed timestamps.
3. Reconstruct the stepwise evaluator from an **already verified pinned
   historical prefix** (the Research artifact reader/IPC owns dataset and
   graph SHA verification; the pure evaluator validates bar values and order,
   but intentionally does not reverify manifest hashes). Compare the
   continued outcome sequence with an uninterrupted stream. Any effects/order
   cursor would require separate ownership and must not be replayed as a side
   effect.
4. Prove near-linear work for a fixed-window graph by comparing the existing
   deterministic `operation_count()` when processed bars double. The bounded
   per-node window-storage assertion already lives in Strategy Core's
   `operation_count_scales_linearly_and_windows_remain_bounded` test; this
   Research slice reuses that core, without claiming a new Research memory
   measurement or a universal wall-clock p95 result.
5. Exercise the existing **real Research child** using the pinned SHA fixture,
   including EOF/restart stability and a fail-closed negative witness. Keep
   the established `ipc_process` integration target at **10 top-level tests**:
   extend its current test rather than adding an eleventh or another process.

Abort/cancellation resource-release acceptance is **outside this pure replay
slice**: it belongs to a separately exercised Research job lifecycle and must
not be inferred from these stack-owned stream tests.

The immutable `okx.research.dataset/398.2` records verified *closed* candles
but **does not verify first venue-publication or first-observation time**.
Thus `bar_open_ms`/`bar_end_exclusive_ms` are candle geometry, not
`available_at_ms`. Neither batch/stepwise equivalence nor deterministic
restart proves live-time signal availability, late funding/OI handling or
real-time execution latency. Those remain separate acceptance work.

### Owner CI and authority boundaries for the next stage

- Restrict code changes to Research/Strategy Core owner sources and tests;
  do not edit Engine, CONTROL, Edge/MCP, deployment or CI workflow files.
  Source-only Research changes should select the Research route through
  `select-checks`, followed by the single required `ci` aggregate. If shared
  protocol or Cargo closure changes make `Full` necessary, retain the
  fail-closed classifier and all corresponding checks.
- Research produces typed *descriptive* graph results and diagnostics.
  Engine retains independent financial admission and trading authority; it
  must not synchronously execute or validate Research graphs. CONTROL owns
  lifecycle/install operations, Edge owns its existing transport boundary.
- Code acceptance and a green GitHub run are **not** physical acceptance.
  No new DB, worker, router, installation, deployment, venue POST, order or
  account-changing operation belongs to this proof.

## What remains outside this code slice

An accepted GitHub CI run is **not** physical acceptance. Later, with separate
authorization, inspect the installed Research release identity and execute a
read-only replay against the actual installed instance while independently
confirming unchanged Engine executable/PID. No installation, deployment,
CONTROL lifecycle mutation, trading-account access, order submission, venue
POST or trading operation is authorized by this code slice.
