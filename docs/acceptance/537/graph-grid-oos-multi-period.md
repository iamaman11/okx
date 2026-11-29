# GraphGrid OOS multi-period robustness — additive action register

This action extends only the Research-only strict MCP catalog. Code and CI
checks are independent from Windows installation and live Edge acceptance.

| Action | Code | Strict schema | Installed | Live | Negative |
| --- | --- | --- | --- | --- | --- |
| `research.graph_grid_oos_multi_period_robustness` | [PR #714](https://github.com/iamaman11/okx/pull/714) merged | [Ready CI #5498](https://github.com/iamaman11/okx/actions/runs/46304774204) PASS | Research-only CONTROL acceptance recorded in [#12](https://github.com/iamaman11/okx/issues/12#issuecomment-7261945072) | Two non-overlapping historical periods accepted; see [#537](https://github.com/iamaman11/okx/issues/537#issuecomment-7262115434) | Protocol, lineage, replay boundaries, pagination and idempotency in #714 CI |

Input is exactly `{idempotency_key, sources:[{job_id,result_id},...]}` with
2–8 distinct, completed, immutable GraphGrid OOS temporal-attribution roots.
The native Research owner checks source provenance, common instrument and
economics, chronological non-overlap, fixed winner identity and immutable cost
scenarios. Callers cannot supply graph, weights, tuned OOS periods, scenarios,
data source, ranking or trading instructions.

Period returns are descriptive and equal-period aggregates are **not** a
continuously compounded portfolio. Source-independent historical publication,
statistical independence/significance, global pre-OOS strategy locking and
Engine/trading authority are not claimed.

The live acceptance is **counterfactual historical analysis**, not verified
historical order execution or evidence of future profitability. The new
`graph_grid_anchor_transfer` action is a separate prospective Research-only
slice and does not retroactively upgrade any multi-period verification flag.
