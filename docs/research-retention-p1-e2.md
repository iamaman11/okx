# P1-E2 — Research SHA storage capacity and crash-orphan reclamation

Parent architecture and already accepted P1-E1 contract: [Research retention](research-retention.md).
Governing feature plan: [#537](https://github.com/iamaman11/okx/issues/537).
Physical evidence register: [P1-E2 acceptance](acceptance/537/research-retention-p1-e2.md).

**Status: ACCEPTED — merged and physically validated, 2026-11-30 UTC.**
The [sanitized P1-E2 acceptance summary](https://github.com/iamaman11/okx/issues/537#issuecomment-7268761645) records the canonical code, Windows Research-only installation, live Edge readback, isolated release canary and unchanged Engine identity. P1-E1's existing `inspect | pin | unpin | collect` request schema remains unchanged.

## One Research owner, two responsibilities

Research maintains its existing SQLite job catalog and immutable SHA-256
content-addressed files under its **existing** Research root. P1-E2 adds no
service, database, scheduler, account access, trading authority or Engine
dependency. The following mechanisms have deliberately different roles:

| Mechanism | Scope | Safety rule |
| --- | --- | --- |
| Byte capacity | `evidence/*.json` and `source-cache/*.bin` SHA payload files | New bytes cannot exceed the configured Research capacity; identical already-existing SHA content remains reusable. |
| P1-E1 `collect` | Expired, terminal, unpinned SQLite job roots | Bounded live operation; dry-run by default; compare-and-swap retires catalog links before deleting proven-unreachable descendants. |
| P1-E2 orphan sweep | Unreferenced SHA `evidence/*.json` left by interrupted publication or a crash between catalog retirement and file deletion | Runs synchronously during Research startup, before the service begins handling requests. Never relies on file age alone. |

The Research SHA-storage capacity is **8 GiB** in the normal service; a
smaller limit can be supplied to the storage owner for deterministic tests.
There is no new MCP request field to change this limit. It counts byte lengths
of **all regular files** in the Research-owned `evidence` and `source-cache`
directories, including stranded temporary publication files; this is **not** a
quota for the complete disk, filesystem allocation blocks, SQLite catalog,
Research logs, CONTROL or Engine. The accounting and error receipt must name
this scope precisely. A completed SHA write must be reserved and checked
against the cap before adding new payload bytes. Re-publishing identical
bytes under an already existing content address must remain idempotent,
including when the store is full. A failed admission may not evict another
file, truncate an existing SHA, or rewrite a catalog root.

A Research root which already contains more bytes than the cap (for example,
after migrating an older installation) remains readable and eligible for
safe deletion. Additional byte-consuming publication is refused with a
typed storage error until usage falls below capacity. Unknown or corrupt
filesystem entries must not be silently counted as free storage. Quota
failure is a Research storage condition, **not** an indication that a strategy
or market computation is invalid.

## Orphans: startup-only mark-and-sweep

P1-E1 intentionally retires catalog references **before** removing SHA
files. A process crash in the gap can leave valid orphan bytes. P1-E2
recovers those bytes only after an exclusive Research catalog/root lease
has been acquired and **before** a new request or job can publish another
artifact. The startup-only boundary matters: during ordinary operation an
artifact may be published before its job's SQLite root is committed, so a
live orphan deletion based only on a catalog snapshot would be unsafe.

The startup sweep:

1. Enumerates only regular, top-level files whose names are canonical
   lowercase 64-hex SHA-256 plus `.json` in Research's `evidence` directory.
   Symlinks, reparse points, nested paths, unknown names and temporary
   publication files cannot be deleted on the basis of a name match.
2. Reads **all** surviving job artifact and decision roots from the existing
   Research SQLite catalog, including pinned and shared roots, and traverses
   their transitive content-addressed dependencies. Accepted decisions and
   published data from another job protect their entire reachable graph.
3. Refuses any deletion if the graph, inventory, metadata, root count or
   work bounds cannot be established reliably. Missing/corrupt descendants,
   forged identities and unexpected breadth/depth are hard refusals.
4. Deletes only individually validated evidence SHA files that are absent
   from the complete reachable set. On a crash while deleting, repeating
   startup must be idempotent. A filesystem deletion error may stop a batch
   partway through; its remaining orphans are retried on a future startup,
   while already deleted unreferenced files are not restored. Read-only
   source provenance remains intact.

The search is bounded to **8,192 evidence inventory entries**, **8,192
catalog roots**, **65,536 graph nodes**, **96 graph levels**, and at most
**128 orphan evidence-file deletions per startup**. Remaining orphans can
be reconsidered on later clean restarts; no unbounded background sweeper is
introduced. Exceeding
the budget causes a visible typed diagnostic and safe deferral, not an
unbounded scan or a blind best-effort deletion. Research startup remains
available if cleanup is refused; no catalog link is retired by the orphan
sweep. This feature does **not** collect `source-cache/*.bin` or claim a
complete byte recovery guarantee for all kinds of temporary files.

The public `research.retention` request schema is unchanged. Specifically,
`collect(dry_run=false)` is **not** authorization to delete catalog-unowned
files while the service is live. It continues to collect only P1-E1 expired
catalog candidates. There is no raw-path, raw-SHA, arbitrary-age or force
deletion endpoint.

## Observable, testable failures

Capacity and cleanup must have distinct owner-scoped diagnostics:

- A typed `RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED` refusal identifies used,
  additional and maximum bytes for the Research SHA-storage cap. No
  financial SQLite, Engine process or live trading command is involved.
- A malformed/unsafe evidence inventory, filesystem error, unreachable or
  corrupt retained root, or traversal budget breach leaves files untouched.
- The internal read-only `storage_stats()` reports `used_bytes`, `max_bytes`,
  `evidence_files` and `source_files` (with temporary regular files counted).
  The existing public `retention.collect` response adds an informational
  `storage` field containing those numbers, in both dry-run and actual
  collection. This is an additive response field, not a new operation or
  request parameter. Neither response discloses local absolute paths,
  tokens or user secrets.
- The existing `retention.collect` response includes the actual persisted
  `storage.orphan_sweep` startup status: `COMPLETED` or `DEFERRED`, a
  reclaimed-file count and an explanatory reason on deferral. This is a
  **readback of the last bounded startup attempt**, not an endpoint to start
  collection. `COMPLETED` must not imply source-cache or temporary-file
  recovery, nor promise zero remaining orphans after the 128-file cap.
  `research.capabilities(section=retention).descriptor.startup_orphan_sweep`
  describes the supported schema, readback location, status values and scope;
  it is **static discoverability metadata**, not the current startup status.
- A structured startup log reports the actual number of reclaimed files;
  refusal emits a warning. A logged or returned deferral must never be
  described as successful reclamation.

## Scope and honest limits

This slice is a conservative storage-lifecycle improvement. It is **not**
whole-volume disk enforcement, a durable aggregate byte reservation service,
backpressure for arbitrary external writers, a source-cache ownership
protocol, a general repair command, or proof that production can safely
delete any particular user's historic result. Proof must be against
synthetic disposable orphans and independently checked retained roots.

These acceptance steps are now **PASS**: exact-tree [Windows Research Ready CI](https://github.com/iamaman11/okx/actions/runs/46350359489), a [Research-only CONTROL installation](https://github.com/iamaman11/okx/issues/12#issuecomment-7268722889), [isolated release-executable file-byte witness](https://github.com/iamaman11/okx/pull/731#issuecomment-7268698421), authenticated Edge read-only regression and independent unchanged Engine identity. See the [acceptance register](acceptance/537/research-retention-p1-e2.md) for public evidence and explicit limits. The tests do not establish byte-for-byte identity of the Engine financial SQLite database.
