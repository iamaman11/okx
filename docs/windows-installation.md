# Windows installation and GitHub updates

One product root, independent owners:

```text
C:\okx\
  control\      immutable Launcher, controller versions, activation/lifecycle state
  runtime\      installed Agent, catalog, account SQL/WAL, research, backups
  maintenance\  migration inventory and previous Scheduler definition
```

`C:\okx\workspace` is an optional developer checkout. It is not created by
installation. Neither installed Agent startup nor artifact verification requires
Git, Cargo, MSVC or this directory. Do not initialize `.git` at `C:\okx`: a
checkout must never contain the product's control or financial data.

## GitHub is the distribution authority

The source owner is `iamaman11/okx`, pinned repository ID `1388071566`.
`.github/workflows/ci.yml` builds all four EXEs (`okx-trading-engine`, `okx-host-controller`,
`okx-host-launcher`, `okx-research-service`) in one Windows bundle and records
their SHA-256, exact source HEAD/tree and Rust version in `manifest.json`.
The existing CONTROL operations deploy Agent, stage/activate controller and
upgrade Launcher from an explicitly identified GitHub run/artifact. **This is
the full Native release path, not the Research-only release format.**

### Native release acceptance after squash merge

The tested Native PR HEAD and the accepted main commit may have different
commit IDs with the same exact Git tree. When main advances through narrowly
allowed Research changes, CONTROL resolves the unique merged same-repository
PR targeting main, verifies the merge commit's tree equals the tested tree,
and checks the complete bounded immutable comparison from that accepted commit
to the observed main tip. Missing or ambiguous provenance, a different tree,
divergence, truncated comparisons and changes outside the existing Research
allowlist fail closed. No archive or binary digest checks are relaxed.

### Research-only component update

The standalone Research artifact is **not** a four-EXE composition and does not
borrow the installed Engine or a pinned Native-base archive. The Research-only
Windows job builds only `okx-research-service.exe` and uploads the raw GitHub
PR `CI` Actions artifact named `okx-research-component-<PR_HEAD_SHA>`, with
exactly these three root files:

- `Cargo.lock`
- `manifest.json` (only `okx.windows.research-component/v3`)
- `okx-research-service.exe`

The strict v3 manifest binds repository ID `1388071566`, exact tested head/tree,
Rust 1.100.0, complete Cargo.lock SHA-256, Research executable SHA-256 and
length, protocol version 1, storage version 1 and the explicit
`ci_status_policy: okx.github.actions.research-ready/v4`. Extra entries, absent files,
unbounded bytes and unknown manifest fields fail closed. **No Agent, Engine,
CONTROL or Launcher executable belongs in this component artifact.**

On a Research-only merge with an identical tested/merged source tree, the
protected `main` CI job rechecks the same accepted Ready PR run attempt,
required job results, immutable raw Actions ZIP digest and source provenance.
It publishes the unchanged bytes under the append-only GitHub release tag
`research-component-<MERGE_SHA>` with exactly
`okx-research-component.zip`, `published-research-origin.json` and
`SHA256SUMS.txt`. An existing tag is never overwritten. This public Release
is immutable distribution/provenance, **not** a deployment or a second build.

`HostControlOperation::DeployResearch {run_id, artifact_id,
expected_source_tree}` authorizes CONTROL to fetch the **raw accepted PR CI
artifact**, not to silently substitute Release ZIP bytes. CONTROL checks the
same-attempt Ready gates, artifact name/digest, exact GitHub tested and current
main trees, three-file format, manifest compatibility and active Controller
identity. It stages the Research executable in the existing content-addressed
Research storage and records the selected image. The separate CONTROL
`StartResearch`/`StopResearch` and Research-owned Edge WSS path own the process
lifecycle; no Engine `ResearchClient`, Engine restart, trading authority or SQL
writer is involved. A deployed image or `StatusResearch` process receipt alone
does not prove a successful authenticated Edge session or completed job replay.

Research-only installation **requires a previously installed, verified
CONTROL + Launcher root** and its matching active Controller version. It does
not install those prerequisites. In particular the virgin-host path is
**NOT_PROVEN**: `scripts/windows-bootstrap-release.ps1` currently recovers
CONTROL from a full Native bundle, while `InstallLauncherRoot`/root migration
requires a valid existing Scheduler policy; on a clean Windows host that task
may be absent. Do not bypass the Scheduler checks, install an unverified EXE,
create a new Engine/account SQL installation, or claim physical S2 acceptance
until a disposable Windows bootstrap and a real installed handoff have passed.

Preserve prior Research scope, job IDs, catalog and artifacts. Verify CONTROL's installed and active Research hashes,
process generation, Windows Job/CPU/RAM limits, authenticated WSS readback,
existing-job status/result, stopped/restarted behavior and a genuine
Research-only forward update **on the exact accepted installed candidate**. A failed
activation must remain stopped with a diagnostic; do not restore or launch an old image.
The artifact and CI controls above establish CODE paths only; physical Windows
and user-facing Edge acceptance remain **NOT_PROVEN**.

### Current Research manifest contract

Owner decision 2026-12-05: do not support backward compatibility. Accept only
the v3 Research component manifest and v4 Ready policy, with all nine current
Research-only CI gates. Old archives remain historical provenance, never
accepted for deployment. The active Research component installed after #789
was produced by the earlier v3 Ready pipeline; its image, source tree and live MCP
readback were confirmed. The installed-pointer schema and storage/protocol
versions are separate contracts, not old archive readers. Historical images are not needed for compatibility. CONTROL inventories and
prunes obsolete Research image directories at startup and after a successful
forward deployment, under the existing pointer lock. It verifies the current
image and each bounded, SHA-named obsolete directory before deletion. The
old worker filename is recognized only for deletion, never for execution.
The obsolete rollback pointer is removed; unknown contents or unsafe links
block cleanup with a diagnostic. Preserve the active image, Research catalog
and all Engine files. Do not remove active images or catalog data by hand.

### Independent installed-owner identity

CONTROL's read-only owner diagnostics v2 projects the verified repository,
run, artifact, source head/tree and image SHA-256 of each installed native
owner. Research's identity comes from the same verified pointer read as its
process status. Different source trees do not invalidate independently
verified CONTROL, Engine or Research images. CONTROL does not certify Edge's
deployed release or session; that requires an authenticated Edge observation.

The separate `release_parity` field is the exact native **finance ReleaseSet**
gate for operations such as initialization and restore. It can be BLOCKED
while the independently verified owners are running. Never use that field
as a general readiness check or relax it to authorize finance mutations.
The Research handoff verifier requires current owner diagnostics and a
matching authenticated Research result producer, not an Engine-owned
Research handshake or equal CONTROL/Engine source trees.

### Read-only CONTROL CI scope

The read-only status projector and bounded log observation live in
`lifecycle_executor/status_readback.rs`. They consume immutable typed facts,
not the Engine lifecycle owner. Exact financial ReleaseSet admission is
separate in `finance_release.rs`; it never reads the diagnostic projection,
Research state or retained logs. The caller still enforces the stopped
Engine / empty Job constraints for financial storage operations.

The new readback module is statically Full. Only an existing modified
readback source (optionally with documentation changes) may request the
existing protected Windows Cargo closure proof for Host-only CI. A changed
protected closure, added/removed source, mixed lifecycle/finance source or
unverified diff cannot narrow the scope. Host-only CI builds Launcher and
CONTROL and runs their contracts. The current Host component v2 is a
candidate, not a financial ReleaseSet. The existing StageControllerUpdate
operation may stage only CONTROL after verifying the first-attempt Ready job
roster, GitHub artifact digest, four exact root files, both executable hashes,
and exact accepted main tree. The Launcher bytes are evidence, not installed
by this route. Activation still uses the existing quiescent handoff. No
Host-only artifact can authorize Engine initialization, restore or deployment.

## Migration from the legacy three-root installation

Run PowerShell 7 from the reviewed source of this change:

```powershell
./scripts/windows-unify-root.ps1          # plan and inventory only
./scripts/windows-unify-root.ps1 -Apply   # maintenance cutover, does not start OKX
```

The script requires all Agent/Control/Launcher processes stopped, real directories
without reparse points, no pending controller handoff/update, and no existing
checkout at the product root. It disables and archives the old scheduled task,
records file lengths and SHA-256, then renames the two legacy directories on the
same volume. SQL, WAL, SHM, backups, hidden files and empty directories are verified
at the destination. Conflicting destinations are never merged or overwritten.
The fixed-map journal lets a repeated invocation finish after a directory rename
without redoing it. Verification failures leave scheduling disabled.

Successful data migration reports `DATA_VERIFIED_AWAITING_GITHUB_INSTALL`.
This is deliberately not `READY`: the old EXEs still target the legacy paths.
Install the GitHub-built unified-root release before restoring scheduling.
Do not create compatibility junctions or run old/new versions concurrently:
their account-lease namespaces differ. Credential Manager records and account
identity remain unchanged. A missing catalog is a recovery blocker, not permission
to initialize a new installation over existing SQL.

The migration receipt proves the bytes moved; it does not prove a successful
installation, OAuth login, connected Engine, restored account identity or trading.
Those need separate readbacks after the accepted GitHub release is installed.

## One-time recovery when CONTROL cannot answer

Use the existing GitHub CONTROL for normal upgrades. If its entrypoint is
missing and Scheduler targets a missing EXE, ChatGPT cannot repair that host
remotely. Perform one bounded local bootstrap, not another permanent service.

1. Review and run scripts/windows-install-preflight.ps1 in PowerShell 7.
   The output shows only root/EXE/Scheduler/process presence; it never reads
   SQL contents or secrets, and it changes nothing.
2. If legacy roots remain, run scripts/windows-unify-root.ps1 first in plan
   mode. Use -Apply only after stopping the installed processes and verifying
   the physical inventory and journal. Preserve existing SQL/WAL/SHM; do not
   initialize another account over it or delete conflicting state.
3. After protected merge to main, and a matching published production recovery
   release from the accepted tree, execute from the reviewed source checkout:

       pwsh -NoProfile -File .\scripts\windows-bootstrap-release.ps1 -MainSha <accepted-40-character-main-sha>

   The script checks the canonical current main, release tag/assets, archive
   SHA-256, bundle manifest, all three binaries and tested source tree. It
   refuses legacy roots, running processes, existing entrypoint, active
   Launcher state and enabled Scheduler. It uses only the existing native
   controller install operation and returns
   CONTROLLER_ENTRYPOINT_RESTORED_NOT_RUNNING.
4. Start C:\okx\control\okx-host-control.exe run as a temporary foreground
   operation on the workstation. Once it responds, use existing typed GitHub
   CONTROL to install the verified launcher/Agent, enable one canonical
   Scheduler task and read back the live PID, hashes and release identity.
5. Deploy the same accepted main tree using the existing main-only
   cloudflare-mcp-deploy.yml and verify OAuth, MCP tools/list, WSS, Windows
   read-only account and research workflows. CI or /health alone is not
   installed/physical acceptance.

### One-time isolated Cloudflare governance for clean native v2

The new native v2 Windows installation uses a new empty account catalog and
one native financial SQLite owner. The Cloudflare Worker routes both runtime
WSS and MCP governance to the distinct named Durable Object
`primary-clean-v2`; the prior `primary` object is **preserved**, neither reset
nor copied. Deploying a Worker to that empty new object leaves tools fail-closed
until a new governance installation is explicitly initialized.

For the first v2 deployment only, dispatch `cloudflare-mcp-deploy.yml` on
`main` with `initialize_clean_v2=true`, the exact installation ID read back
from Windows CONTROL, and `accepted_bundle_sha256` from the verified GitHub
Windows artifact. The protected GitHub environment provides the existing owner
secret; never paste it into dispatch inputs or logs. The workflow first checks
those inputs, builds and deploys exact-main Worker configuration, waits for its
source-tree health evidence, then performs a single owner-authenticated
zero-account initialization and strict readback. A changed body cannot reuse
the idempotency operation; an already initialized or inconsistent DO refuses
replacement. For later deployments, leave `initialize_clean_v2=false` and
require the existing read-only owner inspection to pass.

This cutover is **not** account enrollment, a financial state migration,
authorization to trade, or proof of a fresh WSS session. A clean initial
governance configuration has zero linked accounts, and old real account access
stays confined to the preserved legacy DO. Validate the new native installation
ID, fresh transport, read-only account list and research workflows separately.

These scripts do not authorize exchange POST, reset RiskBook, clear old
campaign spending, or prove REAL readiness. There is no destructive fallback
for unknown or inconsistent host state.

## Acceptance

- `scripts/test-windows-unify-root.ps1`: exact byte/empty-directory preservation,
  tamper/conflict rejection, restart after rename, path and reparse-point guards.
- Rust launcher/controller/GitHub tests: unified root, isolated optional checkout,
  installed Agent runtime working directory, Scheduler policy, commit-tree binding.
- On the workstation: old roots absent; destination inventory equals the journal;
  Scheduler disabled until replacement; no old EXE process running.
- After release install: one fixed task under `control`, verified active version
  and Agent provenance, no checkout required; account catalog matches existing SQL.
- MCP acceptance: OAuth initialize/tools/list, connected runtime diagnostics,
  account read-only state, research run/result/export/reopen. No exchange POST
  belongs to this migration or initial acceptance.

## Native whole-finance maintenance (#510 candidate)

The new Native format has one `runtime/finance/finance.sqlite` for all accounts
and campaigns. A verified release provides `okx-trading-engine --root <runtime-root>
backup-finance` and `restore-finance --snapshot-id finance-<32-lowercase-hex>
--expected-release <accepted-release> --operation-id <unique-operation>`.
These are stopped-Engine maintenance operations, not install/update commands.
The Draft #510 candidate is not permission to run them on an existing host.

Backup requires the existing verified catalog/initialization metadata, no Engine
or financial writer, and a recognized root. It writes one whole-finance snapshot
under `finance-backups`; SQLite backup includes committed WAL. It never copies
credentials or creates account/installation identity. The original DB/WAL bytes
remain unchanged. The archived DB carries a checksummed recovery-history cutoff.

Restore requires the same existing identity/catalog and an ABSENT financial DB;
existing DB, orphan WAL/SHM, unknown files, active writers, invalid manifest,
schema or cohort refuse. It reads the published archive without modifying it,
validates a private staging copy, and never replaces an existing target. An
interrupted staging file remains an explicit blocker. This is not automatic
repair or rollback of a corrupt/current financial database. Restored accounts
remain fenced until the original exchange/storage audit proves the missing
history; ordinary NAV capture alone cannot clear that audit. An archive older
than the supported exchange order-history window can remain unproven.

## Local exchange credential enrollment

An OKX account uses **one** API Key, Secret Key and Passphrase with exactly
Read and Trade permissions (no Withdraw). The configured account must be a
supported OKX subaccount. Link the key to the actual Engine egress IP where
possible. Select the region used by the account registration, not the current
computer location: `global`, `eea`, or `us-au`.

After installing the accepted Engine release containing the v2 credential
contract, run the checked-in
[`scripts/windows-set-account-credentials.ps1`](../scripts/windows-set-account-credentials.ps1)
locally in PowerShell 7 under the same Windows user as the Engine, for example:

```powershell
.\scripts\windows-set-account-credentials.ps1 -CredentialRef okx_real_01 -Region eea
```

The example region is only appropriate for EEA-registered accounts. The script
prompts for the three masked values, supplies the v2 JSON over the existing
Engine stdin command, and returns a reference-only receipt. It writes no
credential file and does not send keys to GitHub, Cloudflare or MCP. Plaintext
necessarily exists briefly in local process memory when encoding/signing;
the Engine uses zeroizing credential types. Use the script directly, never
paste raw secrets into command arguments, a chat or a remote shell request.

Windows Credential Manager holds the protected record
`credentials.iamaman11.okx-agent.account.<credential_ref>`. The existing
Engine account catalog holds only the reference, alias and verified account
identity. Finance SQLite holds financial state, not exchange credentials.
Use distinct references for distinct accounts. The catalog presently accepts
OKX only; adding another venue requires a typed venue adapter and identity
validation, not another secret store.

The v2 payload has `schema: okx.account-credentials/v2`, `venue: okx`,
`environment`, `region`, and one `credentials` object. The former two-key
payload is rejected; re-enter credentials locally under the desired reference
before connecting. Do not copy the unified real trading key into the separate
GitHub ReadOnly attestation environments.

After a successful local storage receipt use the existing MCP `accounts.connect`
with the reference, account alias and explicit account limits. Initial enrollment
does not authorize an order: connect with access disabled; verify signed account
identity, balances, positions, ordinary and protective orders, and governance
readback. Only independently authorized trading uses the existing admission,
reservation, risk, protection and reconciliation protocol. The observation
client rejects all mutating signed POST paths before signing or HTTP delivery;
the documented position-builder analysis POST remains read-only. Independent
observation and execution config receipts remain mandatory even with one key.
