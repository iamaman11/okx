# P1-E1 — Research retention acceptance register

Typed contract: [Research retention](../../research-retention.md).
Governing issue: [#537](https://github.com/iamaman11/okx/issues/537).

| Action | Code/PR | Research Ready CI | Windows installed | Edge/live MCP | Physical Engine isolation |
| --- | --- | --- | --- | --- | --- |
| `research.retention` | **PASS** [#729 merged](https://github.com/iamaman11/okx/pull/729) | **PASS** [#46345288747](https://github.com/iamaman11/okx/actions/runs/46345288747) | **PASS** [CONTROL receipt](https://github.com/iamaman11/okx/issues/12#issuecomment-7267726596) | **PASS** [Edge #46345979400](https://github.com/iamaman11/okx/actions/runs/46345979400), [live canary](https://github.com/iamaman11/okx/issues/537#issuecomment-7267782963) | **PASS** independent unchanged Engine process and binary |

| Stage | Status | Required evidence |
| --- | --- | --- |
| CODE / merged PR | **PASS** | [#729](https://github.com/iamaman11/okx/pull/729) squash commit `d5e243c…`, exact tree `64e8b180…`. Strict Native/Edge protocol and immutable legacy results preserved. |
| Windows Research Ready CI | **PASS** | [#46345288747](https://github.com/iamaman11/okx/actions/runs/46345288747): Research 407 passed, 0 failed, 2 ignored; rustfmt, Clippy, IPC, component, Edge and architecture PASS; Engine builds skipped. |
| Windows Research-only install | **PASS** | [CONTROL PASS](https://github.com/iamaman11/okx/issues/12#issuecomment-7267726596) artifact 15343568529, Research PID 19696, SHA `c5f91830…`; no Engine installation observed. |
| Guarded Edge deployment | **PASS** | [#46345979400](https://github.com/iamaman11/okx/actions/runs/46345979400) succeeded on canonical `main`. |
| Authenticated MCP canary | **PASS** | [Full receipt](https://github.com/iamaman11/okx/issues/537#issuecomment-7267782963): real `inspect`, disposable source `pin/unpin`, two SHA-verifying exports, bounded dry-run, typed negative cases. No live destructive GC. |
| Physical Engine isolation | **PASS** | PID 13048, executable path/start/SHA identical before installation, after installation and after canary; no real orders sent. Not a byte-level financial SQLite attestation. |

## Exact canonical and physical proof — PASS, 2026-11-30 UTC

- [PR #729](https://github.com/iamaman11/okx/pull/729) merged as
  `d5e243c9276f4f86bf150cc12a337aaed64a0148`, with canonical
  `main^{tree}=64e8b180db67b61d8fd93e544344db60571adeaa`, identical to
  the accepted Ready head `c843239ba0ebb30954ac9f5450a8fdc4ea6e6125`.
- [Windows Ready #46345288747](https://github.com/iamaman11/okx/actions/runs/46345288747)
  passed all Research-only component checks, including **407 Research tests,
  0 failed, 2 intentionally ignored**, Rustfmt, Clippy, IPC, Edge schema,
  and architecture and dependency audits. Engine release jobs were skipped.
- [CONTROL request](https://github.com/iamaman11/okx/issues/12#issuecomment-7267722108)
  and [PASS response](https://github.com/iamaman11/okx/issues/12#issuecomment-7267726596)
  installed artifact `15343568529`, process PID `19696`, binary SHA-256
  `c5f918304ed94636b361426ace012bc18ab94a67520686ec6a31bc906885d1a6`.
  It reported `agent_lifecycle_changed=false`, `engine_installation=not_observed`.
- [Guarded Edge deploy #46345979400](https://github.com/iamaman11/okx/actions/runs/46345979400)
  succeeded. Authenticated capabilities exposed 7-day retention, 1,024
  pinned jobs, `inspect|pin|unpin|collect`, 1–128 candidate limit, 96 graph
  levels, 65,536 SHA nodes and 8,192 catalog roots, with no trading authority.
- Live read-only inspection of accepted OR job
  `c2096edf5e278f9e4a5484e5481e173f4d1357493baa910d4be442b0ee304683`
  did **not** modify that result. A fresh disposable BTC-USDT source job
  `e5eeb3e7fa44e5c707fd4c119abd52b879628d60f2f8f323a0042e017aba5c3d`
  verified 48 closed one-hour bars. Its immutable source
  `sha256:b7677ba640a2a6c9beb5541dbe007f0f10d451658b83228cecd50ce961af47e8`
  and pages rehashed on both exports. `pin` and repeated pin were durable and
  idempotent (`pinned=true`, no expiry); `unpin` restored the original
  seven-day expiry without changing the result or source ID. Both exports
  correctly reported `historical_publication_verified=false` and `quality=partial`.
- Authenticated `collect(dry_run=true, limit=1|8|128)` reported no expired
  candidates and **zero deletions**. Edge rejected malformed job IDs and
  `limit=129` before native processing. Actual garbage deletion was exercised
  **only on synthetic-aged, disposable Windows CI fixtures**, never on the
  accepted physical data.
- Engine PID `13048`, path `C:\okx\runtime\okx-agent.exe`, start
  `2026-11-29T13:04:10.8018550Z` and SHA-256
  `1afb9370c64d2b2db68fe6aeebddcdfdb55a653e3f52e65ea2420e0750d06031`
  remained identical at independent before/after measurements. Research PID
  and SHA remained stable during live requests. This is **not** a byte-level
  attestation of Engine financial SQLite or proof of real venue fills.

The full [issue #537 acceptance receipt](https://github.com/iamaman11/okx/issues/537#issuecomment-7267782963)
records identifiers, negative cases and scope limits. P1-E1 does **not**
claim disk-byte quota, orphan/source-cache reclamation, production-destructive
GC proof, exact historical venue publication times or live trading authority.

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
