# P1-B1: two-SPOT cash-backed research portfolio ledger

This is a new **Research-only counterfactual** action. It is not the Engine
portfolio, account balance, venue order, live signal, margin model or proof of
historically available candle publication. The repository is the canonical
source of its implementation and acceptance evidence.

| Action | Code | CI | Installed | Live | Negative |
| --- | --- | --- | --- | --- | --- |
| `research.spot_portfolio_backtest` | In review | Not yet run | Not installed | Not run | Core, protocol and strict Edge rejection tests proposed; CI pending |

## Input and evaluation semantics

```json
{
  "action": "spot_portfolio_backtest",
  "idempotency_key": "two_spot_portfolio_001",
  "primary": {
    "instrument": "BTC-USDT",
    "timeframe_ms": 3600000,
    "start_ms": 0,
    "end_ms": 10800000,
    "artifact_id": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
  },
  "secondary": {
    "instrument": "ETH-USDT",
    "timeframe_ms": 3600000,
    "start_ms": 0,
    "end_ms": 10800000,
    "artifact_id": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
  },
  "initial_cash_exact": "1000",
  "taker_fee_bps": 10,
  "slippage_bps": 10,
  "targets": [
    {"decision_ms": 3600000, "primary_bps": 5000, "secondary_bps": 5000}
  ],
  "data_mode": "counterfactual"
}
```

Both instruments must be distinct long-only SPOT bases with the exact same
quote currency and **the same closed native candle grid**. Both immutable
source manifests and their SHA-256 content trees are verified before Research
SQL job admission and again under the bounded execution lease. There is no
cross-currency conversion, forward fill, implicit FX, leveraged short,
funding, borrow or new database.

One to sixteen strictly increasing target decisions express integer basis
points of combined pre-trade equity. Both nonnegative weights must sum to at
most 10,000; the rest is cash. Each target refers to a **previously completed
bar** and is applied at the *next* bar's open, never on the decision close.
For each rebalance, sells settle into the one quote-cash account before buys;
buys are bounded by remaining cash and never create a negative balance.
Explicit per-fill taker and slippage costs reduce the same shared NAV. Price
PnL, costs, cash, base quantities and equity are reconciled per bar, with at
most 1e-12 quote units of decimal division dust. Base quantities are
conservatively truncated to twelve decimal places; no exchange tick/lot
fidelity is claimed.

Limits: 2–20,000 aligned bars per source, 1–16 target decisions, 0–1,000 bps
per cost component and positive initial cash at most 1 billion quote units.
The existing Research CPU, memory and heavy-job leases, idempotency and
cancellation semantics apply.

## Result contract and evidence

- `summary` gives joint exact decimal starting/ending NAV, price PnL, costs,
  net PnL, drawdown, reconciliation and bounded-cash indicators.
- `trades` gives actual counterfactual cash-backed buy/sell fills, prices,
  quantities, costs and timestamps, never venue fills.
- `equity` gives closed-bar cash, both base quantities, marked NAV, and
  reconciliation dust; both row types have immutable SHA-256 artifacts and
  signed, view-bound pages of at most 50 rows.
- `export` re-reads both immutable dataset source trees and both full ledger
  artifacts, exposing their hashes and explicitly keeping
  `semantic_reexecution_verified=false`,
  `historical_publication_verified=false` and `trading_authority=false`.

Mandatory negative checks: mismatched quote or time grid; duplicate base;
forbidden account/borrow/authority fields; insufficient or future decision;
weights above 100%, duplicate dates, negative or oversized cash/costs;
source SHA mismatch, missing bars, cancellation, tampered result pages,
cursor cross-view reuse, and no prior mark change on a future price shock.

**Status:** implementation slice only. Before live acceptance: Rust and Edge
CI on the exact SHA, Research installation/CONTROL health, updated Edge catalog,
end-to-end pinned-source job, idempotent readback, signed page/export checks
and explicit issue #537 evidence. No live claim precedes those observations.
