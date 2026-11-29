# Research GraphGrid cost stress — additive action register

This entry extends the historical MCP action inventory without changing its
physical acceptance record. A green code build does not mean installed or
live acceptance. No production identity, local process state, financial
authority or trading permission is part of this entry.

| Action | Code | Strict schema | Installed | Live | Negative |
| --- | --- | --- | --- | --- | --- |
| `research.graph_grid_cost_stress` | Y | S | — | — | S |

The Research-only action references exactly one already completed, SHA-pinned
GraphGrid v2 result and requests 1–4 nonzero adverse scenarios over taker-fee
and slippage assumptions. It creates a separate bounded train-only replay job.
The original train selection, OOS results, maker-fee and funding assumptions
are untouched. Native version, lineage, CPU and resource checks are required;
no new Engine or financial route is introduced.

Only contract, unit and integration tests may be marked PASS here until a
separately verified installation and external on-wire run are observed.
