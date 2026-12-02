# Research graph signal evaluation — additive public action register

This entry records the new bounded, synchronous, **read-only Research**
evaluation contract. It does not update the earlier installed/live evidence for
the other MCP actions. Code and CI acceptance must be established separately
from an installed Windows Research binary and authenticated deployed Edge.

| Action | Code | Strict schema | Installed | Live | Negative |
| --- | --- | --- | --- | --- | --- |
| `research.evaluate_graph_signal` | Y | S (local only) | — | — | S (local only) |
| `research.evaluate_captured_graph_signal` | Y | — | — | — | — |
| `research.evaluate_captured_named_graph_signal` | Y | — | — | — | — |
| `research.replay_captured_named_graph_signal` | Y | — | — | — | — |

`Y` means the typed source action and its dedicated native route are present.
`S (local only)` means the strict-schema/negative fixture roster passed with
Node.js 26.13.1 on 2026-12-01; it does **not** claim a successful GitHub Ready
run, installed binary, deployed Worker or production call. The Ready CI and
later physical evidence must update this record independently.
The captured and named action rows record the source contract. Test execution
and physical acceptance for those actions require their own evidence.

## Ownership and scope

- Public MCP uses `research.evaluate_graph_signal`; the native route is the
  dedicated `operation.type = evaluate_graph_signal`, with a versioned
  `GraphSignalInput`, **not** a Research job submission.
- Research alone validates and computes the causal graph, then returns one
  immutable, descriptive proposal (`Hold` / `SetTarget`) or a typed unknown/error
  diagnostic. No Engine runtime, trading account, order, risk authority,
  exchange write, CONTROL financial dependency or automatic trading execution
  belongs to this operation.
- Edge is a strict, authenticated, bounded transport: at most **256 closed
  OHLCV bars** in one request. The native Research-only protocol also validates
  the version, chronological closure, source preimage and graph structure;
  its more general internal capacity must not weaken the public Edge bound.
- The proposal binds strategy ID/version, instrument, timeframe, graph SHA,
  source SHA, last closed candle, observed bar count and observation timestamps.
  A proposal is *Research evidence*, never approval to submit a trade.

## Acceptance evidence required before physical PASS

1. Strict MCP action schema and negative cases: unsupported version, unknown
   field, financial/trading fields, zero or over-256 candles, duplicate or
   unordered timestamps, unclosed/future candles, invalid graph and oversized
   payload. Reject before dispatch where the public schema can do so.
2. One authorized MCP call produces one Research-owned native
   `evaluate_graph_signal` request and never a trading Engine call. Owner and
   request identities must not be caller-overridable.
3. Research unit and real Windows child-process IPC tests prove exact request
   binding, graph/source SHA, deterministic `Hold`/`SetTarget`, unknown/error
   reason codes and independence from Engine. Strict failure projection must
   not leak arbitrary native messages or untyped business data.
4. The existing CI owner routing, `cloudflare-mcp` job and sole required `ci`
   enforce generated schema/fixture parity, full active test roster,
   architecture closures and the appropriate Research Windows owner suite.
5. Later, separately: exact installed Research binary and Edge release identity,
   authenticated read-only MCP positive/negative observations and unchanged
   installed Engine PID/executable SHA. **CI cannot assert these facts.**

The contract does not establish historical venue availability, causal alpha,
profitability, financial-admission safety or readiness to trade.

## Verified Research capture

The authenticated `research.evaluate_captured_graph_signal` action uses the
existing typed Research owner route. Its
`okx.research.captured-graph-signal-request/v1` request contains `schema`,
`strategy_id`, `strategy_version`, `instrument`, `timeframe_ms`, `limit`
and the typed graph `spec`. Edge maps the action to
`operation.type = evaluate_captured_graph_signal`. Research obtains the
candles and acquisition time. The legacy action evaluates caller-supplied
candles and observation time under its existing contract.

The limit is 1–1,000. Supported timeframes are 1m, 3m, 5m, 15m, 30m, 1h,
4h and 1D UTC. Up to 100 requested candles use one native queued public
GET, which can return a shorter closed window. Above 100, Research obtains
the exact requested closed count or reports unavailability. The evaluator
checks each page's HTTP delivery receipt and independently parses its captured
body, verifies compatible overlapping rows and forward progress through the
history, and requires a contiguous window of confirmed candles. A forming
newest row can be excluded. Older unconfirmed rows and gaps fail the window.

The existing Research Work lane gives capture and evaluation an 80-second
processing budget. A window can require up to 12 pages. Each page uses the
existing five-second native GET admission and five-second transfer bounds, so
backpressure can exhaust the processing budget before a full window arrives.
The Edge response deadline for this action also allows for the existing ACK
and native write bounds.

The `proposal` outcome carries
`okx.research.captured-graph-signal-evidence/v1`,
`source_kind = verified_research_capture`, and the typed graph proposal.
The graph SHA-256 binds the canonical graph spec. The source SHA-256 binds
the normalized graph input candles and their instrument/timeframe scope.
`last_closed_ms` is the UTC open timestamp of the last confirmed candle
in the window. Its nominal end must be at or before `available_at_ms`, the
latest Research acquisition clock for the capture. `produced_at_ms` records
the Research evaluation clock. The receipt checks substantiate Research's
observation of the source. First venue publication and first external
observer availability remain unproven. The result grants no trading authority.

`unknown` and `error` carry bounded reason codes. A policy-derived Hold or
Flat proposal uses `signal_known = false` where the graph's missing-signal
policy allows that result.

The Research capabilities overview exposes the action under
`synchronous_reads.evaluate_captured_graph_signal` when served by a Research
owner that implements it.

### Captured-action acceptance checks

1. Exercise authenticated dispatch to Research and refusal of wrong-owner or
   unauthorized calls. Check the existing tools/list page sizes and public
   action roster with the additional action.
2. Refuse unsupported versions and timeframes, out-of-range limits, invalid
   graphs, caller-supplied bars or acquisition time, and unknown fields including
   financial and mutation fields.
3. Exercise short single-page and exact multi-page windows, forming and gapped
   candles, body/receipt mismatch, source unavailability and bounded admission.
4. Refuse malformed replies and mismatches in origin, schema, graph digest,
   strategy identity, instrument, timeframe, count or clocks. Check that
   bounded diagnostics preserve the outcome kind and cannot carry proposal data.
5. Establish source and CI evidence for the shared Research protocol and Edge
   changes. Installed binaries, deployed Edge and authenticated production
   observations require separate release evidence.

## Named functions in verified capture and replay

`research.evaluate_captured_named_graph_signal` accepts an
`okx.research.captured-named-graph-signal-request/v1` request. It uses the
same instrument, timeframe and closed-candle limits as verified capture.
The typed `spec.graph.nodes` array contains ordered `step` and `call` nodes.
A call binds an exact `{name, revision}` in `snapshot.definitions` and passes
positional series references. Each definition declares input units, local
nodes, an output reference and its unit. `spec.graph.result_steps` projects
caller-visible bindings, and `spec.signal_step` selects a projected Boolean or Event.
Multiple projections can resolve to the same checked step.

`snapshot.content_sha256` pins the full definition set. Compute SHA-256 over
the UTF-8 bytes from `serde_json::to_vec` of the typed definitions array
sorted by `(name, revision)`, and encode it as `sha256:` followed by 64
lowercase hexadecimal digits. Use typed field order and omit absent optional
step parameters. Argument and body order remain significant. Integral values
in floating-point fields serialize as `2.0`, for example. This one-line
preimage without a final newline hashes to
`sha256:637327b172e8d3f498eaa03a172dec0d7b1d65ec6ad5b14fc98112afc5491be8`.

```json
[{"key":{"name":"alpha","revision":1},"arguments":[{"name":"value","unit":"price"}],"body":[{"type":"step","id":"scaled","op":"scale_series","input":"value","factor":2.0}],"output":"scaled","output_unit":"price"}]
```

A name and revision are scoped to the snapshot digest. Changing the definition
content requires a different digest. Research verifies it before acquiring
candles and binds the proposal's graph fingerprint to the snapshot and
checked expansion.
The existing named compiler checks types, exact revisions, call recursion,
depth, step count and work. Forward-looking labels are refused on this route.
Exact-revision resolution and inferred-unit checks apply to reachable calls,
including calls whose outputs are unprojected. Definitions never reached by
the submitted graph receive structural and lexical checks.

A proposal includes the snapshot digest and a content-addressed `artifact_id`.
`research.replay_captured_named_graph_signal` accepts that identifier under
`okx.research.captured-named-graph-signal-replay-request/v1`. Research reopens
the saved artifact, loads the exact definitions and normalized closed-candle
inputs, and verifies the proposal by running the same checked graph with the
recorded clocks. Replay uses the existing authenticated Research owner scope
and returns proposal evidence with the original capture clocks. The artifact
uses the existing quota-metered Research source cache, which survives the job
evidence startup sweep and has no automatic expiry for these captures.
The saved candle preimage represents normalized inputs from verified capture.
The artifact does not carry the original HTTP bodies or prove first venue
publication. Historical data access through Research jobs and portfolio
backtests remain follow-up work.

Both actions appear under Research in `tools/list` and under
`synchronous_reads` in the Research capabilities overview. The Research
descriptor occupies page two of `tools/list`. Portfolio and diagnostics now
appear on page three alongside the trade descriptors. The existing cursors
and overall descriptor order are preserved.
