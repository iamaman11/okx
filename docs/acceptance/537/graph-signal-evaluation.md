# Research graph signal evaluation — additive public action register

This entry records the new bounded, synchronous, **read-only Research**
evaluation contract. It does not update the earlier installed/live evidence for
the other MCP actions. Code and CI acceptance must be established separately
from an installed Windows Research binary and authenticated deployed Edge.

| Action | Code | Strict schema | Installed | Live | Negative |
| --- | --- | --- | --- | --- | --- |
| `research.evaluate_graph_signal` | Y | S (local only) | — | — | S (local only) |

`Y` means the typed source action and its dedicated native route are present.
`S (local only)` means the strict-schema/negative fixture roster passed with
Node.js 26.13.1 on 2026-12-01; it does **not** claim a successful GitHub Ready
run, installed binary, deployed Worker or production call. The Ready CI and
later physical evidence must update this record independently.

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
