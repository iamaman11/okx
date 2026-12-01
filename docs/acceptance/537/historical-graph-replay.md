# Research pinned historical graph replay — acceptance register

This entry tracks a **Research-only**, read-only historical replay against an
immutable, content-addressed OHLCV dataset. It is separate from the current
`research.evaluate_graph_signal` observation contract: historical replay is
**counterfactual evidence**, never a live proposal or trading instruction.

| Acceptance boundary | Status | Required evidence |
| --- | --- | --- |
| Code: typed pinned replay | Implemented; awaiting GitHub CI | Strict request/result versions, immutable manifest and graph/source identities, per-bar outcome or typed diagnostic |
| Code: real Research child | Implemented; awaiting GitHub CI | Existing `ipc_process` child handshake; pinned replay, fail-closed error and reproducible result across EOF/restart |
| CI: canonical GitHub `main` | Not established | Successful required `ci` and relevant Research/Windows checks on the exact accepted commit/tree |
| Physical: installed Research | Not tested | Exact installed executable identity and isolated pinned replay without modifying installed Engine |
| Physical: deployed Edge | Not applicable to this slice | No new public Edge action or deployment is included |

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

## What remains outside this code slice

An accepted GitHub CI run is **not** physical acceptance. Later, with separate
authorization, inspect the installed Research release identity and execute a
read-only replay against the actual installed instance while independently
confirming unchanged Engine executable/PID. No installation, deployment,
CONTROL lifecycle mutation, trading-account access, order submission, venue
POST or trading operation is authorized by this code slice.
