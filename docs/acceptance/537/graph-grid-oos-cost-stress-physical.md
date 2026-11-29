# GraphGrid frozen-winner OOS cost stress — physical Research/Edge acceptance

Accepted on 2026-11-29 for the additive Research action
`research.graph_grid_oos_cost_stress`. This record is separate from the
historical acceptance evidence and adds no Engine or trading entitlement.

| Gate | Outcome | Bounded observation |
| --- | --- | --- |
| Code and strict MCP schema | PASS | PR #711; source-only request, 52 strict action-contract entries |
| Windows CI | PASS | CI run #5490: Research tests, Clippy/format, IPC, isolated component, Cloudflare MCP, architecture and dependency checks |
| Research-only install | PASS | Windows CONTROL receipt for PR #711: expected component installed; agent lifecycle unchanged; Engine installation not observed |
| Edge deployment | PASS | Cloudflare MCP deploy run #46299640940 |
| Fresh runtime contract | PASS | `okx.mcp.tools/2026-11-29.402`; release tree equals the merged PR tree; no runtime warnings |
| Live OOS result | PASS | Completed immutable derived job; original frozen train-selected `q75`; three inherited adverse cost scenarios; no OOS re-ranking or trading authority |
| Signed scenario pages | PASS | Page 1 + signed page 2 (three rows total), no unexpected continuation |
| Bounded Export | PARTIAL semantic proof | Native reexecution verified **only the selected graph's** baseline and cost scenarios; full original Grid OOS reexecution is explicitly false |
| Idempotency | PASS | Exact retry returned the same existing job and immutable result |
| Negative controls | PASS | Incorrect source result SHA refused before creating a job; altered cursor refused as `INVALID_CURSOR` |
| Engine isolation | PASS | Read-only before/after check found identical agent process identity, start time and executable SHA; no Engine deployment |

The pinned live fixture showed material reductions in counterfactual OOS PnL
under +5 bps fees, +5 bps slippage, and joint +10 bps increments. This is
**sensitivity diagnosis**, not a profitability forecast, historically verified
publication, statistical significance, OOS model selection, or trading advice.

Release references: [PR #711](https://github.com/iamaman11/okx/pull/711),
[Windows CI #5490](https://github.com/iamaman11/okx/actions/runs/46298996299),
[Edge deploy](https://github.com/iamaman11/okx/actions/runs/46299640940).
