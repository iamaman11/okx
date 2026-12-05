# Multivariate composition (#684)

First native code slice: the existing Strategy Core compiler and causal stream
now accept named, compiler-inferred feature ports for a common decision grid.
Each port is evaluated on its own closed native grid using the existing
CompositionRequest. The same closed-series join projects it into the decision
grid; the same stream executes the combined graph. This introduces no second
mathematical executor, dependency or trading interface.

Current scope: explicit ExactClosed / bounded LastCompleted, dimensionless
Ratio/Coefficient and Boolean/Event projections, strict source names, range,
missing values, cancellation, aggregate work and cells. Event ports cannot
be held as state. Bivariate windows require equal native timeframes and exact
joins so repeated as-of returns never count as independent samples. Cross-asset
prices, quantities and currency conversions require explicit economic identity
contracts; they are rejected rather than inferred from a generic Unit.

The native API receives borrowed closed-bar grids by port name. The source
owner must verify pinned artifact identity and provenance before calling it.
Historical publication time remains unverified. The next part of this same
slice connects typed Research request/preflight, pinned source verification,
durable jobs, result evidence/export/replay and MCP. No public operation or
physical acceptance is claimed by this commit alone.

Second linked slice: Rust Research request, verified pinned source preflight,
post-admission reload, ordinary CPU/memory lease and durable job, typed result
manifest, authenticated row and formula paging, semantic export replay and
retention reachability for every source. The service reuses the existing
8-port admission envelope and 10,000-bar pinned graph limit; the pure core
also enforces aggregate work and cells. The Edge schema/catalogue and final
CI verification are still pending in this same Draft PR.

Public MCP: `research.multivariate_study` is an explicit scoped tool with the
same native request DTO, no caller-controlled action selector. The existing
`research` tool retains status, result, cancel and on-demand discovery. The
separate public descriptor is ordinary MCP, not another runtime or API owner.
The 24 KiB page budget and 512-byte reserve remain unchanged. No duplicate
public multivariate entry or opaque nested graph schema is introduced.
