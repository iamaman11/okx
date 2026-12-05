# Hypothesis validation (#684)

First native slice: typed future outcome descriptors outside the causal graph,
a fixed closed-time split, horizon purge, strict complete-horizon observations,
and event/non-event/known-baseline distributions on both train and holdout.
A deterministic stride of one outcome horizon exposes a disjoint-horizon
subsample alongside all decisions. Shared boundary prices and serial
dependence are still possible; no independent-sample or significance claim.

Outcome types: terminal close return, maximum future high/low excursions
relative to the anchor close (including a zero anchor), close-path drawdown
(positive peak-to-trough ratio), first completed-bar level crossing (bars to
observed hit). Right censoring is distinct from missing path, nonfinite,
purged and unconfirmed tail. All required path fields must be present for
a crossing/no-crossing observation. A candle extreme is not evidence of
intrabar ordering or execution. Only the terminal return needs two endpoints.

The pure owner accepts a typed condition roster and independent verified
outcome grid. The next linked code connects checked single/multivariate
condition compilation, total graph/outcome resource accounting, immutable
pinned sources, result/recipe paging/replay and public Research MCP. No
second evaluator, trading model, dependency or new service. Existing
EventStudy and hypothesis summaries share compensated means and type-7
quantiles through one finite-sample primitive; historical EventStudy wire
fields are unchanged. The new native code requires actual CI and is not
a public operation yet.

Second linked slice: native/ multivariate checked condition graph admission,
separate exact-grid SHA-pinned outcome dataset, combined work and existing
memory leases, ordinary durable job, typed result root, authenticated cohort
and observation pages, paged formula export with full semantic replay and
source reachability. Native single-condition execution shares EventStudy's
compiler and stream. No caller-supplied feature values. The public Edge
schema and complete CI remain open in this PR.
