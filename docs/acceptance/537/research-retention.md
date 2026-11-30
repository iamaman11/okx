# P1-E1 — Research retention acceptance register

Typed contract: [Research retention](../../research-retention.md).
Governing issue: [#537](https://github.com/iamaman11/okx/issues/537).

| Action | Code/PR | Research Ready CI | Windows installed | Edge/live MCP | Physical Engine isolation |
| --- | --- | --- | --- | --- | --- |
| `research.retention` | **PENDING** | **PENDING** | **PENDING** | **PENDING** | **PENDING** |

| Stage | Status | Required evidence |
| --- | --- | --- |
| CODE / merged PR | **PENDING** | Exact commit/tree with strict native/Edge retention contract, preservation of legacy jobs and immutable results, deterministic concurrency and SHA graph tests. |
| Windows Research Ready CI | **PENDING** | The source-tree-specific 5-minute Research/Edge/IPC/component lane; rustfmt, clippy and all Research tests. Engine release scope unchanged. |
| Windows Research-only install | **PENDING** | CONTROL `deploy_research` receipt on #12 with identical artifact source tree, worker PID/binary hash, no Engine reinstall. |
| Guarded Edge deployment | **PENDING** | Production Edge run built from the merged exact tree and public schema parity. |
| Authenticated MCP canary | **PENDING** | `inspect`, `pin`, `unpin`, `collect(dry_run=true)`, invalid-ID / invalid-quota refusal; independently verified Research-owned side effects only. |
| Physical Engine isolation | **PENDING** | Independent before/after Engine PID/start/executable SHA, no orders or financial SQLite writes. |

## Safe test matrix

1. Start with two immutable SHA-pinned SPOT source datasets and an accepted
   two-instrument portfolio result. Verify `research.result` summary and
   complete semantic Export before any retention operation. Record both
   source artifact IDs, root ID and their descendant evidence hashes.
2. `inspect` the completed retained job and verify state, pin flag, root,
   decision, deadline and quota state against the Research SQLite catalog.
   Restart Research via the standard CONTROL lifecycle and inspect again:
   no volatile pin map or forged new immutable root is allowed.
3. Pin a disposable completed job and inspect it again. Verify that repeated
   pin is idempotent, an unknown/bad ID is refused, a running/failed/expired
   job is not granted a pin, and the 1,024-job cap refuses further pins
   without eviction. Verify an already accepted decision remains protected.
4. Release only a disposable, decision-free pinned job, inspect it, and
   verify that release does **not** itself destroy source files or change
   finished financial replay fields. Repeated release must be stable or
   return a stable typed error; no retry should create a second job.
5. Exercise a dry-run `collect` limited to 1, then 128 candidates. Compare
   the Research catalog's root references and all SHA file digests before
   and after: zero writes/deletions. Refuse `limit=0`, `limit=129`, unknown
   operation types, unrecognized fields, malformed IDs, and paths in place
   of IDs at both Edge and Native admission.
6. Under a **synthetic clock/test fixture**, make only unpinned terminal
   disposable jobs older than seven days; run real bounded collection.
   Assert candidate count and per-candidate CAS retirement. Verify that
   a separately pinned/shared result still exports and reexecutes, and
   shared two-SPOT source data, page chunks, ledger/cash proof and accepted
   decision stay byte-identical. Test corrupted manifests and concurrent
   active admission for fail-closed behavior, not partial deletion.
7. Repeat code-level collection across restart, cancellation and an
   interrupted publication. Ensure cursor/result/status contracts remain
   explicit for expired or missing evidence; no old result is silently
   represented as a successful complete export.

**Physical safety note:** The live production clock must not be advanced,
existing accepted P1-B1 through P1-D1 jobs must not be expired to make
the test easier, and no production data may be deleted for a canary. Actual
garbage removal is proved with disposable synthetic aged fixtures in the
Windows CI tests; the live authenticated `collect` check may remain dry-run
if no naturally eligible disposable evidence exists. Record that limit
honestly instead of marking destructive physical reclamation proven.

## CONTROL handover recipe (after green Ready CI)

Prepare a uniquely identified JSON request and post it as a comment to
canonical issue [#12](https://github.com/iamaman11/okx/issues/12), **only
after verifying** the artifact ID, source tree, CI success and absence of a
duplicate `request_id`:

```json
{
  "schema": "okx.windows.control/v1",
  "request_id": "ctl_p1e1_research_unique_01",
  "operation": {
    "type": "deploy_research",
    "run_id": 0,
    "artifact_id": 0,
    "expected_source_tree": "<exact-40-hex-git-tree>"
  }
}
```

The zero IDs and bracketed tree are **placeholders, never deployable
values**. Confirm CONTROL's exact-tree signed receipt and Research-only
worker installation; deploy Edge only afterward. This register must be
updated with real PR, commit, tree, run IDs, installation receipt, live
request/result identities, negative cases and independent Engine baseline
before any row changes from PENDING to PASS.
