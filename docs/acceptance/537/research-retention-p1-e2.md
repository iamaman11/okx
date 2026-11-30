# P1-E2 — Research byte-quota / orphan evidence register

Design and limitations: [P1-E2 storage lifecycle](../../research-retention-p1-e2.md).
Governing requirement: [#537](https://github.com/iamaman11/okx/issues/537).
Established P1-E1 proof is independent: [P1-E1 acceptance](research-retention.md).

**Status: PASS — accepted 2026-11-30 UTC.** [PR #731](https://github.com/iamaman11/okx/pull/731) was squash merged into canonical `main` as `c922da70887ef2cb29db064a45e518a058d2247c`. The `main` Git tree `9c81078ae8c4e277c8ff93966a83d29971c70867` matches the accepted CI release tree. The [sanitized acceptance receipt](https://github.com/iamaman11/okx/issues/537#issuecomment-7268761645) records the independently observed physical gates without republishing private host identifiers.

| Evidence gate | Status | Verified evidence |
| --- | --- | --- |
| Code and protocol | **PASS** | [Merged PR #731](https://github.com/iamaman11/okx/pull/731) and matching immutable Git tree. Byte quota, startup-only reachability-based cleanup, static descriptor and persisted readback are additive to the strict existing retention request schema; no Engine or financial SQLite dependency. |
| Independent filesystem oracle | **PASS** | [Real Windows release canary](https://github.com/iamaman11/okx/pull/731#issuecomment-7268698421) reclaimed two disposable canonical orphan evidence files while preserving the independently checked source-cache bytes and outside sentinel. CI fixtures cover quota boundaries, duplicate SHA, restart, corruption, shared/pinned roots and safe deferral. |
| Windows Research Ready CI | **PASS** | [Exact-head run #46350359489](https://github.com/iamaman11/okx/actions/runs/46350359489): SUCCESS, **420 passed, 0 failed, 2 intentionally ignored**, Research rustfmt/Clippy, IPC/component, Edge contract, architecture and dependency checks. |
| CONTROL Research-only installation and restart | **PASS** | [Typed CONTROL provenance receipt](https://github.com/iamaman11/okx/issues/12#issuecomment-7268722889) accepted the exact-tree artifact and installed the Research worker without an Engine installation or Engine lifecycle change. The isolated release fixture was stopped/restored through CONTROL. |
| Authenticated Edge live regression | **PASS** | [Sanitized witness #537](https://github.com/iamaman11/okx/issues/537#issuecomment-7268761645): capabilities advertise the 8 GiB logical-byte limit and static sweep descriptor; live `collect(dry_run=true)` returned persisted startup sweep status and no collection side effects. Retained result `inspect`, summary and source-verifying export remained readable. No synthetic-orphan injection into live data. |
| Physical Engine isolation | **PASS** | [Sanitized witness #537](https://github.com/iamaman11/okx/issues/537#issuecomment-7268761645): independently measured Engine process identity and executable fingerprint were unchanged before/after the Research-only handover. No byte-level financial SQLite attestation is claimed. |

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

## Completed physical witness — PASS, 2026-11-30 UTC

- [PR #731](https://github.com/iamaman11/okx/pull/731) was squash merged; the final source commit and immutable Git tree match the accepted [Windows Research Ready run](https://github.com/iamaman11/okx/actions/runs/46350359489), not merely a local workspace state.
- The exact release Research executable was exercised on a **disposable isolated Windows storage root**. Startup removed exactly two SHA-valid unreferenced evidence objects. Independent filesystem readback proved a separate source-cache file and an outside sentinel unchanged; the service exited cleanly. See the [physical canary receipt](https://github.com/iamaman11/okx/pull/731#issuecomment-7268698421).
- The [Research-only CONTROL deployment](https://github.com/iamaman11/okx/issues/12#issuecomment-7268722889) accepted the matching CI artifact. The real installed Research reported a completed bounded startup orphan sweep. No synthetic orphan was inserted into the active catalog, and no production-destructive `collect` probe was performed.
- Authenticated Edge MCP read-only calls verified the static retention capability descriptor, actual persisted `collect(dry_run=true).storage.orphan_sweep` readback, result inspection and source-verifying export. The dry-run reported no collection side effects. The [redacted issue #537 receipt](https://github.com/iamaman11/okx/issues/537#issuecomment-7268761645) records the gate without publicly disclosing authenticated request or host identifiers.
- Independent before/after Windows checks confirmed **unchanged Engine process identity and executable fingerprint**. No Engine reinstall, live order or account operation was used.

**Limits preserved:** The 8 GiB quota covers *logical regular-file byte lengths* under Research evidence and source-cache storage. It is not a disk-block, whole-volume, catalog SQLite or log-file quota. Quota boundaries were exercised with smaller deterministic test caps, not by filling an active 8 GiB disk. The startup sweep can delete only proven-unreachable canonical `evidence/*.json` (at most 128 per start); it does **not** auto-reclaim `source-cache/*.bin` or temporary files. The isolated fixture proved actual deletion; the live startup receipt alone is not an independent rehash of every historical artifact. Unchanged Engine process identity does **not** establish byte-for-byte financial SQLite identity.

Public PR/CI/CONTROL and isolated-canary URLs are recorded above; the authenticated Edge and independent host readback are summarized in a **sanitized public acceptance receipt**. Their internal operational identifiers are intentionally not republished.
