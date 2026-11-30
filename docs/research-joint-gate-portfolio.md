# P1-D1 — joint Boolean gate into one two-SPOT cash ledger

Governing acceptance: [#537](https://github.com/iamaman11/okx/issues/537).
The accepted predecessor contracts are the
[descriptive joint graph](research-joint-graph.md),
[P1-B1 portfolio](acceptance/537/portfolio-backtest.md), and
[P1-C3 source intake](research-pinned-dataset-intake.md).

**P1-D1 code and physical acceptance: PASS, 2026-11-30 UTC.**
[PR #727](https://github.com/iamaman11/okx/pull/727) is merged;
[Windows Research Ready](https://github.com/iamaman11/okx/actions/runs/46341605308),
[CONTROL Research-only installation](https://github.com/iamaman11/okx/issues/12#issuecomment-7267202240),
[guarded Edge deployment](https://github.com/iamaman11/okx/actions/runs/46342347954)
and [authenticated two-source AND/OR canaries](https://github.com/iamaman11/okx/issues/537#issuecomment-7267272086)
all passed independently. See the
[exact-tree physical acceptance](acceptance/537/joint-gate-portfolio-backtest.md)
for receipts and economic counterfactual limitations.

## One user-visible economic experiment

`research.joint_gate_portfolio_backtest` submits **one** immutable Research
request containing two distinct SHA-256-pinned, already closed SPOT candle
datasets, each with its own ordinary typed native `GraphSignalSpec`, a single
`gate` (`and` or `or`) and two complete pairs of target weights (`on_true` and
`on_false`). Both sources must be on the **same exact native candle grid**,
use different instruments, and share one quote currency. The remainder of
the capital is quote cash. This is one experimental model, **not** two
independently funded strategies.

This new action preserves all existing `portfolio_backtest`, `joint_graph_study`
and `pin_dataset` request/result identities. It does not upgrade the
descriptive joint-graph action into a financial operation or reinterpret
old artifacts.

## Typed wire example

The two artifact IDs below are **syntactic placeholders**, not actual
published source artifacts. Replace each with a distinct, verified output of
`research.pin_dataset` for the same instrument/interval before submitting.
Native graph fragments follow the existing `GraphSignalSpec` contract.

```json
{
  "action": "joint_gate_portfolio_backtest",
  "idempotency_key": "joint-gate-portfolio-001",
  "primary": {
    "instrument": "BTC-USDT", "timeframe_ms": 3600000,
    "start_ms": 1704067200000, "end_ms": 1704211200000,
    "artifact_id": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
  },
  "secondary": {
    "instrument": "ETH-USDT", "timeframe_ms": 3600000,
    "start_ms": 1704067200000, "end_ms": 1704211200000,
    "artifact_id": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
  },
  "primary_graph": {
    "version": "okx.graph-signal/v1",
    "graph": {
      "version": "okx.market.composition/v1",
      "steps": [
        {"id": "positive", "op": "greater_than", "input": "close", "threshold": 0.0}
      ],
      "result_steps": ["positive"]
    },
    "signal_step": "positive", "target_if_true": 1,
    "target_if_false": 0, "missing": "hold"
  },
  "secondary_graph": {
    "version": "okx.graph-signal/v1",
    "graph": {
      "version": "okx.market.composition/v1",
      "steps": [
        {"id": "positive", "op": "greater_than", "input": "close", "threshold": 0.0}
      ],
      "result_steps": ["positive"]
    },
    "signal_step": "positive", "target_if_true": 1,
    "target_if_false": 0, "missing": "hold"
  },
  "gate": "and",
  "targets": {
    "on_true": {"primary_bps": 4000, "secondary_bps": 3000},
    "on_false": {"primary_bps": 0, "secondary_bps": 0}
  },
  "rules": {
    "primary_lot_size": "0.00001", "secondary_lot_size": "0.0001",
    "min_notional_quote": "1"
  },
  "costs": {
    "maker_fee_bps": 0.0, "taker_fee_bps": 10.0,
    "slippage_bps": 2.0, "funding_mode": "zero_assumption"
  },
  "data_mode": "counterfactual"
}
```

Neither `join`, `validation`, user-uploaded OHLCV, free-form strategy source,
nor account/order/Engine fields are part of this action. Strict Native and
Edge admission reject unknown fields, swaps, mixed quote currencies, stale
or disjoint grids, invalid SHA references, non-positive Decimal execution
rules and nonzero maker fees. Each of `on_true` and `on_false` is checked
**separately**: `0 <= primary_bps`, `0 <= secondary_bps`, and their sum cannot
exceed 10,000. Rotation from 100% primary to 100% secondary is allowed; the
unassigned fraction of either state remains real quote cash, not leverage.

## Exact state machine and causal execution

| Native observations at one bar close | Joint decision | Exposure and ledger effect |
| --- | --- | --- |
| Both known and `gate=and` evaluates true, or `gate=or` evaluates true | `TRUE` | Apply `targets.on_true` at the **next** bar open |
| Both known and gate evaluates false | `FALSE` | Apply `targets.on_false` at the **next** bar open |
| Either native input unavailable, stale, null or missing | `UNKNOWN` | Preserve current holdings; never treat as `FALSE`, cash-out, or evaluate a substitute older bar |
| Graph warmup/first non-executable decision | `NO_TRADE` | Preserve current holdings; no invented fill |

Strict-null propagation is deliberate: for this gate the other operand
cannot force a known answer while one side is unknown, even for a Boolean
identity such as `false AND unknown`. Each graph runs independently on its
source's closed bars. The gate is evaluated **after** both completed native
projections and cannot see the next open/close; same-close execution is not
permitted. Every changed *known* allocation generates an explicit
`TargetExposureV1::SetWeights`; unavailable information stays
`TargetExposureV1::Unknown`, and warmup stays
`TargetExposureV1::NoTrade`. Repeated known targets do not force rebalance
merely because prices drift.

The existing Research `PortfolioReplay` uses a **single Decimal shared-cash
ledger** with nonnegative BTC/ETH base inventories, lot-size and minimum
notional restrictions, taker fees and adverse slippage. Sells must release
quote cash before cash-limited buys; neither shorting nor negative cash is
permitted. Results account for actual modelled fills, turnover, fees, NAV,
net PnL, return and joint drawdown. The existing train/OOS split and 50/50
buy-and-hold / all-cash comparison are historical counterfactuals only;
they must not be described as future profit, significance or actual fills.

## Source, replay, diagnostics and resource budget

- **Source truth:** exactly two immutable SHA-256 pinned closed-bar SPOT
  sources, exact time bounds, exact matching 30–8,192-bar grid, same quote.
  Source readback verifies manifest and page checksums. Source provenance
  `closed_bar_confirmed_publication_time_unverified` still means precise
  historical venue publication is **unverified**, so integrity remains
  `quality=partial` even after economically correct replay/export.
- **Bounded work:** native protocol preflight admits no more than 8,192 bars
  per source or 8,000,000 aggregate graph cells, before expensive pinned
  source reads; Research retains its existing heavy-job memory/CPU lease
  (4,096 MiB aggregate, at most two heavy jobs), cancellation and 7-day
  result retention policies. No unbounded inline trade/equity rows.
- **Immutable proof:** existing Research job/artifact catalog stores the
  original typed request, source identities, native predicate/gate decisions,
  target state transitions, model fills, cash/position/equity paths, exact
  economics, independent baselines and bounded result views. The expected
  export gate is source SHA verification **and full semantic reexecution**
  (gate, target mapping, Decimal ledger and baselines), not a hash-only check.
  A failed check must be typed and cannot silently claim verification.
- **Safe errors:** pre-admission validation has `research.joint_gate_portfolio_backtest.*`
  scoped field reasons; failed jobs expose only exact allowlisted reason
  codes such as `JOINT_GATE_PORTFOLIO_EXACT_GRID_REQUIRED`,
  `JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH`,
  `PORTFOLIO_GRAPH_CELLS_LIMIT`, `PIN_DATASET_VERIFICATION_FAILED` and
  `CANDLE_SOURCE_PAGE_CONFLICT`. Unknown raw errors—including secrets in
  suffixes—are downgraded to `UNCLASSIFIED_RESEARCH_ERROR`, identically in
  live Rust observations and restored SQLite diagnostic projections.

The new immutable root uses distinct versioned schema
`okx.research.joint-gate-spot-portfolio/v1`, records the exact gate and
target-pair provenance, train/OOS leaf artifact references and two-source
identities, and does not change existing P1-B1 result schema. It exposes
`result(view="summary"|"trades"|"equity"|"export")`; rows are subject to
the existing signed cursor and limit contract. Exact-tree CI and physical
acceptance have passed. Export semantic verification was independently
tested against changed-future data, unknown/false conflation, nonnegative
cash/positions and source tampering. Neither source publication time nor a
historical venue fill can be attested by a Research model.

## Ownership / explicit exclusions

Strategy Core remains the native causal graph owner. Research orchestrates
the gate and existing model ledger, owns its only job/artifact SQLite and
read-only diagnostics. Edge only transports a strict typed request and
bounded response; it does not calculate prices or economic signals.

**Out of scope:** Engine, RiskBook, Engine's financial SQLite, TradeService,
real order paths, account credentials, borrowing, shorts, margin, leverage,
funding, derivatives, FX, a second database or service, live deployment
authority, automatic strategy selection, a new graph DSL or future-profit
claims. The required independent installed-machine Engine PID/executable
SHA check passed; it does not by itself prove byte-identical financial
SQLite content.
