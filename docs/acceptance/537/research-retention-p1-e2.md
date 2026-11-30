# P1-E2 — Research byte-quota / orphan evidence register

Design and limitations: [P1-E2 storage lifecycle](../../research-retention-p1-e2.md).
Governing requirement: [#537](https://github.com/iamaman11/okx/issues/537).
Established P1-E1 proof is independent: [P1-E1 acceptance](research-retention.md).

**Status: PENDING.** A local implementation or passing unit tests alone do
not constitute a merged exact-tree Windows-installed physical PASS.

| Evidence gate | Status | Acceptance condition |
| --- | --- | --- |
| Code and protocol | PENDING | SHA payload quota is enforced for both Research stores; existing retention request DTO remains strict; `retention.collect.storage.orphan_sweep` reads actual persisted startup status while capabilities expose only static schema/discoverability; no new deletion operation, Engine or financial DB dependency. |
| Independent filesystem oracle | PENDING | Byte counts agree with actual disposable SHA files; quota edge cases and crash-orphan reclamation preserve every reachable SHA byte. |
| Windows Research Ready CI | PENDING | Exact accepted commit/tree, Rust Research tests/Clippy/rustfmt, Edge contracts, architecture and dependency checks green. |
| CONTROL Research-only installation and restart | PENDING | Signed exact-tree CONTROL receipt; Research installed/current and restart cleanup observed without updating Engine. |
| Authenticated Edge live regression | PENDING | Static retention capabilities descriptor, actual persisted `collect(dry_run=true).storage.orphan_sweep` status and read-only/export requests are consistent; no destructive production probe. |
| Physical Engine isolation | PENDING | Independent Engine PID, executable path, start and binary SHA unchanged before/after, with explicit financial SQLite proof limitations. |

## Independent test matrix

1. Create disposable evidence JSON and source-cache bytes; compare the
   reported Research SHA-storage byte total with the sum of actual regular file
   lengths. Verify the **8 GiB** default and a small bounded fixture limit.
   Ensure duplicate identical content adds **zero** bytes; stale temporary
   files still count until removed through a safe lifecycle.
2. At one byte below, exactly at, and one byte above the test cap, verify
   atomic publication admission for both `publish_evidence` and
   `publish_source_bytes`. A refusal must not leave a partial final SHA,
   corrupt an existing artifact, delete any accepted result or affect the
   Research catalog; restarting must preserve the same accounting.
3. Test two concurrent publication handles for the same Research root,
   identical/different payloads and a full-capacity condition. Check for
   oversubscription, duplicate counting and path escape/symlink refusal.
4. Publish an evidence result with multiple transitive children, finish and
   pin it, and create an expired terminal job sharing a source and child.
   Verify existing P1-E1 `collect` still retains the pinned job and its
   exact content; `dry_run=true` must not change any file or SQL reference.
5. Reproduce the crash window deterministically: make an expired disposable
   job; retire its catalog root first; leave the SHA bytes on disk; stop
   and reopen Research. The startup scan should reclaim only the now
   unreachable canonical evidence, including unreachable descendants.
   Restart a second time: no further deletion and no changed retained
   catalog root.
6. Put a deliberately unmatched, valid-looking SHA evidence file beside a
   live pinned, shared, or accepted-decision root. Simulate startup; prove
   every reachable child and full export checksum remain bit-for-bit
   identical while only an unreachable file is deleted.
7. Add malformed filenames, directories, symlinks/reparse points, missing
   evidence child, corrupted hash content and over-budget catalog/inventory
   fixtures. Each unsafe case must **refuse/skip all orphan deletion** and
   retain Research startup availability; never follow a link to the
   Engine, user directory, or another repository.
8. Verify `source-cache/*.bin` are counted toward byte capacity but **never
   orphan-deleted** in P1-E2. Verify that public `collect` still accepts only
   bounded expired jobs with dry-run default; no new filesystem-delete
   option is accepted by Edge or Native.
   Verify at most 128 evidence files are removed per startup, even when the
   bounded inventory identifies more unreachable objects.
9. Reopen after exceeding the configured test cap with preexisting data: read and
   export remain available, new byte-consuming publication is refused,
   safe cleanup can reduce occupancy, and repeat publication of identical
   existing bytes remains idempotent. Also verify a deletion failure may
   defer the remainder of the orphan batch without affecting retained roots.
10. Inspect the last startup sweep through `retention.collect.storage.orphan_sweep`:
    `COMPLETED` reflects a bounded attempt and real reclaimed-file count;
    `DEFERRED` includes a typed reason without pretending files were deleted.
    Verify `research.capabilities(section=retention).descriptor.startup_orphan_sweep`
    remains a static schema/readback descriptor, not the current status.
    Source-cache and temporary publication bytes remain counted toward logical
    quota yet are not claimed as reclaimed SHA-orphan evidence.

## Required physical witness — not yet performed

- Record a merged PR, exact commit SHA and its immutable Git tree; the
  accepted Windows Research Ready run and test counts.
- Stage only the accepted Research component through CONTROL; capture
  artifact ID, installed executable SHA, process identity and source tree.
- If a restart fixture is used, keep it entirely within disposable Research
  data. No synthetic time manipulation, forced deletion or orphan-injection
  is permitted on existing accepted live jobs.
- Use authenticated Edge for harmless read-only capability, retained
  status/result and `collect(dry_run=true)` verification; do **not** use
  real production-orphan deletion as a live canary.
- Independently compare Engine process identity (PID, path, start, binary
  SHA) before and after. Unchanged process identity does **not** establish
  byte-for-byte identity of Engine financial SQLite.

The evidence table must be filled with actual PR, CI, CONTROL, Edge and
readback URLs before any PENDING is changed to PASS. A protocol-level
success is not, by itself, installed or physical proof.
