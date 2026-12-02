# Named historical Research — additive acceptance register (#537)

These three actions extend the existing `research` MCP tool. They do not
extend Engine or authorize trading. Preserve previous acceptance registers.

| Action | Code | Draft CI witnesses | Ready CI | Installed | Physical MCP |
| --- | --- | --- | --- | --- | --- |
| `research.named_graph_backtest` | Y | S+F | Pending | — | — |
| `research.named_graph_grid` | Y | S+F | Pending | — | — |
| `research.named_portfolio_backtest` | Y | S+F | Pending | — | — |

Y = source contract. S+F = strict positive/negative schema fixtures and
Worker routing fixtures passed on [draft run 46986878829](https://github.com/iamaman11/okx/actions/runs/46986878829),
HEAD `501b15c7e211ddfc2ac44e3e15de6442df8db7f0`.
That run failed its final evidence-inventory assertion (67 actions versus
the previous 64); it is NOT a successful overall CI or Ready run.
All 474 Research Service tests passed. Actual serialized tools/list pages
were 9,888 / 23,842 / 8,780 bytes for the same 13 tool descriptors.
The three actions add no descriptor or higher transport limit.

## One owner, one execution path

- Named GraphBacktest: SHA-pinned closed SPOT candles, exact function
  revisions and immutable definition snapshot, one existing causal graph
  compiler and next-open replay; counterfactual costs, zero funding assumption.
- Named GraphGrid: the same pinned template, 1–100 variants; override
  authored top-level scalar parameters only, never a function call or an
  expanded generated identifier. Existing common train-only selection and
  frozen holdout evaluation; no selection on OOS.
- Named PortfolioBacktest: two distinct SHA-pinned SPOT ports on the same
  exact time grid and quote currency, shared immutable function snapshot,
  Boolean predicates, cash-backed target weights, one existing Decimal ledger.
- Each uses the existing typed ResearchRequest via Edge and local IPC, the
  Work lane, existing job catalog, retention, cancellation and result views.
  No new queue, executor, financial database or Engine computation.

The catalog binds the named recipe kind and canonical SHA in the same
transaction as the job identity. Result and derived-job admission require
the named recipe and corresponding provenance; removing or replacing it
cannot convert a newly admitted named job into a legacy flat result.
Previously saved legacy jobs retain their existing contract.
Bounded export can reexecute the existing numerical and economic kernels;
a structural hash match is not a full replay or historical publication proof.

## Remaining acceptance

1. Exact candidate GitHub Ready CI, including native IPC/Edge and Worker
   contracts, architecture, dependency closure and owner-specific Windows gates.
2. Prove Research-only build/release isolation; do not weaken the protected
   Cargo closure policy. Draft runs do not establish Ready acceptance.
3. Separately authorized immutable Research/Edge installation; independently
   read back unchanged Engine PID and executable SHA.
4. Authenticated physical named backtest, grid and portfolio submissions;
   verify idempotency, progress, result/export, cancellation, retained replay,
   negative cases, and bounded resource use. No real exchange order.
5. No claims of historical publication availability, statistical significance
   or future returns from counterfactual replay alone.
