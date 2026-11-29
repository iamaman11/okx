# GraphGrid frozen-anchor transfer — Research-only acceptance

This slice adds `research.graph_grid_anchor_transfer`: compare one immutable,
**train-only selected** GraphGrid anchor candidate against the same graph's
verified OOS leaves from bounded, chronologically later, completed GraphGrid
jobs. This is a source-only comparison, not a fresh replay or target winner
selection. It is a counterfactual, descriptive Research job. It cannot write trading
state, change a live strategy, enter Engine/CONTROL, or submit an order.

| Action | Code | CI | Installed | Live | Final |
| --- | --- | --- | --- | --- | --- |
| `research.graph_grid_anchor_transfer` | [PR #715 merged](https://github.com/iamaman11/okx/pull/715) | [Ready CI #5504 PASS](https://github.com/iamaman11/okx/actions/runs/46309319845) | [CONTROL Research-only PASS](https://github.com/iamaman11/okx/issues/12#issuecomment-7262664815) | [Edge deploy PASS](https://github.com/iamaman11/okx/actions/runs/46311060467); [authenticated MCP PASS](https://github.com/iamaman11/okx/issues/537#issuecomment-7262824101) | **PASS for this Research-only action** |

## Public request and ownership

```json
{
  "action": "graph_grid_anchor_transfer",
  "idempotency_key": "anchor_transfer_01",
  "anchor": {
    "job_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "result_id": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
  },
  "targets": [
    {
      "job_id": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
      "result_id": "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
    }
  ]
}
```

- `anchor`: exactly one completed, immutable, SHA-bound GraphGrid result with
  a verified train-only winner. It fixes the graph, variant, ranking decision,
  execution economics and provenance.
- `targets`: **1–8** completed GraphGrid result references whose already
  persisted candidate catalogs contain the exact anchored graph and its OOS
  leaf; each is a paired 64-character
  lower-hex Research job ID and `sha256:` result artifact digest. Jobs and
  artifacts must all be distinct, including from the anchor.
- No caller-defined candidate, graph, signal, fees, scenario, OOS window,
  weighting, target ranking, or trading instruction is accepted. Unknown
  fields and account context are rejected at both Edge and Native admission.
- The Edge operation is the Research **work** lane and an asynchronous Research
  mutation. It has no trading authority.

## Native evidence requirements

The service must verify the immutable GraphGrid roots, their pinned dataset and
train-selection proofs, target candidate-leaf lineage, execution economics,
instrument/timeframe compatibility, chronological non-overlap and target dates
**later than the anchor** before comparison. It must locate the anchored
candidate's pre-existing OOS leaf by exact graph identity, never substituting
the target's locally selected winner or sorting targets by OOS. No new candle
reads, target replay, live venue fills or
historical publication timestamps are inferred from OHLCV checksums.

An accepted result should expose each target's already-completed OOS metrics,
local train-selection agreement/disagreement, reconcilable hashes, source
provenance and explicit no-trading/no-target-ranking flags. A verified
`fixed_anchor_choice` attests to matching the earlier anchor's immutable
candidate on every later target; it **does not** imply advance source-set
registration, independent samples, statistical significance, a new cost-stress
experiment, prospective execution or forward profitability.

## Mandatory failure and verification cases

1. Strict schema parity across Rust protocol, Edge and published MCP schema;
   one to eight targets; duplicate anchor/target jobs or artifacts fail.
2. Unknown fields, malformed hashes, missing target, wrong idempotency key,
   mutable graph/variant/economic fields fail before enqueue.
3. Native rejects mismatched, expired, tampered or incompatible artifacts,
   overlapping/backdated targets, missing or forged anchored candidate leaves,
   and unauthorized or incomplete data.
4. Deterministic target order, source-bound checksums, idempotent retry,
   cancellation/budgets, paginated results and export verification. The target's
   own local train winner must **not** replace the anchored candidate when they
   disagree.
5. Research-only unit, protocol, Worker contract/fixture, real IPC and exact
   CI SHA/tree checks. Code evidence is not live deployment acceptance.

## Accepted physical evidence — 30 November 2026

The [dated #537 acceptance record](https://github.com/iamaman11/okx/issues/537#issuecomment-7262824101)
confirms that PR #715 was merged into `main`, the exact-tree Research-only
Windows/IPC/architecture/dependency CI passed, and CONTROL installed the
verified Research component without reinstalling or restarting Engine. An
independent Windows check confirmed the existing Engine process identity and
executable digest remained unchanged. The subsequent Cloudflare Edge deployment
and authenticated `diagnostics.explain(view=research,reference=deployment)`
reported matching accepted Edge/Research versions and independent CONTROL
process proof.

The live `graph_grid_anchor_transfer` job reused two completed, SHA-bound
BTC-USDT SPOT GraphGrid v2 jobs (17–22 and 22–27 November 2026, 120 hourly
closed candles each, 36 OOS candles). It preserved the anchor's frozen `q75`
choice, completed, exposed `summary`/`variants`/`export`, and returned the
same job/artifact on idempotent retry. Strict Edge admission rejected an
unknown economic field before enqueue. These are narrow, observed facts, not a
general claim about GraphGrid portability.

**Still unproven:** historical source publication time, prior registration of
the two periods, statistical independence/significance, semantic replay of
each source backtest inside this derived action, prospective performance, and
live trading authority. The accepted export retains `quality=partial` and
`trading_authority=false`. The governing [#537](https://github.com/iamaman11/okx/issues/537)
remains open for its other acceptance criteria.
