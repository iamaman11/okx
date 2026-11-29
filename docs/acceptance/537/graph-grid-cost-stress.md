# Research GraphGrid cost stress — additive action register

This entry extends the historical MCP action inventory without changing its
physical acceptance record. A green code build does not mean installed or
live acceptance. No production identity, local process state, financial
authority or trading permission is part of this entry.

| Action | Code | Strict schema | Installed | Live | Negative |
| --- | --- | --- | --- | --- | --- |
| `research.graph_grid_cost_stress` | Y | S | Y | Y | S+L |

The Research-only action references exactly one already completed, SHA-pinned
GraphGrid v2 result and requests 1–4 nonzero adverse scenarios over taker-fee
and slippage assumptions. It creates a separate bounded train-only replay job.
The original train selection, OOS results, maker-fee and funding assumptions
are untouched. Native version, lineage, CPU and resource checks are required;
no new Engine or financial route is introduced.

### 2026-11-29 bounded physical acceptance

- [PR #709](https://github.com/iamaman11/okx/pull/709) merged with the
  exact source tree accepted by [Windows CI #5484](https://github.com/iamaman11/okx/actions/runs/46296329760).
  Native owner tests, Clippy, ten child-process IPC tests, Research component
  packaging, architecture and Worker/MCP checks passed.
- The existing CONTROL installation workflow returned `PASS` for the pinned
  Research component; the separate Edge deployment workflow completed
  successfully. No Engine installation or lifecycle action was requested.
  An independent read-only before/after check confirmed unchanged Engine
  process identity, start time and binary digest. These values are intentionally
  not published in this code-only register.
- One completed, previously pinned two-variant GraphGrid v2 was referenced
  without rewriting its original grid or OOS artifacts. The independent job
  replayed three adverse scenarios: taker fee +5 bps, slippage +5 bps, and
  both +10 bps. The original `q75` train leader remained top-ranked in these
  **specific** counterfactuals. The result contained six train candidate rows.
- Authenticated on-wire `summary`, all three signed `variants` pages and
  `export` readbacks succeeded. The export independently verified native
  **common-train cost-stress replay**; it explicitly did *not* assert that
  original holdout/OOS or historical exchange publication had been reverified.
  A repeated identical job submission returned the existing job/artifact.
- Strict invalid zero-delta input, a mismatched immutable source reference,
  and an invalid result cursor were refused. None of these tests requested
  an order, changed financial state, or touched the Engine.

The observed result is limited to this short pinned fixture and its three
cost scenarios. It does not prove future performance, statistical significance,
all possible graphs or workloads, or long-duration operational stability.
