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
| Code: Research batch/stepwise proof | Accepted in `main` via #760 | One verified graph and pinned input sequence; typed decisions per bar, pure mathematical restoration, finite work and negative controls |
| CI: #760 Research-only code slice | Passed | Exact PR HEAD `1105956946625dda178af9b86c1fa22b389814b7`, tree `c5f937c24f51592623995962209698c339e821de`, run `46686910650` success; post-merge `main` run `46692562470` success, accepted Research component reuse without rebuilding Engine |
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

## Research-only stage — captured closed candle to typed graph observation (#762)

The accepted historical stage proves deterministic mathematical replay, **not**
that an observation was available at a real decision time. This follow-up
must use the existing Research-owned public candle GET capture, rather than
trust a caller-supplied timestamp as the origin of a new source receipt.
The initial adapter is bounded to one native OKX candle page (at most 100
rows); multi-page live warmup and a public activation route remain separate.
PR #762 is green on its exact code HEAD but **not merged** into the canonical
`main`. Its internal Research-only capability is not an installed live feature.

| Acceptance boundary | Status | Required evidence |
| --- | --- | --- |
| Code: captured closed-bar adapter | Implemented in unmerged PR #762 | Existing `PublicCandleCapture` supplies checked raw-response/source receipt and `acquired_at_ms`; only confirmed, causally closed and valid OHLCV rows enter the existing graph evaluator |
| Code: typed Research result | Implemented internally in unmerged PR #762; not public end-to-end | Reuse the current `GraphSignalInput` / `GraphSignalProposal` type and checked graph, retaining graph/source SHA, last candle open, captured observation time, action and known/missing state; no financial order, Engine risk check or duplicate interpreter |
| CI: exact Research-only PR | **PASS**, HEAD `f19b579ac33fd3d70f89a1fc51b4f68b3a79b331`, tree `93812edebc087a8b9ff5ae7ce620f1e3881a6d20` | Run `46715495562`: Research Windows, IPC, Clippy, component and required `ci` passed; `causal_release_smoke` 12/12 passed, including three new source-backed tests; Engine build/isolation and financial regression matrix jobs **skipped** |
| Physical: installed capture and live latency | Not tested | Separately authorized installed Research identity, real-world observation and independently unchanged installed Engine; neither historical replay nor a green CI is physical acceptance |

### Capture and negative acceptance

1. Establish the data receipt **inside Research** from the real, successful
   public market GET. Verify the raw response bytes against the typed rows
   using the existing OKX parser and check the HTTP delivery receipt. The
   proposal's `source_sha256` remains the canonical checked OHLCV preimage,
   **not** a claimed raw-HTTP-body digest. Do not accept a fabricated
   `available_at_ms` from a public caller as proof of capture.
2. Admit only confirmed closed bars. The single newest unconfirmed candle,
   when present, may be excluded explicitly; it must not enter the graph or
   source fingerprint. An unconfirmed interior candle, a future/excessively
   recent *admitted* candle whose nominal end follows the observation time,
   duplicate/nonmonotonic timestamps, invalid OHLCV or unsupported requested
   instrument/timeframe must fail closed with a bounded typed diagnostic.
   The OKX OHLCV body itself does not contain independent instrument/timeframe
   identifiers; those are bound by the checked public GET route and request.
3. Distinguish the three clocks: **candle open**, nominal **candle end**, and
   **Research observation** (`acquired_at_ms`). The last is an upper bound on
   when Research received the response, **not** the exchange's first
   publication time or a proven first-availability timestamp. Historical
   `publication_time_unverified` evidence remains counterfactual and must
   not gain synthetic live availability.
4. Compare a successful captured observation with the same admitted graph
   evaluated through existing typed Research code; retain source and graph
   identities, `Unknown`/`Hold`/explicit `SetTarget`, and prove causal prefix
   invariance when a future bar is changed or delayed. Negative receipts,
   malformed raw data, missing values and caller-forged capture times must
   produce explicit fail-closed results, never a successful trade decision.
5. **No new public command is accepted by this code slice.** The current
   `EvaluateGraphSignal` request still receives caller-supplied input; an
   internal source-backed Research adapter does not retroactively make that
   public action source-attested. A later external IPC/MCP composition would
   require separate versioned contract and end-to-end acceptance.

### Owner and installation guard

- Keep code edits in Research-owned Rust implementation and tests plus this
  acceptance ledger. Do not edit the shared Research protocol/domain Cargo
  inputs, Engine, CONTROL, Edge or the CI workflow merely to expose the
  adapter; reuse admitted native types and GET capture mechanics.
- For an ordinary Research-only PR, `select-checks` must choose the Research
  route; required `ci` must prove `engine-windows`, `engine-isolation-windows`,
  `trading-engine-build-windows` and every financial regression matrix suite
  were **skipped**. The resulting accepted Research-only release must not
  rebuild, package, install or restart the Engine.
- Real Windows non-restart and binary/PID invariance across an independently
  approved Research update remain a distinct physical check. No installation,
  deployment, venue POST, CONTROL mutation or financial operation is part of
  this source-backed code slice.

## Follow-up Research-only stage — bounded verified multi-page closed history

The one-page internal adapter deliberately cannot prove longer strategy
warmups. This dependent **feature-code stage is pending its own exact-head
CI**; the green #762 run must not be used as evidence for changes to source
pagination. Until #762 is merged, the new stage is based on its exact accepted
feature HEAD, not on an independently altered Engine or shared protocol.

| Acceptance boundary | Status | Required evidence |
| --- | --- | --- |
| Code: verified multi-page capture | In progress; CI pending | Native Research GET pages of at most 100 rows, explicit finite total/page budget, validated `after` cursor, one independently verified raw-body/HTTP receipt and capture clock per page; no second market-data parser |
| Code: one causal closed-bar window | In progress; CI pending | Stable oldest-to-newest canonical OHLCV rows; identical overlaps deduplicated; conflicting bytes or confirmation state rejected; strict cursor progress, no missing closed intervals and no artificial interpolation |
| Code: typed graph and watermark | In progress; CI pending | Existing single Research graph interpreter, unchanged graph/source identity for the same admitted closed rows irrespective of page boundaries; aggregate readiness no earlier than the **maximum** checked `acquired_at_ms` over all contributing GET pages |
| CI: Research owner route | Pending on next feature HEAD | Positive and negative tests of two-plus pages, overlap, conflict, confirmation, stalled/malformed cursor, incomplete history and bounded budget; Research Windows/IPC/Clippy/component and required `ci` pass, all Engine build/isolation and financial matrix jobs **skipped** |
| Physical: installed Research and Engine isolation | Not tested | Later read-only installed identity, capture and actual latency; unchanged installed Engine binary/PID require separate authorization |

### Multi-page negative controls and causality

1. Validate *each* page through the same Research-owned raw OKX response
   parser and HTTP delivery receipt. Preserve existing Research queued GET
   admission; no unbounded retries, new transport, account or order access.
2. Before requesting older history, validate the cursor: it must be numeric,
   monotonic toward older opens and cannot revisit an already seen page.
   Accept exact overlap only. Duplicate candle timestamps with conflicting
   OHLCV or `confirmed` values fail closed instead of silently choosing a row.
3. Only the single newest still-forming candle may be excluded. Interior
   unconfirmed rows, timestamp gaps, malformed numbers or unsupported bar
   duration must never be treated as a successful closed-bar signal. An
   insufficient confirmed warmup returns typed `Unknown`, not a financial
   `Hold`, `Flat` or an implicit target.
4. A multi-page observation is usable no earlier than the latest verified
   Research page receipt (`max(acquired_at_ms)`). That timestamp is an
   **upper bound on assembly/observation**, not first venue publication or
   a promise of availability for historical replay. Do not use the first
   page's earlier clock to backdate a decision.
5. Test explicit limits for row count, GET count, page length and cursor
   progress. For identical admitted closed rows, varied page boundaries and
   redundant identical overlaps must yield the same graph/source SHA and
   typed decision; source inconsistency must produce bounded diagnostics,
   never a financial execution intent.

No new public Research action, shared IPC schema, Engine graph consumer,
CONTROL/Edge mutation, DB, installation, deployment or trading operation is
accepted by this follow-up. A later inter-owner Research-to-Engine contract
needs its own versioned acceptance and conservative CI scope.

## What remains outside this code slice

An accepted GitHub CI run is **not** physical acceptance. Later, with separate
authorization, inspect the installed Research release identity and execute a
read-only replay against the actual installed instance while independently
confirming unchanged Engine executable/PID. No installation, deployment,
CONTROL lifecycle mutation, trading-account access, order submission, venue
POST or trading operation is authorized by this code slice.
