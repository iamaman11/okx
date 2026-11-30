# P1-E1 — bounded Research retention and SHA dependency safety

Governing acceptance: [#537](https://github.com/iamaman11/okx/issues/537).
Capability scope: [#684](https://github.com/iamaman11/okx/issues/684).
Independent evidence register: [P1-E1 acceptance](acceptance/537/research-retention.md).
Follow-on storage capacity and crash recovery: [P1-E2](research-retention-p1-e2.md)
(requires separate acceptance; P1-E1 status is unchanged).

**Status: P1-E1 CODE / Windows Research Ready CI / Research INSTALLED /
authenticated Edge LIVE / PHYSICAL PASS on 2026-11-30 UTC.** The exact
evidence and limitations are in the [acceptance register](acceptance/537/research-retention.md)
and [issue #537 receipt](https://github.com/iamaman11/okx/issues/537#issuecomment-7267782963).
No P1-B1/C1/C2/C3/D1 accepted status is revised by this document.

## User-visible boundary

Research already persists immutable SHA-256 result and closed-candle source
evidence in its existing Research root, with jobs in
`research-catalog.sqlite`. Its default retention age is **seven days after
job creation**, not seven days after a result was most recently viewed.
Completed jobs holding a decision are automatically pinned; a pinned job
has no expiry until an authorized release. This slice makes retention
explicitly inspectable and bounded through **one new action on the existing
`research` call**, not a separate tool, service, scheduler or database.

No invocation reads accounts, submits real orders, updates Engine/RiskBook,
or accesses the Engine financial SQLite. Existing immutable SHA identities,
results, signed cursors, read-only exports, economic replay and historical
`quality=partial` semantics remain unchanged. Retention is storage lifecycle
management; it does not certify publication times, fills, profitability or
trading authority.

## Strict typed public request

The `research.retention` action has exactly one required `operation` object
whose `type` is drawn from this finite set:

```json
{"action":"retention","operation":{"type":"inspect","job_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}
```

```json
{"action":"retention","operation":{"type":"pin","job_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}
```

```json
{"action":"retention","operation":{"type":"unpin","job_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}
```

```json
{"action":"retention","operation":{"type":"collect","dry_run":true,"limit":32}}
```

The repeated 64-character ID is a **syntactic example only**, not a live
job. Job IDs must refer to actual Research jobs and pass the existing
canonical SHA-derived job identity validation. `limit` is an integer in
**1–128**; omitted `dry_run` means `true`. Unknown `action`, operation types,
fields and malformed IDs are rejected by both typed Native admission and
the strict Edge schema. Raw local paths, arbitrary hashes, timestamps,
relative expiry overrides, SQL fragments, account credentials and order
parameters are never accepted as retention input.

| Operation | Result and invariant |
| --- | --- |
| `inspect` | Read the durable SQLite catalog state of exactly one job: terminal state, immutable result/decision root IDs, pin status and expiry. Missing/expired evidence must stay explicitly missing/expired. No market or filesystem mutation. |
| `pin` | Make an existing, complete and non-expired immutable result a durable retention root, subject to the bounded pinned-job quota. An expired/tombstoned or unfinished job cannot be rescued with a fabricated pin. |
| `unpin` | Release a previously pinned, eligible result without immediately deleting its files. The original seven-day age becomes applicable. Explicit release may cause expiry at the next real collection; decision-bearing retained proof must not be casually unpinned through this public operation. |
| `collect` | Bounded dry-run projection or actual collection of at most `limit` expired **terminal, unpinned** job references. It is not a generic delete or force-expire API. A `dry_run` must leave both SQLite references and evidence bytes untouched. |

The initial policy caps pinned catalog jobs at **1,024**. Exhausting this
quota must fail with a typed Research error before an additional pin can
be committed; it must not silently evict another user's retained result.
The quota covers **job pins**, not total filesystem bytes, and must not be
represented as a proven disk-capacity bound. Existing active-job admission,
CPU/RAM budgets and the **12 KiB MCP response ceiling** remain independent.
Each collection bounds the graph to 96 levels and 65,536 SHA nodes per
reachability set, and refuses deletion if more than 8,192 catalog roots
would need checking. This is a fail-closed work budget, not a promise that
every expired job is always collectible in one call. Explicit collection
returns a typed refusal on budget exhaustion; startup logs the refusal and
defers reclamation without withholding Research service availability.

## Conservative mark-and-sweep

The catalog is the sole authoritative owner of retained roots. A job root
can reference other content-addressed artifacts: paginated trade/equity
streams, source candle chunks, a SHA-pinned BTC/ETH dataset, graph/grid
selection leaves, validation folds, cash-ledger proofs, anchor transfers or
accepted decisions. Multiple jobs may share a single content-addressed
source. Therefore **direct file-age deletion or deleting a root's descendant
when any other retained root reaches it is forbidden**.

Safe collection has four required conditions:

1. Refuse to collect while accepted work is active, or otherwise hold the
   same lifecycle fence through graph inspection, catalog retirement and
   file deletion. The public operation never performs a concurrent
   best-effort deletion against a running publication.
2. Select only terminal unpinned expired candidates through a bounded SQL
   index page; evaluate their transitive SHA graph and exclude descendants
   reachable from **any** other live catalog root (including a pinned
   decision or a shared source).
3. Fail closed on malformed, missing, corrupted or unexpectedly deep/broad
   SHA manifests. This error must preserve the catalog reference, so a
   verified live result never points at a removed artifact. The traversal
   itself must have bounded memory/work.
4. Retire candidate catalog references transactionally with a compare-and-
   swap fence **before** deleting only those verified garbage SHA files.
   A crash after the catalog commit may leave orphan evidence; it must not
   turn into a dangling retained reference. Orphan reclamation, if added,
   needs a separately proven safe inventory and must never infer ownership
   merely from file timestamps.

These requirements deliberately favor harmless leaked files over deleted
source proof. They do not claim complete disk reclamation after every crash;
the canonical Research catalog and sealed SHA result identities take
precedence over reclamation speed. No startup action may inspect or mutate
Engine's financial SQLite.

An export that began reading an **already expired, unpinned** result may
receive a typed missing-evidence error if collection retires that result
concurrently. Pin before the seven-day deadline when repeatable long-running
exports are required. A still-retained, nonexpired or pinned result is not a
collection candidate and its shared SHA witnesses remain protected.

## Shared SHA dependency traversal (P2 follow-on)

The live retention collector and the startup-only orphan sweep use one
Research-owned SHA traversal with the same typed manifest dependencies.
Each visited evidence object is decoded and its known typed references
validated even when it was first discovered through an unfamiliar nested
field. The two callers retain deliberately different deletion authority:

- A live `collect` builds its **candidate garbage** from the known typed
  dependencies of expired, terminal, unpinned jobs. Before deleting any
  candidate, it protects the union of typed dependencies **and existing
  canonical evidence SHA links anywhere in the JSON** of every surviving
  root, including pinned jobs and roots shared with retiring jobs. A new
  legacy/future field must not make a still-retained SHA descendant eligible
  for collection merely because the current typed graph does not name it.
- Startup orphan reconciliation has no concurrent publisher. It follows both
  known typed dependencies and existing canonical SHA evidence links from
  **all** surviving catalog roots before comparing against the complete
  bounded evidence inventory. It never deletes source-cache binaries or
  catalog rows. Unrecognized strings and hashes without an existing regular
  evidence object are not arbitrary filesystem links.

Both paths fail closed if a mandatory typed child is absent or corrupt,
any canonical evidence link is unsafe, or their bounded proof is incomplete.
The live collector keeps its 8,192-root, 65,536-node and 96-level limits.
Both its retained-root protection pass and startup cap the generic nested-JSON
scan at 1,048,576 values and verified evidence reads at 64 MiB. Startup also
caps the evidence inventory at 8,192 files and removals at 128. Exceeding any
bound authorizes **no speculative deletion**. This is an implementation
simplification and stronger retained-root safety proof, not another database, a public repair
command or a new permission to issue trading operations. P1-E2's previously
accepted physical evidence remains scoped to its original release; the P2
change requires its own code/CI and deployment evidence.

## Acceptance is evidence, not a status label

CODE acceptance requires Rust protocol negative tests, SQLite migration and
restart/retry tests, exact pin quota and unpin behavior, a numerical shared-
source dependency oracle, corrupt/forged SHA refusal, graph traversal
bounds, old export parity and Edge schema/fixture tests. The independent
oracle must prove that a still-live job's result, both SPOT source datasets
and all candle-page/trade/equity descendants survive collection of another
job using overlapping evidence. Dry-run byte identity and actual expired
retirement need separate assertions.

Deployment was staged: merged exact-tree Windows Research Ready CI,
CONTROL's Research-only artifact installation, guarded Edge deployment,
authenticated live `inspect`, `pin`, `unpin` and **dry-run** reads, with
destructive `collect` proved on **disposable, synthetic-aged test evidence only**.
An independent Windows process check must record Engine PID, startup time
and binary SHA before/after; unchanged process identity is not a full
financial-SQLite byte-for-byte attestation. The physical PASS is scoped to
the readbacks and negative cases explicitly recorded in the linked register,
not to production-destructive GC, venue fills or filesystem-wide inventory.
