# #537 native named series functions

This Strategy Core slice adds `named_series::compile_named_composition` on
base `3cdce44ff0bbd2581731c273f99406af146f1e36`. Callers supply a bounded,
read-only `FunctionSnapshot` with the exact definition content behind each
name and revision. Calls select a key explicitly. Retaining the snapshot
pins that definition content for reuse in the native API. Independently
constructed snapshots can associate different content with the same key.

A function has positional series arguments with declared `Unit`s, a body
with local bindings, and one typed output. Source series enter through
explicit arguments. Expansion resolves references in declaration order,
assigns deterministic, collision-free step names and passes an ordinary v1
request to `CheckedComposition::compile`. The native projection map preserves
caller names when several projections refer to the same compiled step.
Functions may return a formal argument directly. A raw-source alias can feed
another node, and final projections require a compiled step under v1.

Snapshot construction checks every definition's identifiers and lexical
references. Expansion checks exact versions, recursion, and signature units
for all calls in the request, including calls whose outputs are unprojected.
Argument and output checks use inferred step units and shared source metadata.
The bounds are 32 snapshot definitions, 32 nodes per definition or request,
16 arguments per function, eight active calls, 64 call occurrences, and 32
expanded steps. The existing compiler applies its own graph depth, causality,
projection, and work limits. Batch and stream use the existing checked graph.

Native regression coverage includes exact revisions, signature checks for
unused arguments and alias outputs, lexical isolation, independent expansion
limits, and flat versus expanded batch and stream parity through warm-up.
Local formatting passed. The locked test and Clippy runs stopped before
compilation because the workspace cache lacked `curve25519-dalek 5.1.0` and
the registry was unreachable.

This is a native implementation status record. Research and MCP integration,
persistent immutable identity and replay provenance, and a trace that links
expanded steps to exact function definitions remain separate work. Installed
Research and authenticated MCP acceptance remain pending for this capability.
