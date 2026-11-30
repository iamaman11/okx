# P1-D1 — joint Boolean gate, one two-SPOT portfolio ledger

Governing acceptance: [#537](https://github.com/iamaman11/okx/issues/537).
Design contract: [`research-joint-gate-portfolio.md`](../../research-joint-gate-portfolio.md).
This is a new **Research-only** P1-D1 action with its **own acceptance gate**.
All P1-B1/C1/C2/C3 accepted rows remain independently unchanged.

| Action | Code/PR | Research Ready CI | Windows installed | Edge/live MCP | Physical Engine isolation |
| --- | --- | --- | --- | --- | --- |
| `research.joint_gate_portfolio_backtest` | **PENDING** merge/PR and exact source SHA | **PENDING** exact-tree Windows Research Ready | **PENDING** CONTROL Research-only receipt | **PENDING** guarded Edge deployment plus authenticated live two-SPOT job/export | **PENDING** independent installed-machine Engine PID/executable SHA measurement |

## Required acceptance evidence (not yet observed)

1. **CODE:** strict Native and Edge schema parity for exactly two distinct
   SHA-pinned SPOT sources and native causal Boolean graphs; `gate=and|or`,
   two exact and separately cash-backed bps pairs. Reject unknown fields,
   account/order payloads, SWAP/mixed quote, duplicate/poisoned artifacts,
   mismatched grids, maker-fee/funding violations, and resource overruns.
   Preserve the old actions and their hashes and result schemas.
2. **Native economics:** strict `TRUE` selects `on_true`; strict `FALSE`
   selects `on_false`; `UNKNOWN` and initial `NO_TRADE` **hold positions**.
   Independent oracle must exercise unknown + known-false overlap, AND/OR
   truth tables, cross-asset rotation, and known-target no-op on drifting
   prices. Causal closed-bar signals fill only at next-bar opens. Verify
   exact shared Decimal quote-cash and two inventories with independently
   reconciled fees/slippage, no negative cash/shares, NAV/drawdown, train/OOS
   discipline, buy-and-hold and cash baselines.
3. **Immutable evidence:** reproducible source-to-gate-to-target-to-trade
   trace, deterministic idempotency, page/manifest SHA checking, artifact
   retention reachability, cancelled/failed job behavior, startup diagnostics
   reason parity, non-leaking raw error projection, bounded `summary`,
   signed/paginated `trades` and `equity`, full `export` with independent
   source checksum and semantic-economic reexecution. Tampering with a
   source/result or flipping a future suffix must fail the corresponding
   invariant. A hash-only export is insufficient.
4. **Bounded resources:** pre-admission 30–8,192 closed bars per instrument,
   ≤8,000,000 graph cells, Research's shared 4,096 MiB/two-heavy-job
   admission, cancellation, bounded page/result payloads and typed errors.
   Zero new services/databases. No Engine, RiskBook, TradeService or Engine
   financial-SQLite change.
5. **CI:** exact new SHA/tree, Windows Research Ready (`cargo fmt`, Rust
   unit/integration, independent oracle, clippy, IPC, component and
   architecture checks), Edge schema and fixture gates all PASS.
6. **Physical:** merge accepted tree to canonical `main`; install **Research
   only** by CONTROL with receipt; deploy changed Edge through approved
   workflow; perform authenticated MCP with two independently pinned SPOT
   sources and fetch completed `summary`, signed `trades`/`equity`, and
   `export` with checksum and semantic-replay proof. Confirm the model emits
   no real orders, uses no live account and retains
   `historical_publication_verified=false` / `quality=partial` where
   publication time cannot be independently established.
7. **Engine isolation:** measure unchanged installed Engine PID, binary path,
   start time and executable SHA-256 before/after the Research-only canary.
   Report the limits: process/binary identity is **not** byte-level proof of
   Engine financial-SQLite contents or venue-execution accuracy.

The statuses above are intentionally **PENDING** until the corresponding
independent artifacts, CI/deployment receipts and physical observations are
linked here. No previous P1-B1/C1/C2/C3 PASS is borrowed to mark P1-D1 PASS.
