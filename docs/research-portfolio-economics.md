# Research portfolio economics (#537 / #684)

Native first slice from accepted #800 main: the existing Decimal cash-backed
SPOT ledger now accepts an ordered bounded roster of one to eight assets,
explicit positive decimal quote capital, per-asset lot/minimum notional
and a vector of integer basis-point targets. Aggregate targets cannot exceed
100%. One prior-close NAV determines all intended quantities; next-open
sells precede fee-inclusive simultaneous pro-rata buys. No leverage, borrow,
funding, implicit FX or invented instrument rules. Equity exposes exact
cash, inventory vector, gross exposure, NAV and joint drawdown.

The established two-SPOT research routes project the same generalized kernel,
preserving their accepted replay evidence identity. There is one financial
loop, no new executor, dependency or Engine/CONTROL code. Independent
three-asset numerical oracles cover explicit capital, fills, fees, cash, NAV,
drawdown, common cash shortfall, replay equality, malformed roster/weights
and cancellation. This is native code pending exact CI; not yet a new public
operation. The service must bind distinct same-quote pinned instrument
identities, compatible grids, typed graph/target composition, resource
budget, ordinary jobs, paged evidence, retention/replay/export and strict
MCP. Linear settlement/margin/funding is a separate remaining part of this
same sequential slice and is not supported by this SPOT kernel. No installed
or live acceptance, no trading authority.

Second linked native slice: strict typed BasketStudySpec admits an explicit
quote-currency capital amount, distinct SHA-pinned SPOT instrument roster,
exact native grid, per-asset lot/minimum rules and causal Boolean/Event graph
with bounded true/false allocation. All possible allocations together must
fit the cash-only envelope; maker and funding inputs unsupported by the SPOT
ledger are rejected before execution. The chronological train/holdout split
is fixed in the recipe. CheckedBasketAllocation reuses CheckedCausalCondition
for all ports, reserves combined work, projects one typed allocation per
decision and retains unknown as a hold. Existing pair exposure uses the same
conversion policy. Native tests cover wire admission, numeric source
conditions, future-prefix invariance, missing data and cancellation.
Public action dispatch, SHA-verified materialization and economic replay job
integration, paging/retention/export and MCP remain to be connected.
