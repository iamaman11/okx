# Ownership contract — Engine / Research / CONTROL / Edge

The **current normative specification** is [#537](https://github.com/iamaman11/okx/issues/537), with Research operations in [#684](https://github.com/iamaman11/okx/issues/684), independent ownership in [#580](https://github.com/iamaman11/okx/issues/580), and CI in [#599](https://github.com/iamaman11/okx/issues/599). Earlier #448/#449, #398, and [older architecture](history/ARCHITECTURE_CONTRACT_V1-before-398.md) are historical evidence, not competing plans. This page is a source map, not proof of physical acceptance.

**Worker** exposes six non-trade tools and seven independently annotated `trade.*` operations through OAuth and typed MCP. It persists governance revisions and projects native results. It has no financial ledger, exchange order sender or arbitrary RPC/SQL interface.

**Rust Engine** maintains verified AccountKey (venue/environment/UID) contexts and public/private sources. One TradeService coordinates manual and automatic strategies, protected order execution and reconciliation. An alias, view or changed strategy cannot redirect an intent to another UID. The live product and exact-release acceptance remain tracked in #448/#449. Earlier #398 receipts establish only their historical scope.

**SQLite** holds the native RiskBook and account records in one `finance/finance.sqlite` per installation. A single `UnifiedFinanceHandle` owner runs one connection on the dedicated `okx-finance-sql` thread with WAL and `synchronous=FULL`. Each `ExecutionStore` binds to the same owner with a verified account scope. The 128-slot FIFO serializes financial work across accounts. Indexed, scoped queries cover plans, intents, orders, fills, bills, finance, policy and source cursors. See [admission and timing](OPERATION_DIAGNOSTICS.md#native-finance-admission-and-timing) for queue expiry, commit evidence and recovery. Missing or corrupt SQL is an error, never a new installation trigger. Old v14 history, legacy grants and mode-switch migrations are not supported. Research uses immutable artifacts plus bounded CPU/cache; **indexed SQLite WAL research job metadata (F08) is separate from immutable content-addressed research artifacts**. There is no second finance ledger.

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

**Exchange credentials:** one native protected credential record per verified
account reference, with an explicit venue and environment/region in the typed
payload. Current support is OKX only. A single Read + Trade key (no Withdraw)
feeds the locally observation-restricted client and the original execution
client. Observation rejects every signed mutating POST at the REST client
boundary, while execution retains existing native financial admission. The
private signer does not follow redirects. Both independently authenticated
config observations must still verify exact permissions and account identity.
No credential bytes enter the account catalog, finance SQLite, Edge or Research.
