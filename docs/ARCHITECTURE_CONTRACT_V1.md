# Ownership contract — Engine / Research / CONTROL / Edge

The **current normative specification** is [#537](https://github.com/iamaman11/okx/issues/537), with Research operations in [#684](https://github.com/iamaman11/okx/issues/684), independent ownership in [#580](https://github.com/iamaman11/okx/issues/580), and CI in [#599](https://github.com/iamaman11/okx/issues/599). Earlier #448/#449, #398, and [older architecture](history/ARCHITECTURE_CONTRACT_V1-before-398.md) are historical evidence, not competing plans. This page is a source map, not proof of physical acceptance.

**Worker:** OAuth and typed MCP public surface: six non-trade tools plus seven independently annotated `trade.*` operations (13 total), with central persistent governance revisions and one global RiskBook; one native-result projection. Worker neither submits exchange orders nor offers arbitrary RPC/SQL.

**Rust Engine:** independent verified AccountKey (venue/environment/UID) contexts and public/private sources; one TradeService for manual and automatic strategies; protected order execution and reconciliation. An alias, view or changed strategy cannot redirect an intent to another UID. The live product and exact-release acceptance remain tracked in #448/#449; earlier #398 receipts establish only their historical scope.

**SQLite:** one WAL AccountStore writer per verified AccountKey; durable plans/intents/orders/fills/bills/finance/policy/source cursors; indexed, bounded addressable queries. Missing or corrupt SQL is an error, never a new installation trigger. Old v14 history, legacy grants and mode-switch migrations are not supported. Research uses immutable artifacts plus bounded CPU/cache; **indexed SQLite WAL research job metadata (F08) is separate from immutable content-addressed research artifacts**. There is no second finance ledger.

**CONTROL:** verified Windows Agent/Controller/Launcher deployment, lifecycle, autostart, backup and restore. It does not decide trading policy or select an exclusive account profile. GitHub encrypted DATA is for read-only diagnosis only; GitHub issue #12 CONTROL remains the typed lifecycle route. Primary application transport is authenticated generation-bound WSS.

**MCP tools:** `accounts`, `strategies`, `market`, `research`, `portfolio`, `diagnostics` and seven explicit `trade.preview/execute/status/cancel/close/capabilities/preflight` tools. The financial mutation tools have separate risk annotations; never disguise a real trade as a read. Keep finite versioned DTO actions, not a free-form shell/SQL/venue gateway. Extend supported capabilities within existing owners rather than multiplying transports or services. Do not restore legacy begin/finalize/rearm ceremonies as trading prerequisites.

MCP tool annotations describe the **whole public tool**, not every `action`
inside it. The mixed `research` tool includes read-only `capabilities`,
`list`, `status`, `result`, and `retention.inspect` / `collect(dry_run=true)`
alongside mutating actions; its tool-level read-only hint must therefore remain
conservative. Operation-level dispatch and uncertainty classification use the
exact action and retention mode, not that coarse annotation. An invalid
argument is a bounded Edge schema refusal, not proof of a native result; see
[Operation diagnostics](OPERATION_DIAGNOSTICS.md#invalid-mcp-arguments-repair-the-call-not-the-operation).

**Risk and durability:** persistent account access does not grant per-order permission. Central USD10 aggregate Real loss including costs and held modeled risk is global across accounts, instances and restarts; profits never replenish it, and owner-only lowering cannot reset/increase it. Every risk-increasing POST requires fresh UID/account/market/venue evidence, source generation, fees, position mode, central CAS reservation, protection and STOP/UNKNOWN gates. Begin-post commits durably before the single exchange call; UNKNOWN is reconciled by exact intent identity, never reposted. Owner-proven safe exits remain available on pause. Restart preserves SQL, policy and uncertain outcomes without InitializeInstallation/InitializeAccount.

Read [operator contract](chatgpt-operator-contract.md) for actions, [product acceptance](PRODUCT_ACCEPTANCE.md) for CONTROL/test gates, and [status ledger](ROADMAP.md) for dated verified progress. `CODE_PASSED`, `INSTALLED_MATCHED`, `CAPABILITY_PARITY` and Real physical evidence are independent.
