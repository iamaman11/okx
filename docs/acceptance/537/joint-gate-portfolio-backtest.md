# P1-D1 — joint Boolean gate, one two-SPOT portfolio ledger

Governing acceptance: [#537](https://github.com/iamaman11/okx/issues/537).
Design contract: [`research-joint-gate-portfolio.md`](../../research-joint-gate-portfolio.md).
This is a new **Research-only** P1-D1 action with its **own acceptance gate**.
All P1-B1/C1/C2/C3 accepted rows remain independently unchanged.

| Action | Code/PR | Research Ready CI | Windows installed | Edge/live MCP | Physical Engine isolation |
| --- | --- | --- | --- | --- | --- |
| `research.joint_gate_portfolio_backtest` | **PASS** [#727 merged](https://github.com/iamaman11/okx/pull/727), exact tree `e9197dda…` | **PASS** [Research Ready #46341605308](https://github.com/iamaman11/okx/actions/runs/46341605308) | **PASS** [CONTROL receipt](https://github.com/iamaman11/okx/issues/12#issuecomment-7267202240) | **PASS** [Edge deploy #46342347954](https://github.com/iamaman11/okx/actions/runs/46342347954) and [authenticated AND/OR canaries](https://github.com/iamaman11/okx/issues/537#issuecomment-7267272086) | **PASS** independent Engine PID/executable SHA unchanged |

## Acceptance evidence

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

## Exact canonical and physical proof — PASS, 2026-11-30 UTC

- [PR #727](https://github.com/iamaman11/okx/pull/727) merged as
  `82d84786f951354f88743d8317b8423624140046`, and the merged
  `main^{tree}` is exactly
  `e9197dda5204a942ab2a4a42a9e0c38c8bed0beb`, identical to the
  accepted Ready head
  `294f9f7b3e7a400b05c532813ab0ee023a8a6d41`.
- [Research Ready #46341605308](https://github.com/iamaman11/okx/actions/runs/46341605308)
  passed Windows Research unit/integration (**394 passed, 0 failed,
  2 intentionally ignored**), Rustfmt/Clippy, IPC, independent Research
  release component, Cloudflare MCP, architecture and dependency checks.
  The full Ready run took **3m53s** (02:33:23–02:37:16 UTC), within the
  five-minute hard ceiling.
  Engine build/test jobs were correctly skipped for the Research-only diff.
- [CONTROL Research-only PASS](https://github.com/iamaman11/okx/issues/12#issuecomment-7267202240)
  installed exact component artifact `15342323647` from that Ready run.
  The installed Research PID was `28336`, executable SHA-256
  `cc7b42dc404a8e2c8405745da587516ee11a07f8b56076275227e74026fae914`;
  CONTROL reported `agent_lifecycle_changed=false` and no observed
  Engine installation. Windows readback independently matched the binary.
- [Guarded Edge deployment #46342347954](https://github.com/iamaman11/okx/actions/runs/46342347954)
  succeeded with the same `WORKER_DEPLOY_SOURCE_TREE`. Authenticated
  Research capabilities exposed the typed joint-gate section with
  `trading_authority=false`.
- Two independently SHA-pinned, OKX-confirmed closed SPOT sources, BTC-USDT
  and ETH-USDT, each covered **48 one-hour bars** on
  `[1795824000000,1795996800000)` UTC with the same USDT quote.
  Both source exports rehashed the complete data pages and returned
  `dataset_source_sha_verified=true`:
  BTC `sha256:b7677ba640a2a6c9beb5541dbe007f0f10d451658b83228cecd50ce961af47e8`;
  ETH `sha256:342cf01e71f93bb69aa8d7e5547b89d0162de2c1ca2f74160e1d94a2d934419b`.
- Two fresh authenticated model jobs completed on those immutable inputs
  with native EMA3 Boolean graphs, `on_true=(4000,3000)` bps and
  `on_false=(0,0)`, 5 bps taker fee and 2 bps adverse slippage:

  | Gate | Model train PnL, 10,000 USDT start | Model OOS PnL, separate 10,000 USDT start | Model fills, train/OOS | Root artifact |
  | --- | ---: | ---: | ---: | --- |
  | AND | −106.3323899251204 USDT | +44.6274085338438 USDT | 24 / 8 | `sha256:6f7a04d1315e0d746b7988beee670815a7da9165758823d9833ff92f7ac83a5f` |
  | OR | −128.3577420035547 USDT | +117.6857354012457 USDT | 28 / 4 | `sha256:1da658bbc5164df4d4f5dd29dc9c8689d05ff0c1b1dffae618ae65f5033956ca` |

  Both full `export` calls independently verified both source SHA
  manifests/pages, the native gate provenance, all 48 immutable decisions
  and target states, the two Decimal money windows and baselines:
  `semantic_reexecution_verified=true`,
  `semantic_reexecution_windows_verified=2`,
  `gate_decisions_verified=true`, `source_checksums_verified=true`.
  Signed `trades` and `equity` pagination returned disjoint 5-row
  continuations; a cross-view cursor failed `CURSOR_MISMATCH`.
  Overleveraged and mixed-quote calls were rejected before admission.
- **Independent Engine isolation:** before installation and after both
  canaries, Windows measured the same PID `13048`, executable path
  `C:\okx\runtime\okx-agent.exe`, UTC start
  `2026-11-29T13:04:10.8018553Z` and SHA-256
  `1afb9370c64d2b2db68fe6aeebddcdfdb55a653e3f52e65ea2420e0750d06031`.
  Research PID and executable hash also remained stable during the canaries.

The detailed independent [physical receipt](https://github.com/iamaman11/okx/issues/537#issuecomment-7267272086)
records job IDs, source hashes, result hashes, the tests and limitations.
P1-D1 **PASS is specific to this Research-only two-SPOT counterfactual
scenario**. It does **not** prove historical candle publication times,
real venue fills, future performance, statistical significance or byte-level
financial-SQLite contents. Export correctly retains
`historical_publication_verified=false` and `quality=partial`.
No previous P1-B1/C1/C2/C3 acceptance is borrowed as P1-D1 evidence.
