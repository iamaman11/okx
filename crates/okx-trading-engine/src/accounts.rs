//! Verified account resources in the existing Engine. Catalog writes are
//! immutable, atomic publications; access/limits remain exclusively in governance.
use crate::{
    AgentError, AgentResult,
    account_bootstrap::AccountBootstrapper,
    account_catalog_store,
    execution_runtime::ExecutionRuntime,
    okx_credentials::{NamedAccountCredentials, load_native_account_credentials},
};
use okx_api::{AccountApi, Credentials, OkxEnvironment, OkxRestClient, RateBudget};
use okx_ipc_contracts::accounts::{
    AccountCatalog, AccountKey, Environment, VerifiedAccountConfig, valid_reference,
};
use okx_market_runtime::{LiveWsConnector, PrivateWsCoordinator, PrivateWsHandle, WsConnector};
use okx_trade_execution::account_worker::UnifiedFinanceHandle;
#[cfg(test)]
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use std::str::FromStr;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use tokio::{
    sync::{RwLock, Semaphore, watch},
    task::JoinHandle,
};

#[derive(Clone, Default, serde::Serialize)]
pub struct SourceCaptureHealth {
    pub last_attempt_ms: Option<i64>,
    pub last_success_ms: Option<i64>,
    pub last_failure_ms: Option<i64>,
    pub reason_code: Option<String>,
    /// Duration of the last completed capture, not a substitute for venue freshness.
    pub last_capture_duration_ms: Option<u64>,
    /// Source's ORIGINAL observation age when verified data was published.
    pub last_snapshot_age_at_publish_ms: Option<i64>,
    /// SQL cursor read and authenticated balance/positions/orders.
    pub last_observer_and_cursors_ms: Option<u64>,
    /// All five source-history fetches and durable cursor ingests.
    pub last_history_and_ingest_ms: Option<u64>,
    /// Account NAV, strategy attribution, and coverage reconciliation.
    pub last_nav_reconciliation_ms: Option<u64>,
    /// Queue wait for the same completed NAV job; excludes SQL execution.
    pub last_nav_sql_queue_wait_ms: Option<u64>,
    /// Actual execution of the same completed NAV job; excludes queue wait.
    pub last_nav_sql_owner_ms: Option<u64>,
    /// Account-local volatile 30-minute evidence; never written to SQLite.
    #[serde(skip)]
    pub(crate) finance_window: crate::finance_window::FinanceWindow,
}

fn snapshot_age_at_publish_ms(source_received_at: &str, published_at_ms: i64) -> Option<i64> {
    let observed_ms = jiff::Timestamp::from_str(source_received_at)
        .ok()?
        .as_millisecond();
    published_at_ms.checked_sub(observed_ms)
}

pub struct AccountResources {
    pub configuration: VerifiedAccountConfig,
    pub observer: AccountBootstrapper,
    pub private_ws: PrivateWsHandle,
    pub execution: Arc<ExecutionRuntime>,
    pub latest_snapshot: RwLock<Option<okx_observation::AccountSnapshot>>,
    pub source_capture_health: RwLock<SourceCaptureHealth>,
    pub(crate) finance_trace: Arc<crate::finance_trace::FinanceTrace>,
    pub(crate) protection_operation_trace: crate::diagnostics::ProtectionOperationTrace,
    pub(crate) terminal_release_trace: crate::trade_service::TerminalReleaseTrace,
    next_finance_cycle: AtomicU64,
    /// Bounded account-local mutation capacity. Never held by reads/analytics.
    pub mutation_capacity: Semaphore,
    /// One risk-increasing admission planner per account. Cancellation,
    /// protective recovery and close do NOT share this gate.
    pub new_risk_admission: Semaphore,
    /// Coalesce existing-intent replays of Execute, Close and Replace.
    /// Explicit trade.status, protection, new Close and emergency actions
    /// never acquire this permit. Financial owners stay unchanged.
    pub execute_replay_reconciliation: Semaphore,
    source_shutdown: watch::Sender<bool>,
    verified_source_generation: AtomicU64,
    _identity_lease: File,
    source_tasks: Mutex<Vec<JoinHandle<()>>>,
    // TEST-ONLY: deterministic read-scheduling barrier. Holding the write
    // lease prevents the NEXT periodic source cycle while a public
    // TradeService request is under test. It does not alter real rate
    // policy, SQL state, freshness or a live production build.
    #[cfg(test)]
    pub(crate) recorded_capture_gate: tokio::sync::RwLock<()>,
    // Tests wait on the original successful source turn, not SQL polling.
    // The event never certifies readiness or changes production scheduling.
    #[cfg(test)]
    pub(crate) recorded_capture_completed: watch::Sender<u64>,
}

impl Drop for AccountResources {
    fn drop(&mut self) {
        let _ = self.source_shutdown.send(true);
    }
}

/// One verified account bootstrap, regardless of who delivers HTTP/WS bytes.
pub(crate) struct PreparedAccountClients {
    environment: OkxEnvironment,
    observer: OkxRestClient,
    executor: OkxRestClient,
    observer_login: Credentials,
    ws_connector: Arc<dyn WsConnector>,
}

impl PreparedAccountClients {
    fn live(credentials: NamedAccountCredentials, budget: RateBudget) -> AgentResult<Self> {
        let observer = OkxRestClient::with_rate_budget(
            credentials.environment,
            credentials.observer.clone(),
            budget.clone(),
        )?;
        let executor =
            OkxRestClient::with_rate_budget(credentials.environment, credentials.executor, budget)?;
        Ok(Self {
            environment: credentials.environment,
            observer,
            executor,
            observer_login: credentials.observer,
            ws_connector: Arc::new(LiveWsConnector),
        })
    }
}

/// A production installation cannot open a legacy per-account SQL registry.
/// An obsolete per-account constructor cannot be used:
///
/// ```compile_fail,E0599
/// let _ = okx_trading_engine::accounts::AccountRuntimeRegistry::open;
/// ```
pub struct AccountRuntimeRegistry {
    root: PathBuf,
    installation_id: String,
    routes: RwLock<BTreeMap<String, Arc<AccountResources>>>,
    configurations: RwLock<BTreeMap<String, VerifiedAccountConfig>>,
    failures: RwLock<BTreeMap<String, String>>,
    /// Only catalog publication is serialized. Verification/HTTP never hold it.
    catalog_write: tokio::sync::Mutex<()>,
    rate_budget: RateBudget,
    /// An opened stopped finance import has ZERO account-local writers.
    /// No connect/recovery source task or venue POST can start in this mode.
    native_stopped_finance: bool,
    native_finance_owner: UnifiedFinanceHandle,
}

fn invalid() -> AgentError {
    AgentError::FinancialCaptureTask("ACCOUNT_CATALOG_INVALID".into())
}
pub(crate) fn key_hash(key: &AccountKey) -> String {
    format!("{:x}", Sha256::digest(key.wire().as_bytes()))
}

/// Create an installation once while the Engine is stopped. Normal startup
/// calls open(), which never creates a catalog or account database.
pub fn initialize_installation(root: &Path, installation_id: &str) -> AgentResult<()> {
    if !okx_ipc_contracts::accounts::valid_installation(installation_id) {
        return Err(invalid());
    }
    account_catalog_store::initialize(root, installation_id)?;
    Ok(())
}

impl AccountRuntimeRegistry {
    /// Actual Engine startup path for the original unified finance import.
    /// The ONE finance.sqlite writer is opened before any account resources,
    /// and NO venue observer/executor is created. The
    /// account-catalog roster is independent of the immutable SQL manifest;
    /// both must match. One campaign only until native multi-campaign
    /// routing is implemented; never infer other campaigns away.
    pub async fn open_stopped_finance(
        root: &Path,
        rate_budget: RateBudget,
        campaign: &str,
    ) -> AgentResult<(Self, UnifiedFinanceHandle)> {
        if campaign.is_empty() {
            return Err(AgentError::FinancialCaptureTask(
                "FINANCE_EXPECTED_CAMPAIGN_REQUIRED".into(),
            ));
        }
        let catalog = account_catalog_store::load(root)?;
        if catalog.accounts.is_empty()
            || catalog
                .accounts
                .iter()
                .any(|c| c.account_key.environment != Environment::Real)
        {
            return Err(AgentError::FinancialCaptureTask(
                "FINANCE_STOPPED_CATALOG_COHORT_INVALID".into(),
            ));
        }
        let roster = catalog
            .accounts
            .iter()
            .map(|c| c.account_key.wire())
            .collect::<Vec<_>>();
        let owner = UnifiedFinanceHandle::open_stopped_import(
            root.canonicalize()?,
            catalog.installation_id.clone(),
            roster,
            vec![campaign.to_owned()],
        )
        .await?;
        if owner.inventory().await?.state != "OFFLINE_NOT_AUTHORIZED" {
            return Err(AgentError::FinancialCaptureTask(
                "FINANCE_STOPPED_MANIFEST_INVALID".into(),
            ));
        }
        let registry = Self {
            root: root.to_path_buf(),
            installation_id: catalog.installation_id,
            routes: RwLock::new(BTreeMap::new()),
            configurations: RwLock::new(
                catalog
                    .accounts
                    .into_iter()
                    .map(|c| (c.account_key.wire(), c))
                    .collect(),
            ),
            failures: RwLock::new(BTreeMap::new()),
            catalog_write: tokio::sync::Mutex::new(()),
            rate_budget,
            native_stopped_finance: true,
            native_finance_owner: owner.clone(),
        };
        Ok((registry, owner))
    }

    /// One new Native Engine composition, without a legacy import/fallback.
    /// Verified account bootstrap must pass before private clients are loaded.
    pub async fn open_native_finance(
        root: &Path,
        rate_budget: RateBudget,
        campaign: &str,
    ) -> AgentResult<(Self, UnifiedFinanceHandle)> {
        let (registry, owner) = Self::open_native_catalog(root, rate_budget, campaign).await?;
        for config in registry.list().await {
            let credentials = load_native_account_credentials(&config.credential_ref)?;
            let resources = registry
                .open_resources(config.clone(), credentials, false)
                .await?;
            registry
                .routes
                .write()
                .await
                .insert(config.account_key.wire(), resources);
        }
        Ok((registry, owner))
    }

    /// Same startup composition for production and recorded-client tests.
    /// Loading a verified local installation permits observation/connection,
    /// never Reserve/BeginPost; those retain their independent policy gate.
    async fn open_native_catalog(
        root: &Path,
        rate_budget: RateBudget,
        campaign: &str,
    ) -> AgentResult<(Self, UnifiedFinanceHandle)> {
        let catalog = account_catalog_store::load(root)?;
        let owner = UnifiedFinanceHandle::open_native(
            root.canonicalize()?,
            catalog.installation_id.clone(),
        )
        .await?;
        Self::compose_native_catalog(root, rate_budget, campaign, catalog, owner).await
    }

    // Compose only an already initialized or reopened original SQL owner.
    // Both paths retain the same catalog, campaign and later policy gates.
    async fn compose_native_catalog(
        root: &Path,
        rate_budget: RateBudget,
        campaign: &str,
        catalog: AccountCatalog,
        owner: UnifiedFinanceHandle,
    ) -> AgentResult<(Self, UnifiedFinanceHandle)> {
        if owner.installation_id() != catalog.installation_id {
            return Err(AgentError::FinancialCaptureTask(
                "FINANCE_CATALOG_INSTALLATION_MISMATCH".into(),
            ));
        }
        if !campaign.is_empty()
            && let Some(configured) = owner
                .configured_campaign(Instant::now() + std::time::Duration::from_secs(2))
                .await?
            && configured != campaign
        {
            return Err(AgentError::FinancialCaptureTask(
                "FINANCE_CAMPAIGN_IDENTITY_MISMATCH".into(),
            ));
        }
        let registry = Self {
            root: root.to_path_buf(),
            installation_id: catalog.installation_id,
            routes: RwLock::new(BTreeMap::new()),
            configurations: RwLock::new(
                catalog
                    .accounts
                    .into_iter()
                    .map(|c| (c.account_key.wire(), c))
                    .collect(),
            ),
            failures: RwLock::new(BTreeMap::new()),
            catalog_write: tokio::sync::Mutex::new(()),
            rate_budget,
            native_stopped_finance: false,
            native_finance_owner: owner.clone(),
        };
        Ok((registry, owner))
    }

    pub fn installation_id(&self) -> &str {
        &self.installation_id
    }
    pub async fn list(&self) -> Vec<VerifiedAccountConfig> {
        self.configurations.read().await.values().cloned().collect()
    }
    pub async fn resolve(&self, account: &str) -> Option<Arc<AccountResources>> {
        let key = self
            .configurations
            .read()
            .await
            .values()
            .find(|c| c.alias == account || c.account_key.wire() == account)
            .map(|c| c.account_key.wire())?;
        self.routes.read().await.get(&key).cloned()
    }
    pub async fn failures(&self) -> BTreeMap<String, String> {
        self.failures.read().await.clone()
    }

    pub async fn connect(
        &self,
        credential_ref: &str,
        alias: &str,
        operation_id: &str,
        request_digest: &str,
    ) -> AgentResult<VerifiedAccountConfig> {
        if self.native_stopped_finance {
            return Err(AgentError::FinancialCaptureTask(
                "FINANCE_STOPPED_ACCOUNT_CONNECTION_DISABLED".into(),
            ));
        }
        if !valid_reference(credential_ref)
            || request_digest.len() != 64
            || !request_digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !valid_reference(alias)
            || !(8..=128).contains(&operation_id.len())
            || !operation_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(invalid());
        }
        let configurations = self.configurations.read().await;
        if let Some(existing) = configurations
            .values()
            .find(|c| c.connect_operation_id == operation_id)
        {
            if existing.alias != alias
                || existing.credential_ref != credential_ref
                || existing.configuration_digest != request_digest
            {
                return Err(AgentError::FinancialCaptureTask(
                    "IDEMPOTENCY_CONFLICT".into(),
                ));
            }
            return Ok(existing.clone());
        }
        if configurations
            .values()
            .any(|c| c.alias == alias || c.credential_ref == credential_ref)
        {
            return Err(AgentError::FinancialCaptureTask(
                "ACCOUNT_ALREADY_CONNECTED".into(),
            ));
        }
        drop(configurations);
        let credentials = load_native_account_credentials(credential_ref)?;
        let uid = verify_credentials(&credentials, self.rate_budget.clone()).await?;
        let key = AccountKey {
            venue: "okx".into(),
            environment: if credentials.environment.demo {
                Environment::Demo
            } else {
                Environment::Real
            },
            verified_uid: uid,
        };
        if self.configurations.read().await.contains_key(&key.wire()) {
            return Err(AgentError::FinancialCaptureTask(
                "ACCOUNT_ALREADY_CONNECTED".into(),
            ));
        }
        let configuration = VerifiedAccountConfig {
            account_key: key,
            alias: alias.into(),
            credential_ref: credential_ref.into(),
            connect_operation_id: operation_id.into(),
            configuration_digest: request_digest.into(),
        };
        // Serialize initialization for this new account only, without holding the
        // catalog lock or another account's execution mutex across network I/O.
        let resources = self
            .open_resources(configuration.clone(), credentials, true)
            .await?;
        self.publish(resources).await?;
        Ok(configuration)
    }

    async fn publish(&self, resources: Arc<AccountResources>) -> AgentResult<()> {
        let configuration = &resources.configuration;
        if !configuration.valid() {
            return Err(invalid());
        }
        let _publication = self.catalog_write.lock().await;
        let mut configs = self.configurations.write().await;
        if configs.len() >= 32
            || configs.values().any(|c| {
                c.alias == configuration.alias || c.credential_ref == configuration.credential_ref
            })
            || configs.contains_key(&configuration.account_key.wire())
        {
            return Err(AgentError::FinancialCaptureTask(
                "ACCOUNT_ALREADY_CONNECTED".into(),
            ));
        }
        if let Err(source) = account_catalog_store::append(&self.root, configuration) {
            // SQL initialization is already durable. Release unpublished source
            // tasks and the account lease before the caller retries its original
            // connect identity; never reset SQL or auto-repeat publication.
            drop(configs);
            drop(_publication);
            resources.stop_sources().await;
            return Err(AgentError::AccountCatalogPublicationPending { source });
        }
        configs.insert(configuration.account_key.wire(), configuration.clone());
        self.routes
            .write()
            .await
            .insert(configuration.account_key.wire(), resources);
        Ok(())
    }

    async fn open_resources(
        &self,
        configuration: VerifiedAccountConfig,
        credentials: NamedAccountCredentials,
        initialize: bool,
    ) -> AgentResult<Arc<AccountResources>> {
        let budget = self
            .rate_budget
            .for_authenticated_user(&configuration.account_key.verified_uid);
        let clients = PreparedAccountClients::live(credentials, budget)?;
        let leases = crate::config::default_root().join("account-leases");
        self.open_resources_with_clients(configuration, clients, initialize, &leases)
            .await
    }

    async fn open_resources_with_clients(
        &self,
        configuration: VerifiedAccountConfig,
        clients: PreparedAccountClients,
        initialize: bool,
        lease_root: &Path,
    ) -> AgentResult<Arc<AccountResources>> {
        if !configuration.valid() {
            return Err(invalid());
        }
        if self.native_stopped_finance {
            return Err(AgentError::FinancialCaptureTask(
                "FINANCE_STOPPED_ACCOUNT_CONNECTION_DISABLED".into(),
            ));
        }
        let uid =
            verify_client_pair(clients.environment, &clients.observer, &clients.executor).await?;
        if uid != configuration.account_key.verified_uid
            || clients.environment.demo
                != (configuration.account_key.environment == Environment::Demo)
        {
            return Err(AgentError::FinancialCaptureTask(
                "ACCOUNT_IDENTITY_MISMATCH".into(),
            ));
        }
        let observer = AccountBootstrapper::new(clients.observer);
        let identity_lease = acquire_identity_lease(lease_root, &configuration.account_key)?;
        let owner = &self.native_finance_owner;
        crate::native_account_connection::ensure_account(
            owner,
            &configuration,
            &observer,
            &uid,
            initialize,
        )
        .await?;
        owner
            .recover_posting(
                configuration.account_key.wire(),
                Instant::now() + std::time::Duration::from_secs(2),
            )
            .await?;
        let store = crate::execution_store::ExecutionStore::native(
            owner.clone(),
            configuration.account_key.clone(),
        )?;
        let source_generation_seed = store
            .source_generation_base(Instant::now() + std::time::Duration::from_secs(2))
            .await?;
        let execution = Arc::new(ExecutionRuntime::from_client(
            store,
            clients.executor,
            clients.environment,
            uid.clone(),
        ));
        let (coordinator, private_ws) = PrivateWsCoordinator::new_with_connector_seed(
            clients.environment,
            clients.observer_login,
            self.rate_budget.clone(),
            source_generation_seed,
            clients.ws_connector,
        );
        let (shutdown, receiver) = watch::channel(false);
        let resources = Arc::new(AccountResources {
            latest_snapshot: RwLock::new(None),
            source_capture_health: RwLock::new(SourceCaptureHealth::default()),
            finance_trace: Arc::new(crate::finance_trace::FinanceTrace::default()),
            protection_operation_trace: crate::diagnostics::ProtectionOperationTrace::default(),
            terminal_release_trace: crate::trade_service::TerminalReleaseTrace::default(),
            next_finance_cycle: AtomicU64::new(0),
            configuration,
            observer,
            private_ws,
            execution,
            mutation_capacity: Semaphore::new(128),
            new_risk_admission: Semaphore::new(1),
            execute_replay_reconciliation: Semaphore::new(1),
            source_shutdown: shutdown,
            verified_source_generation: AtomicU64::new(0),
            _identity_lease: identity_lease,
            source_tasks: Mutex::new(Vec::new()),
            #[cfg(test)]
            recorded_capture_gate: tokio::sync::RwLock::new(()),
            #[cfg(test)]
            recorded_capture_completed: watch::channel(0).0,
        });
        start_sources(&resources, coordinator, receiver);
        Ok(resources)
    }

    /// Test-only composition. No alternate bootstrap, bypass or installed route.
    /// All identity, permission, SQL and capture checks above still execute.
    #[cfg(test)]
    pub(crate) async fn connect_prepared(
        &self,
        configuration: VerifiedAccountConfig,
        clients: PreparedAccountClients,
    ) -> AgentResult<()> {
        let leases = self.root.join("account-leases");
        let resources = self
            .open_resources_with_clients(configuration, clients, true, &leases)
            .await?;
        self.publish(resources).await
    }

    #[cfg(test)]
    pub(crate) async fn reconnect_prepared(
        &self,
        configuration: VerifiedAccountConfig,
        clients: PreparedAccountClients,
    ) -> AgentResult<()> {
        // Crash tests must reopen the original database through the normal
        // existing-store path, never initialize a replacement financial owner.
        let _publication = self.catalog_write.lock().await;
        let key = configuration.account_key.wire();
        if self.configurations.read().await.get(&key) != Some(&configuration) {
            return Err(invalid());
        }
        if self.routes.read().await.contains_key(&key) {
            return Err(AgentError::FinancialCaptureTask(
                "ACCOUNT_ALREADY_CONNECTED".into(),
            ));
        }
        let leases = self.root.join("account-leases");
        let resources = self
            .open_resources_with_clients(configuration, clients, false, &leases)
            .await?;
        // open() already loaded this catalog entry. Reattach its route just as
        // startup does; publish() is exclusively for a NEW account.
        self.routes.write().await.insert(key.clone(), resources);
        self.failures.write().await.remove(&key);
        Ok(())
    }

    pub async fn shutdown(&self) {
        let resources: Vec<_> = self.routes.read().await.values().cloned().collect();
        for account in &resources {
            let _ = account.source_shutdown.send(true);
        }
        for account in resources {
            account.stop_sources().await;
        }
    }
}

async fn stop_source_task(mut task: JoinHandle<()>, grace: std::time::Duration) {
    if tokio::time::timeout(grace, &mut task).await.is_err() {
        task.abort();
        // Do not detach a source task after the bounded graceful shutdown
        // deadline. Awaiting the aborted handle proves cancellation completed
        // before registry shutdown returns.
        let _ = task.await;
    }
}

#[cfg(test)]
mod source_shutdown_tests {
    use super::stop_source_task;
    use std::{
        future::pending,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };
    use tokio::task::JoinHandle;

    struct CancellationWitness(Arc<AtomicBool>);

    impl Drop for CancellationWitness {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn shutdown_timeout_aborts_and_joins_source_task() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let witness = Arc::clone(&cancelled);
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let task: JoinHandle<()> = tokio::spawn(async move {
            let _witness = CancellationWitness(witness);
            let _ = started_tx.send(());
            pending::<()>().await;
        });
        started_rx.await.expect("source task started");

        stop_source_task(task, Duration::from_millis(1)).await;

        assert!(
            cancelled.load(Ordering::SeqCst),
            "shutdown must await cancellation before returning"
        );
    }
}

pub(crate) async fn verify_credentials(
    credentials: &NamedAccountCredentials,
    budget: RateBudget,
) -> AgentResult<String> {
    let observer = OkxRestClient::with_rate_budget(
        credentials.environment,
        credentials.observer.clone(),
        budget.clone(),
    )?;
    let executor = OkxRestClient::with_rate_budget(
        credentials.environment,
        credentials.executor.clone(),
        budget,
    )?;
    verify_client_pair(credentials.environment, &observer, &executor).await
}

async fn verify_client_pair(
    environment: OkxEnvironment,
    observer: &OkxRestClient,
    executor: &OkxRestClient,
) -> AgentResult<String> {
    let observer = AccountApi::new(observer.clone());
    let executor = AccountApi::new(executor.clone());
    let (observer, executor) =
        tokio::try_join!(observer.config_with_cash(), executor.config_with_cash())?;
    crate::execution_preflight::verify_account_connection(environment, &observer, &executor)
        .map_err(|reason| AgentError::FinancialCaptureTask(reason.into()))
}

pub(crate) fn acquire_identity_lease(root: &Path, key: &AccountKey) -> AgentResult<File> {
    fs::create_dir_all(root)?;
    let lease = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(format!("{}.lock", key_hash(key))))?;
    lease
        .try_lock()
        .map_err(|_| AgentError::FinancialCaptureTask("ACCOUNT_WRITER_ALREADY_ACTIVE".into()))?;
    Ok(lease)
}

impl AccountResources {
    async fn stop_sources(&self) {
        let _ = self.source_shutdown.send(true);
        let tasks =
            std::mem::take(&mut *self.source_tasks.lock().unwrap_or_else(|e| e.into_inner()));
        for task in tasks {
            stop_source_task(task, std::time::Duration::from_secs(10)).await;
        }
    }

    /// A diagnostic observation only, never an admission or freshness proof.
    pub(crate) fn diagnostic_source_identity(&self) -> Option<bool> {
        let state = self.private_ws.state();
        let state = state.try_read().ok()?;
        let status = state.status();
        Some(
            status.connection_generation > 0
                && status.logged_in
                && self.verified_source_generation.load(Ordering::Acquire)
                    == status.connection_generation,
        )
    }

    /// Last nonblocking check after waiting for the market. Never combine
    /// the login status from one socket with the generation of another.
    pub(crate) fn try_verified_generation(&self) -> Option<u64> {
        let state = self.private_ws.state();
        let state = state.try_read().ok()?;
        let generation = state.generation();
        (generation > 0
            && state.status().logged_in
            && self.verified_source_generation.load(Ordering::Acquire) == generation)
            .then_some(generation)
    }

    pub async fn source_identity_ready(&self) -> bool {
        let status = self.private_ws.status().await;
        status.connection_generation > 0
            && status.logged_in
            && self.verified_source_generation.load(Ordering::Acquire)
                == status.connection_generation
    }

    async fn record_source_failure(
        &self,
        reason_code: &str,
        started: Instant,
        generation: u64,
        cycle_id: u64,
    ) {
        let now = jiff::Timestamp::now().as_millisecond();
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.finance_trace
            .finish(cycle_id, now, elapsed_ms, Some(reason_code.to_owned()));
        let mut health = self.source_capture_health.write().await;
        health.last_attempt_ms = Some(now);
        health.last_failure_ms = Some(now);
        health.reason_code = Some(reason_code.to_owned());
        // Failed captures count in the same bounded window as successful ones.
        health
            .finance_window
            .record(crate::finance_window::FinanceAttempt {
                at_ms: now,
                source_generation: generation,
                elapsed_ms,
                nav_sql_owner_ms: None,
                nav_sql_queue_ms: None,
                snapshot_age_ms: None,
                failure_code: Some(reason_code.to_owned()),
            });
    }

    async fn record_source_success(
        &self,
        source_received_at: &str,
        capture_started: Instant,
        phases: crate::source_capture::CapturePhaseTimings,
        generation: u64,
        cycle_id: u64,
    ) {
        let now = jiff::Timestamp::now().as_millisecond();
        let duration_ms = u64::try_from(capture_started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let snapshot_age_ms = snapshot_age_at_publish_ms(source_received_at, now);
        self.finance_trace.finish(cycle_id, now, duration_ms, None);
        let mut health = self.source_capture_health.write().await;
        health.last_attempt_ms = Some(now);
        health.last_success_ms = Some(now);
        health.reason_code = None;
        health.last_capture_duration_ms = Some(duration_ms);
        health.last_snapshot_age_at_publish_ms = snapshot_age_ms;
        health.last_observer_and_cursors_ms = Some(phases.observer_and_cursors_ms);
        health.last_history_and_ingest_ms = Some(phases.history_and_ingest_ms);
        health.last_nav_reconciliation_ms = Some(phases.nav_reconciliation_ms);
        health.last_nav_sql_queue_wait_ms = phases.nav_sql_queue_wait_ms;
        health.last_nav_sql_owner_ms = phases.nav_sql_owner_ms;
        health
            .finance_window
            .record(crate::finance_window::FinanceAttempt {
                at_ms: now,
                source_generation: generation,
                elapsed_ms: duration_ms,
                nav_sql_owner_ms: phases.nav_sql_owner_ms,
                nav_sql_queue_ms: phases.nav_sql_queue_wait_ms,
                snapshot_age_ms,
                failure_code: None,
            });
        #[cfg(test)]
        self.recorded_capture_completed.send_replace(cycle_id);
    }
}

fn start_sources(
    resources: &Arc<AccountResources>,
    coordinator: PrivateWsCoordinator,
    mut shutdown: watch::Receiver<bool>,
) {
    let diagnostic_restore = start_diagnostic_restore(resources, shutdown.clone());
    let ws_shutdown = shutdown.clone();
    let ws = tokio::spawn(async move {
        if coordinator.run(ws_shutdown).await.is_err() {
            eprintln!("account private source interrupted");
        }
    });
    let weak = Arc::downgrade(resources);
    let finance = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(2));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! { _=shutdown.changed()=>break,_=interval.tick()=>{
             let Some(account)=weak.upgrade()else{break};
             // Only tests can serialize this timer-driven source cycle with
             // an independently proven admission boundary. The real source
             // capture remains unchanged and stays enabled on release.
             #[cfg(test)]
             let _recorded_capture_lease=tokio::select! {
                 biased;
                 _ = shutdown.changed() => break,
                 lease = account.recorded_capture_gate.read() => lease,
             };
             // A test-held lease may be released after shutdown was signaled.
             // Do not start a new source turn while draining that paused task.
             #[cfg(test)]
             if *shutdown.borrow() { break; }
             // The attempt starts at the tick, including identity recovery.
             let capture_started = Instant::now();
             let generation=account.private_ws.status().await.connection_generation;
             let cycle_id=account.next_finance_cycle.fetch_add(1,Ordering::Relaxed)+1;
             account.finance_trace.begin(cycle_id,jiff::Timestamp::now().as_millisecond(),generation);
             if generation==0 {
                 account.record_source_failure("PRIVATE_WS_NOT_READY", capture_started, generation, cycle_id).await;
                 continue;
             }
             if account.verified_source_generation.load(Ordering::Acquire)!=generation {
                let snapshot=match account.observer.snapshot().await {
                    Ok(snapshot)=>snapshot,
                    Err(error)=>{
                        account.record_source_failure(crate::source_capture::snapshot_failure_code(&error), capture_started, generation, cycle_id).await;
                        continue;
                    }
                };
                if snapshot.account_uid_fingerprint!=account.configuration.account_key.verified_uid
                    ||!account.execution.verified_uid_matches_until(
                        &snapshot.account_uid_fingerprint,
                        generation,
                        capture_started + std::time::Duration::from_secs(10),
                    ).await.unwrap_or(false) {
                    account.record_source_failure("ACCOUNT_IDENTITY_MISMATCH", capture_started, generation, cycle_id).await;
                    eprintln!("account source identity verification failed");continue;
                }
                if account.private_ws.status().await.connection_generation!=generation {
                    account.record_source_failure("PRIVATE_WS_GENERATION_CHANGED", capture_started, generation, cycle_id).await;
                    continue;
                }
                *account.latest_snapshot.write().await=Some(snapshot);
                account.verified_source_generation.store(generation,Ordering::Release);
             }
             match crate::source_capture::capture_account_sources_traced(&account.observer,&account.private_ws,&account.execution,Some((Arc::clone(&account.finance_trace),cycle_id))).await {
                Ok(completed)=>{
                    let source_received_at = completed.snapshot.source_received_at.clone();
                    *account.latest_snapshot.write().await=Some(completed.snapshot);
                    account.record_source_success(
                        &source_received_at, capture_started, completed.phases, generation, cycle_id
                    ).await;
                }
                Err(error)=>{
                    account.record_source_failure(crate::source_capture::failure_code(&error), capture_started, generation, cycle_id).await;
                    eprintln!("account financial source awaiting coherent readback");
                }
             }
            }}
        }
    });
    resources
        .source_tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extend([ws, finance, diagnostic_restore]);
}

/// Rehydrate only durable facts through the existing account SQL owner. Route
/// publication and diagnostic reads never wait for this task. It shares source
/// shutdown ownership and cannot keep AccountResources alive by itself.
fn start_diagnostic_restore(
    resources: &Arc<AccountResources>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    resources.protection_operation_trace.mark_restore_pending();
    resources.terminal_release_trace.mark_restore_pending();
    let weak = Arc::downgrade(resources);
    let store = resources.execution.store.clone();
    tokio::spawn(async move {
        let restored = if *shutdown.borrow() {
            Err("DIAGNOSTIC_RESTORE_CANCELLED")
        } else {
            tokio::select! {
                biased;
                _ = shutdown.changed() => Err("DIAGNOSTIC_RESTORE_CANCELLED"),
                result = store.durable_operation_diagnostics(
                    Instant::now() + std::time::Duration::from_secs(2),
                    crate::diagnostics::ProtectionOperationTrace::CAPACITY,
                    128,
                ) => result.map_err(|error| match error {
                    okx_trade_execution::StoreError::Invalid(code) => code,
                    _ => "DIAGNOSTIC_RESTORE_STORAGE_UNAVAILABLE",
                }),
            }
        };
        if let Some(account) = weak.upgrade() {
            match restored {
                Ok((receipts, terminal_receipts)) => {
                    account
                        .terminal_release_trace
                        .restore_durable(terminal_receipts);
                    if let Err(reason) =
                        account.protection_operation_trace.restore_durable(receipts)
                    {
                        account
                            .protection_operation_trace
                            .mark_restore_failed(reason);
                    }
                }
                Err(reason) => {
                    account
                        .protection_operation_trace
                        .mark_restore_failed(reason);
                    account.terminal_release_trace.mark_restore_failed();
                }
            }
        }
    })
}

static BUILD_RELEASE: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// Bind the source tree embedded in the executable at startup. Keep the tree
/// out of the library's Cargo inputs so a new release label only relinks the
/// executable when the Engine library and its dependencies are unchanged.
pub fn set_build_release(tree: &'static str) -> AgentResult<()> {
    if tree.len() != 40
        || !tree
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(AgentError::FinancialCaptureTask(
            "BUILD_RELEASE_INVALID".into(),
        ));
    }
    BUILD_RELEASE
        .set(tree)
        .map_err(|_| AgentError::FinancialCaptureTask("BUILD_RELEASE_ALREADY_SET".into()))
}

pub fn build_release() -> &'static str {
    BUILD_RELEASE
        .get()
        .copied()
        .unwrap_or("UNVERIFIED_LOCAL_BUILD")
}

#[cfg(test)]
#[path = "accounts_native_connect_tests.rs"]
mod native_connect_contracts;

#[cfg(test)]
#[path = "accounts_native_trade_contract_tests.rs"]
pub(crate) mod native_trade_contracts;

#[cfg(test)]
#[path = "accounts_recorded_support.rs"]
pub(crate) mod recorded_support;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    /// Compare durable files while an actual SQLite owner holds Windows locks.
    /// Coordination files remain in the manifest, but their bytes are not money.
    pub(crate) fn read_only_fixture_files(
        root: &Path,
    ) -> std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn collect(
            root: &Path,
            dir: &Path,
            rows: &mut std::collections::BTreeMap<PathBuf, Option<Vec<u8>>>,
        ) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                assert!(
                    !meta.file_type().is_symlink(),
                    "fixture must not follow links"
                );
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt as _;
                    assert_eq!(meta.file_attributes() & 0x400, 0, "fixture reparse point");
                }
                if meta.is_dir() {
                    collect(root, &path, rows);
                } else {
                    assert!(meta.is_file());
                    let relative = path.strip_prefix(root).unwrap().to_owned();
                    let native_lock = relative == Path::new("finance/authority-mode.lock")
                        || relative == Path::new("finance/finance.sqlite.writer.lock")
                        || relative == Path::new("research/research-worker.lock");
                    let sqlite_shm = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .and_then(|n| n.strip_suffix(".sqlite-shm"))
                        .is_some_and(|n| path.with_file_name(format!("{n}.sqlite")).is_file());
                    let bytes = if native_lock || sqlite_shm {
                        None
                    } else {
                        Some(std::fs::read(&path).unwrap_or_else(|error| {
                            panic!("fixture file {}: {error}", path.display())
                        }))
                    };
                    rows.insert(relative, bytes);
                }
            }
        }
        let mut rows = std::collections::BTreeMap::new();
        collect(root, root, &mut rows);
        rows
    }

    #[test]
    fn fixture_file_manifest_detects_durable_and_wal_changes_without_reading_coordination() {
        let root = root();
        std::fs::create_dir_all(root.join("finance")).unwrap();
        let db = root.join("finance/finance.sqlite");
        let wal = root.join("finance/finance.sqlite-wal");
        let shm = root.join("finance/finance.sqlite-shm");
        std::fs::create_dir(root.join("research")).unwrap();
        let research_lock = root.join("research/research-worker.lock");
        std::fs::write(&db, [1]).unwrap();
        std::fs::write(&wal, [2]).unwrap();
        std::fs::write(&shm, [0]).unwrap();
        std::fs::write(root.join("finance/authority-mode.lock"), []).unwrap();
        std::fs::write(&research_lock, []).unwrap();
        let locked = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&research_lock)
            .unwrap();
        locked.try_lock().unwrap();
        let original = read_only_fixture_files(&root);
        assert_eq!(original[Path::new("finance/finance.sqlite-shm")], None);
        assert_eq!(original[Path::new("research/research-worker.lock")], None);
        std::fs::write(&shm, [9]).unwrap();
        assert_eq!(read_only_fixture_files(&root), original);
        std::fs::write(&wal, [3]).unwrap();
        assert_ne!(read_only_fixture_files(&root), original);
        std::fs::write(&wal, [2]).unwrap();
        std::fs::write(&db, [4]).unwrap();
        assert_ne!(read_only_fixture_files(&root), original);
        std::fs::write(&db, [1]).unwrap();
        std::fs::write(root.join("unexpected"), [5]).unwrap();
        assert_ne!(read_only_fixture_files(&root), original);
        assert_eq!(
            root.parent().unwrap().canonicalize().unwrap(),
            std::env::temp_dir().canonicalize().unwrap()
        );
        drop(locked);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn root() -> PathBuf {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).unwrap();
        std::env::temp_dir().join(format!(
            "okx-clean-accounts-{:032x}",
            u128::from_le_bytes(nonce)
        ))
    }
    pub(crate) async fn open_native_test_registry(
        root: &Path,
        budget: RateBudget,
    ) -> (AccountRuntimeRegistry, UnifiedFinanceHandle) {
        AccountRuntimeRegistry::open_native_catalog(root, budget, "")
            .await
            .unwrap()
    }
    async fn native_root() -> PathBuf {
        let root = root();
        initialize_installation(&root, "installation-test").unwrap();
        let owner = UnifiedFinanceHandle::initialize_new(
            root.clone(),
            okx_trade_execution::NewFinanceInstallation {
                installation_id: "installation-test".into(),
                initialize_request_id: "initialize_recorded_sources_001".into(),
                source_tree: "a".repeat(40),
            },
        )
        .await
        .unwrap();
        let mut closed = owner.termination_signal();
        drop(owner);
        tokio::time::timeout(std::time::Duration::from_secs(3), closed.wait_for(|v| *v))
            .await
            .unwrap()
            .unwrap();
        root
    }
    /// Tests the stopped capability guard and shared handle lifetime on a
    /// real fresh owner. Import provenance remains a separate execution test.
    #[tokio::test]
    async fn stopped_registry_retains_owner_and_never_starts_account_sources() {
        let root = native_root().await;
        let (mut registry, owner) = open_native_test_registry(&root, RateBudget::new()).await;
        registry.native_stopped_finance = true;
        let baseline = owner
            .installation_receipt(Instant::now() + std::time::Duration::from_secs(3))
            .await
            .unwrap();
        let jobs = owner.sql_timing().observed_jobs;
        let refusal = registry
            .connect(
                "missing-credentials",
                "blocked-account",
                "stopped_connect_001",
                &"a".repeat(64),
            )
            .await
            .unwrap_err();
        assert!(
            refusal
                .to_string()
                .contains("FINANCE_STOPPED_ACCOUNT_CONNECTION_DISABLED")
        );
        assert_eq!(owner.sql_timing().observed_jobs, jobs);
        assert!(registry.routes.read().await.is_empty());
        assert!(!root.join("accounts").exists());
        let mut closed = owner.termination_signal();
        drop(owner);
        assert!(
            !*closed.borrow(),
            "registry retains the same financial owner"
        );
        assert_eq!(
            registry
                .native_finance_owner
                .installation_receipt(Instant::now() + std::time::Duration::from_secs(3))
                .await
                .unwrap(),
            baseline
        );
        registry.shutdown().await;
        assert!(
            !*closed.borrow(),
            "shutdown stops sources; dropping the last handle closes SQLite"
        );
        drop(registry);
        tokio::time::timeout(std::time::Duration::from_secs(3), closed.wait_for(|v| *v))
            .await
            .unwrap()
            .unwrap();
        let owner = UnifiedFinanceHandle::open_native(root.clone(), "installation-test".into())
            .await
            .unwrap();
        assert_eq!(
            owner
                .installation_receipt(Instant::now() + std::time::Duration::from_secs(3))
                .await
                .unwrap(),
            baseline
        );
        let mut reopened_closed = owner.termination_signal();
        drop(owner);
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            reopened_closed.wait_for(|v| *v),
        )
        .await
        .unwrap()
        .unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    async fn close_native(registry: AccountRuntimeRegistry, owner: UnifiedFinanceHandle) {
        registry.shutdown().await;
        let mut closed = owner.termination_signal();
        drop(registry);
        drop(owner);
        tokio::time::timeout(std::time::Duration::from_secs(5), closed.wait_for(|v| *v))
            .await
            .unwrap()
            .unwrap();
    }
    fn key() -> AccountKey {
        AccountKey {
            venue: "okx".into(),
            environment: Environment::Real,
            verified_uid: "a".repeat(64),
        }
    }
    /// Same production capture helper, real HTTP parser, no SQL owner or sender.
    #[tokio::test]
    async fn account_opening_capture_direct_readonly_and_identity_contract() {
        use recorded_support::{RecordedAccountHttp, prepared};
        for wrong_uid in [false, true] {
            let feed = Arc::new(RecordedAccountHttp::default());
            let (configuration, clients) = prepared("a", feed.clone(), RateBudget::new());
            let observer = AccountBootstrapper::new(clients.observer);
            let expected = if wrong_uid {
                "f".repeat(64)
            } else {
                configuration.account_key.verified_uid
            };
            let result = crate::account_opening::capture_opening(
                &observer,
                &expected,
                tokio::time::Instant::now() + std::time::Duration::from_secs(10),
            )
            .await;
            if wrong_uid {
                assert!(
                    matches!(result, Err(AgentError::FinancialCaptureTask(ref code)) if code=="ACCOUNT_IDENTITY_MISMATCH")
                );
            } else {
                let opening = result.unwrap();
                assert_eq!(opening.opening_equity_usd, Decimal::from(100));
                assert_eq!(opening.balances, vec![("USDT".into(), Decimal::from(100))]);
                assert_eq!(
                    (
                        opening.positions,
                        opening.orders,
                        opening.conditional_orders
                    ),
                    (0, 0, 0)
                );
                assert_eq!(opening.liabilities, Decimal::ZERO);
                assert_eq!(opening.source_ref.len(), 64);
                assert!(opening.observed_at > 0);
            }
            assert_eq!(feed.outbound_posts.lock().unwrap().len(), 0);
            let requests = feed.requests.lock().unwrap();
            let queries = requests
                .iter()
                .filter_map(|request| {
                    request.strip_prefix("fixture-observer-a:/api/v5/trade/orders-algo-pending?")
                })
                .collect::<Vec<_>>();
            assert_eq!(queries.len(), 8);
            for kind in OPENING_ALGO_CATEGORIES {
                let query = format!("ordType={kind}&limit=100");
                assert!(queries.contains(&query.as_str()), "{queries:?}");
            }
        }
    }

    const OPENING_ALGO_CATEGORIES: [&str; 8] = [
        "conditional",
        "oco",
        "trigger",
        "move_order_stop",
        "chase",
        "iceberg",
        "twap",
        "smart_iceberg",
    ];

    #[tokio::test]
    async fn account_opening_counts_external_cash_algos_even_in_derivative_mode() {
        use recorded_support::{RecordedAccountHttp, RecordedGet, prepared};
        for rows in [1, 100] {
            let feed = Arc::new(RecordedAccountHttp::default());
            for kind in OPENING_ALGO_CATEGORIES {
                let data = if kind == "conditional" {
                    (0..rows)
                        .map(|i| {
                            serde_json::json!({
                                "instType":"SPOT","instId":"BTC-USDT",
                                "algoId":format!("external-{i}"),"ordType":kind,"state":"live"
                            })
                        })
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                feed.expect_get(RecordedGet {
                    access_key: "fixture-observer-a".into(),
                    path: "/api/v5/trade/orders-algo-pending".into(),
                    required_query: vec![
                        ("ordType".into(), kind.into()),
                        ("limit".into(), "100".into()),
                    ],
                    raw_response: serde_json::to_vec(&serde_json::json!({
                        "code":"0","msg":"","data":data
                    }))
                    .unwrap(),
                });
            }
            let (configuration, clients) = prepared("a", feed.clone(), RateBudget::new());
            // The default recorded account is derivatives mode. Only the
            // original signed account-wide GETs expose these cash obligations.
            let result = crate::account_opening::capture_opening(
                &AccountBootstrapper::new(clients.observer),
                &configuration.account_key.verified_uid,
                tokio::time::Instant::now() + std::time::Duration::from_secs(10),
            )
            .await;
            if rows == 100 {
                assert!(matches!(
                    result,
                    Err(AgentError::FinancialCaptureTask(ref code))
                        if code == "ACCOUNT_ALGO_COVERAGE_INCOMPLETE"
                ));
            } else {
                assert_eq!(result.unwrap().conditional_orders, 1);
            }
            assert_eq!(feed.unconsumed_reads(), 0);
            assert!(feed.outbound_posts.lock().unwrap().is_empty());
            assert!(feed.denied_routes.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn account_opening_capture_expired_deadline_reads_nothing() {
        use recorded_support::{RecordedAccountHttp, prepared};
        let feed = Arc::new(RecordedAccountHttp::default());
        let (configuration, clients) = prepared("a", feed.clone(), RateBudget::new());
        let result = crate::account_opening::capture_opening(
            &AccountBootstrapper::new(clients.observer),
            &configuration.account_key.verified_uid,
            tokio::time::Instant::now(),
        )
        .await;
        assert!(
            matches!(result, Err(AgentError::FinancialCaptureTask(ref code)) if code=="INITIAL_SNAPSHOT_UNSTABLE")
        );
        assert!(feed.requests.lock().unwrap().is_empty());
        assert!(feed.outbound_posts.lock().unwrap().is_empty());
    }

    /// This exercises the same identity/permission bootstrap with an exhausted
    /// raw HTTP transcript. A failed identity proof must never create SQL or
    /// a durable account route; no real network/credential store is contacted.
    /// The production PublicWsCoordinator, not the recording, must establish
    /// an acknowledged generation, contiguous book and fresh market snapshot.
    #[tokio::test]
    async fn recorded_public_ws_frames_make_production_market_snapshot_fresh() {
        use super::recorded_support::RecordedWsConnector;
        use serde_json::{Value, json};
        let reference = okx_observation::ReferenceRegistry::from_public(
            "2026-10-31T00:00:00Z",
            vec![
                serde_json::from_value(json!({
                    "instType": "SWAP",
                    "instId": "BTC-USDT-SWAP",
                    "instFamily": "BTC-USDT",
                    "uly": "BTC-USDT",
                    "state": "live",
                    "ruleType": "normal",
                    "settleCcy": "USDT",
                    "tickSz": "0.1",
                    "lotSz": "0.01",
                    "minSz": "0.01",
                    "maxLmtSz": "1000",
                    "maxMktSz": "1000",
                    "ctType": "linear",
                    "ctVal": "0.01",
                    "ctValCcy": "BTC",
                    "lever": "20"
                }))
                .unwrap(),
            ],
        )
        .unwrap();
        let connector = Arc::new(RecordedWsConnector::default());
        let stamp = jiff::Timestamp::now().as_millisecond();
        let timestamp = stamp.to_string();
        let future = (stamp + 8 * 60 * 60 * 1000).to_string();
        let recordings: Vec<(Value, Option<Value>, Option<&str>)> = vec![
            (
                json!({"channel":"instruments","instType":"SWAP"}),
                None,
                None,
            ),
            (
                json!({"channel":"instruments","instType":"FUTURES"}),
                None,
                None,
            ),
            (
                json!({"channel":"tickers","instId":"BTC-USDT-SWAP"}),
                Some(json!({"instType":"SWAP","instId":"BTC-USDT-SWAP",
                    "last":"1000","lastSz":"1","askPx":"1000","askSz":"10",
                    "bidPx":"999.9","bidSz":"10","ts":timestamp})),
                None,
            ),
            (
                json!({"channel":"mark-price","instId":"BTC-USDT-SWAP"}),
                Some(json!({"instType":"SWAP","instId":"BTC-USDT-SWAP",
                    "markPx":"1000","ts":timestamp})),
                None,
            ),
            (
                json!({"channel":"index-tickers","instId":"BTC-USDT"}),
                Some(json!({"instId":"BTC-USDT","idxPx":"1000","ts":timestamp})),
                None,
            ),
            (
                json!({"channel":"funding-rate","instId":"BTC-USDT-SWAP"}),
                Some(json!({"instType":"SWAP","instId":"BTC-USDT-SWAP",
                    "fundingRate":"0.0001","fundingTime":timestamp,
                    "nextFundingTime":future,"ts":timestamp})),
                None,
            ),
            (
                json!({"channel":"open-interest","instId":"BTC-USDT-SWAP"}),
                Some(json!({"instType":"SWAP","instId":"BTC-USDT-SWAP",
                    "oi":"1000","oiCcy":"10","oiUsd":"10000","ts":timestamp})),
                None,
            ),
            (
                json!({"channel":"books","instId":"BTC-USDT-SWAP"}),
                Some(json!({"asks":[["1000","10","0","1"]],
                    "bids":[["999.9","10","0","1"]],
                    "seqId":10,"prevSeqId":-1,"ts":timestamp})),
                Some("snapshot"),
            ),
        ];
        for (arg, data, action) in recordings {
            let ack = json!({
                "event":"subscribe","arg":arg,"connId":"recorded-public"
            })
            .to_string();
            let last_ack_after_data = arg["channel"] == "books";
            let mut raw = Vec::new();
            if !last_ack_after_data {
                raw.push(ack.clone());
            }
            if let Some(data) = data {
                let mut message = json!({"arg":arg,"data":[data]});
                if let Some(action) = action {
                    message["action"] = action.into();
                }
                raw.push(message.to_string());
            }
            // The book data frame is processed BEFORE its final subscribe
            // ACK. Only the real subscription readiness wakeup can complete
            // the public market: no extra data is injected after the ACK.
            if last_ack_after_data {
                raw.push(ack);
            }
            connector.expect_public_subscription(arg, raw);
        }
        let (coordinator, market) = okx_market_runtime::PublicWsCoordinator::new_with_connector(
            OkxEnvironment::new(okx_api::Region::Global, false),
            reference,
            RateBudget::new(),
            connector.clone(),
        );
        let (shutdown, stop) = watch::channel(false);
        let task = tokio::spawn(coordinator.run(stop));
        let mut updates = market.subscribe_market_updates();
        market.demand_instrument("BTC-USDT-SWAP").await.unwrap();
        let verified = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Ok(snapshot) = market
                    .risk_fresh_snapshot(
                        "BTC-USDT-SWAP",
                        u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap(),
                        5_000,
                        5_000,
                        jiff::Timestamp::now().to_string(),
                    )
                    .await
                {
                    break snapshot;
                }
                updates.changed().await.expect("market coordinator stopped");
            }
        })
        .await;
        let verified = match verified {
            Ok(snapshot) => snapshot,
            Err(_) => {
                let quality = market
                    .risk_quality_snapshot(
                        "BTC-USDT-SWAP",
                        u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap(),
                        5_000,
                        5_000,
                    )
                    .await;
                let sent = connector.sent.lock().unwrap().clone();
                let remaining = connector.unconsumed_public_subscriptions();
                panic!(
                    "PUBLIC_WS_RECORDED_SOURCE_NOT_FRESH: quality={quality:?} remaining={remaining} sent={sent:?}"
                );
            }
        };
        assert_eq!(verified.market.instrument_id, "BTC-USDT-SWAP");
        assert_eq!(verified.market.ticker.best_ask, "1000");
        assert_eq!(verified.order_book.seq_id, Some(10));
        assert_eq!(connector.unconsumed_public_subscriptions(), 0);
        shutdown.send(true).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("public coordinator did not stop")
            .unwrap()
            .unwrap();
    }

    /// The production AccountBootstrapper consumes venue-provided fee, leverage
    /// and account instrument bytes through signed observer REST. No test
    /// shortcut supplies a parsed FeeScheduleSnapshot or permission flag.
    /// A consumed or wrong-account source must fail closed.
    #[tokio::test]
    async fn recorded_account_capabilities_and_fee_sources_use_real_observer_parsers() {
        use super::recorded_support::{RecordedAccountHttp, RecordedGet, prepared};
        use serde_json::json;
        let feed = Arc::new(RecordedAccountHttp::default());
        let budget = RateBudget::new();
        let (_config, clients) = prepared("a", feed.clone(), budget.clone());
        let observer = crate::account_bootstrap::AccountBootstrapper::new(clients.observer);
        let reference = okx_observation::ReferenceRegistry::from_public(
            "2026-10-31T00:00:00Z",
            vec![
                serde_json::from_value(json!({
                    "instType":"SWAP","instId":"BTC-USDT-SWAP",
                    "instFamily":"BTC-USDT","uly":"BTC-USDT",
                    "state":"live","ruleType":"normal",
                    "settleCcy":"USDT","tickSz":"0.1",
                    "lotSz":"0.01","minSz":"0.01",
                    "maxLmtSz":"1000","maxMktSz":"1000",
                    "ctType":"linear","ctVal":"0.01","ctValCcy":"BTC",
                    "groupId":"4","lever":"20"
                }))
                .unwrap(),
            ],
        )
        .unwrap();
        let rules = reference.instrument_rules("BTC-USDT-SWAP").unwrap();
        let stamp = jiff::Timestamp::now().as_millisecond().to_string();
        let envelope = |data: serde_json::Value| {
            serde_json::to_vec(&json!({"code":"0","msg":"","data":data})).unwrap()
        };
        let observer_key = "fixture-observer-a".to_owned();
        feed.expect_get(RecordedGet {
            access_key: observer_key.clone(),
            path: "/api/v5/account/instruments".into(),
            required_query: vec![("instType".into(), "SWAP".into())],
            raw_response: envelope(json!([{
                "instType":"SWAP","instId":"BTC-USDT-SWAP",
                "state":"live","lever":"20"
            }])),
        });
        for _ in 0..2 {
            feed.expect_get(RecordedGet {
                access_key: observer_key.clone(),
                path: "/api/v5/account/leverage-info".into(),
                required_query: vec![
                    ("instId".into(), "BTC-USDT-SWAP".into()),
                    ("mgnMode".into(), "cross".into()),
                ],
                raw_response: envelope(json!([
                    {"instId":"BTC-USDT-SWAP","mgnMode":"cross","posSide":"long","lever":"5"},
                    {"instId":"BTC-USDT-SWAP","mgnMode":"cross","posSide":"short","lever":"5"}
                ])),
            });
            feed.expect_get(RecordedGet {
                access_key: observer_key.clone(),
                path: "/api/v5/account/trade-fee".into(),
                required_query: vec![
                    ("instType".into(), "SWAP".into()),
                    ("instFamily".into(), "BTC-USDT".into()),
                ],
                raw_response: envelope(json!([{
                    "instType":"SWAP","level":"Lv1","ts":stamp,
                    "feeGroup":[{"groupId":"4","maker":"0.0005","taker":"0.0005"}]
                }])),
            });
        }
        let capabilities = observer
            .trading_capabilities(&rules, okx_api::MarginMode::Cross)
            .await
            .expect("production account capability capture");
        assert!(capabilities.instrument.available_to_account);
        assert_eq!(
            capabilities.instrument.account_max_leverage.as_deref(),
            Some("20")
        );
        assert_eq!(capabilities.account.position_mode, "long_short_mode");
        assert_eq!(capabilities.account.api_key_permissions, vec!["read_only"]);
        assert_eq!(
            capabilities.account.account_uid_fingerprint,
            okx_api::account_uid_fingerprint("account-001")
        );
        assert_eq!(capabilities.configured_leverage.len(), 2);
        let rate = capabilities.fee_schedule.unwrap();
        assert_eq!(rate.maker_rate, "0.0005");
        assert_eq!(rate.taker_rate, "0.0005");
        assert!(rate.exact_for_instrument);
        assert_eq!(rate.instrument_id, "BTC-USDT-SWAP");
        let selected = observer
            .configured_leverage("BTC-USDT-SWAP", okx_api::MarginMode::Cross, "long")
            .await
            .unwrap();
        assert_eq!(selected, "5");
        let fees = observer.fee_schedule(&rules).await.unwrap();
        assert_eq!(fees.taker_rate, "0.0005");
        assert_eq!(feed.unconsumed_reads(), 0);
        // Neither cached account configuration nor a previous successful
        // normalization permits using exhausted signed financial input.
        assert!(observer.fee_schedule(&rules).await.is_err());
        assert_eq!(feed.unconsumed_reads(), 0);
        let (_other, other_clients) = prepared("b", feed.clone(), budget);
        let other = crate::account_bootstrap::AccountBootstrapper::new(other_clients.observer);
        assert!(other.fee_schedule(&rules).await.is_err());
        assert!(feed.outbound_posts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn recorded_clock_responses_are_finite_and_raw_samples_keep_their_bytes() {
        use super::recorded_support::RecordedAccountHttp;
        use okx_api::HttpTransport;
        let feed = RecordedAccountHttp::default();
        let request = || {
            reqwest::Client::new()
                .get("https://www.okx.com/api/v5/public/time")
                .build()
                .unwrap()
        };
        let deadline = || Instant::now() + std::time::Duration::from_secs(1);
        let old = br#"{"code":"0","msg":"","data":[{"ts":"1000"}]}"#;
        feed.expect_public_clock(old.to_vec());
        feed.expect_current_public_clock();
        assert_eq!(feed.send(request(), deadline()).await.unwrap().body, old);
        let before = jiff::Timestamp::now().as_millisecond();
        let response = feed.send(request(), deadline()).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        let observed: i64 = body["data"][0]["ts"].as_str().unwrap().parse().unwrap();
        assert!((before..=jiff::Timestamp::now().as_millisecond()).contains(&observed));
        assert_eq!(feed.unconsumed_public_clock(), 0);
        assert!(feed.send(request(), deadline()).await.is_err());
        assert_eq!(feed.requests.lock().unwrap().len(), 2);
    }

    /// Exercise the actual signed OKX adapter's POST through the raw
    /// transport boundary. A mismatched request cannot consume a response,
    /// and the response is not an invented execution or a fill.
    #[tokio::test]
    async fn recorded_executor_post_requires_exact_request_and_consumes_once() {
        use super::recorded_support::{RecordedAccountHttp, RecordedPost};
        use okx_api::{
            ApiOrderSide, ApiOrderType, ApiPositionSide, ApiTradeMode, Credentials, MutationTiming,
            OkxRestClient, PlaceOrderRequest, TradeApi,
        };
        let feed = Arc::new(RecordedAccountHttp::default());
        let env = OkxEnvironment::new(okx_api::Region::Global, false);
        let credentials = Credentials::new(
            "fixture-executor-a".into(),
            "executor-secret".into(),
            "pass".into(),
        )
        .unwrap();
        let client =
            OkxRestClient::with_http_transport(env, credentials, RateBudget::new(), feed.clone())
                .unwrap();
        let trade = TradeApi::new(client);
        let request = PlaceOrderRequest {
            instrument_id: "BTC-USDT-SWAP".into(),
            trade_mode: ApiTradeMode::Cross,
            client_order_id: "recordedOrder123".into(),
            side: ApiOrderSide::Buy,
            position_side: ApiPositionSide::Long,
            reduce_only: None,
            order_type: ApiOrderType::Limit,
            size: "0.30".into(),
            price: "1000".into(),
            attached_algo_orders: vec![],
        };
        let mut expected = serde_json::to_value(&request).unwrap();
        expected["clOrdId"] = "__REQUEST_CL_ORD_ID__".into();
        feed.expect_post(RecordedPost {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order".into(),
            expected_body: expected,
            raw_response: br#"{"code":"0","msg":"","data":[{"ordId":"123456","clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}]}"#.to_vec(),
        });
        let timestamp = u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap();
        let timing = MutationTiming::from_exchange_time_ms(timestamp, 2_000).unwrap();
        let mut wrong = request.clone();
        wrong.size = "0.40".into();
        let mismatch = trade.place_order(&wrong, &timing).await.unwrap_err();
        assert!(
            mismatch
                .to_string()
                .contains("TRANSCRIPT_POST_BODY_MISMATCH")
        );
        assert_eq!(
            feed.unconsumed_posts(),
            1,
            "mismatch must not advance transcript"
        );
        let response = trade.place_order(&request, &timing).await.unwrap();
        assert_eq!(response.data.len(), 1);
        assert_eq!(response.data[0].order_id, "123456");
        assert_eq!(response.data[0].client_order_id, request.client_order_id);
        assert_eq!(feed.unconsumed_posts(), 0);
        let exhausted = trade.place_order(&request, &timing).await.unwrap_err();
        assert!(exhausted.to_string().contains("TRANSCRIPT_UNEXPECTED_POST"));
        assert_eq!(
            feed.outbound_posts.lock().unwrap().len(),
            3,
            "all possible sends, including rejected/repeated, must be observable"
        );
    }

    #[tokio::test]
    async fn recorded_cash_stop_post_requires_exact_body_and_is_consumed_once() {
        use super::recorded_support::{RecordedAccountHttp, RecordedPost};
        use okx_api::{CashStopOrderRequest, Credentials, MutationTiming, OkxRestClient, TradeApi};
        let feed = Arc::new(RecordedAccountHttp::default());
        let client = OkxRestClient::with_http_transport(
            OkxEnvironment::new(okx_api::Region::Global, false),
            Credentials::new(
                "fixture-executor-a".into(),
                "executor-secret".into(),
                "pass".into(),
            )
            .unwrap(),
            RateBudget::new(),
            feed.clone(),
        )
        .unwrap();
        let trade = TradeApi::new(client);
        let request =
            CashStopOrderRequest::new("BTC-USDT", "cashstop001", Decimal::ONE, Decimal::from(90))
                .unwrap();
        feed.expect_post(RecordedPost {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order-algo".into(),
            expected_body: serde_json::json!({
                "instId":"BTC-USDT","tdMode":"cash","side":"sell","ordType":"conditional",
                "sz":"1","tradeQuoteCcy":"USDT","algoClOrdId":"cashstop001",
                "slTriggerPx":"90","slTriggerPxType":"last","slOrdPx":"-1"
            }),
            raw_response: br#"{"code":"0","msg":"","data":[{"algoId":"123","algoClOrdId":"cashstop001","sCode":"0"}]}"#.to_vec(),
        });
        let at = u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap();
        let timing = MutationTiming::from_exchange_time_ms(at, 2_000).unwrap();
        let plan = trade.admit_cash_stop_order(&request).unwrap();
        let result = trade
            .place_cash_stop_order_after_admission(&request, &timing, &plan)
            .await
            .unwrap();
        assert_eq!(result.data.len(), 1);
        assert_eq!(result.data[0].algo_order_id, "123");
        assert_eq!(result.data[0].client_order_id, "cashstop001");
        assert_eq!(feed.unconsumed_posts(), 0);
        let read = trade.algo_order_by_client_id("cashstop001").await;
        assert!(
            read.is_err(),
            "ACK cannot invent an independent live stop GET"
        );
        let replay = trade
            .place_cash_stop_order_after_admission(&request, &timing, &plan)
            .await;
        assert!(replay.is_err());
        assert_eq!(feed.outbound_posts.lock().unwrap().len(), 2);
    }

    /// A nonempty recorded fill page enters the real OKX history decoder.
    /// Consumed external evidence cannot silently turn into a fresh empty page.
    #[tokio::test]
    async fn recorded_financial_history_page_is_raw_one_use_and_fail_closed() {
        use super::recorded_support::{RecordedAccountHttp, RecordedGet};
        use okx_api::{AccountHistoryApi, Credentials, OkxRestClient};
        let feed = Arc::new(RecordedAccountHttp::default());
        feed.expect_get(RecordedGet {
            access_key: "fixture-observer-a".into(),
            path: "/api/v5/trade/fills-history".into(),
            required_query: vec![("instType".into(), "SWAP".into())],
            raw_response: br#"{"code":"0","msg":"","data":[{"instType":"SWAP","instId":"BTC-USDT-SWAP","tradeId":"10001","ordId":"20001","clOrdId":"order123","billId":"30001","subType":"1","side":"buy","posSide":"long","fillPx":"1000","fillSz":"0.12","fee":"-0.0006","feeCcy":"USDT","ts":"1793460000000"}]}"#.to_vec(),
        });
        let client = OkxRestClient::with_http_transport(
            OkxEnvironment::new(okx_api::Region::Global, false),
            Credentials::new(
                "fixture-observer-a".into(),
                "observer-secret".into(),
                "pass".into(),
            )
            .unwrap(),
            RateBudget::new(),
            feed.clone(),
        )
        .unwrap();
        let api = AccountHistoryApi::new(client);
        let end = jiff::Timestamp::now().as_millisecond();
        let rows = api
            .fills_history_page("SWAP", end - 60_000, end, None)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].fill_size, "0.12");
        assert_eq!(rows[0].fee, "-0.0006");
        assert_eq!(feed.unconsumed_reads(), 0);
        let exhausted = api
            .fills_history_page("SWAP", end - 60_000, end, None)
            .await
            .unwrap_err();
        assert!(
            exhausted
                .to_string()
                .contains("TRANSCRIPT_SOURCE_PAGE_UNEXPECTED_OR_EXHAUSTED"),
            "unrecorded extra source pages must not become empty proof: {exhausted}"
        );
    }

    /// The original public account capture, not a fixture-set "fresh" flag.
    #[tokio::test]
    async fn recorded_ws_login_business_ack_and_six_history_pages_capture_both_sql_accounts() {
        use super::recorded_support::{
            RecordedAccountHttp, RecordedWsConnector, prepared_with_socket,
        };
        let temp = native_root().await;
        let budget = RateBudget::new();
        let (registry, owner) =
            AccountRuntimeRegistry::open_native_catalog(&temp, budget.clone(), "")
                .await
                .unwrap();
        let http = Arc::new(RecordedAccountHttp::default());
        let mut sockets = Vec::new();
        for label in ["a", "b"] {
            let ws = Arc::new(RecordedWsConnector::default());
            let (config, clients) =
                prepared_with_socket(label, http.clone(), ws.clone(), budget.clone());
            registry
                .connect_prepared(config.clone(), clients)
                .await
                .unwrap();
            let account = registry.resolve(&config.account_key.wire()).await.unwrap();
            assert_eq!(
                account.execution.store.scope().0.installation_id(),
                registry.installation_id()
            );
            sockets.push(ws);
        }
        for (label, ws) in ["a", "b"].into_iter().zip(&sockets) {
            let account = registry.resolve(&format!("fixture-{label}")).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(12), async {
                loop {
                    let status = account.private_ws.status().await;
                    let completed = account.source_capture_health.read().await.last_success_ms;
                    if status.logged_in
                        && status.subscriptions_complete
                        && status.algo_subscription_ready
                        && status.account_data_seen
                        && status.positions_data_seen
                        && account.source_identity_ready().await
                        && completed.is_some()
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("real source capture did not converge from recorded frames");
            {
                let sent = ws.sent.lock().unwrap();
                assert_eq!(sent.iter().filter(|v| v["op"] == "login").count(), 2);
                assert_eq!(sent.iter().filter(|v| v["op"] == "subscribe").count(), 2);
            }
            let scope = account.configuration.account_key.wire();
            let recorded = (
                owner
                    .source_cursor(
                        std::time::Instant::now() + std::time::Duration::from_secs(10),
                        scope.clone(),
                        "fills".into(),
                        "SWAP".into(),
                    )
                    .await
                    .unwrap(),
                owner
                    .source_cursor(
                        std::time::Instant::now() + std::time::Duration::from_secs(10),
                        scope,
                        "bills".into(),
                        "account".into(),
                    )
                    .await
                    .unwrap(),
            );
            assert!(recorded.0.is_some(), "SWAP history source not committed");
            assert!(recorded.1.is_some(), "bills history source not committed");
            assert_eq!(recorded.0.unwrap().coverage_gaps, "");
            assert_eq!(recorded.1.unwrap().coverage_gaps, "");
        }
        close_native(registry, owner).await;
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[tokio::test]
    async fn finance_staged_import_never_falls_back_to_old_trade_or_cloudflare_finance() {
        let root = root();
        initialize_installation(&root, "installation-test").unwrap();
        std::fs::create_dir_all(root.join("finance")).unwrap();
        std::fs::write(
            root.join("finance").join("finance.sqlite"),
            b"OFFLINE_NOT_AUTHORIZED",
        )
        .unwrap();
        // Even zero registered accounts cannot produce a legacy sender.
        assert!(
            AccountRuntimeRegistry::open_native_catalog(&root, RateBudget::new(), "")
                .await
                .is_err()
        );
        assert!(!root.join("accounts").exists());
        assert_eq!(
            std::fs::read(root.join("finance").join("finance.sqlite")).unwrap(),
            b"OFFLINE_NOT_AUTHORIZED"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn initialize_without_any_legacy_files() {
        let root = native_root().await;
        let (registry, owner) =
            AccountRuntimeRegistry::open_native_catalog(&root, RateBudget::new(), "")
                .await
                .unwrap();
        assert!(registry.list().await.is_empty());
        assert_eq!(registry.installation_id(), "installation-test");
        assert!(!root.join("accounts").exists());
        close_native(registry, owner).await;
        std::fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    async fn legacy_stop_claims_and_epochs_are_never_read() {
        let root = native_root().await;
        for name in [
            "execution-ledger.json",
            "production-policy.json",
            "strategy-epochs.json",
            "claims.json",
            "STOP",
        ] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        let (registry, owner) =
            AccountRuntimeRegistry::open_native_catalog(&root, RateBudget::new(), "")
                .await
                .unwrap();
        assert!(registry.list().await.is_empty());
        assert!(registry.failures().await.is_empty());
        assert!(!root.join("accounts").exists());
        close_native(registry, owner).await;
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn published_age_retains_source_timestamp_even_past_risk_ttl() {
        let source = "2026-10-28T20:00:00.000Z";
        let observed = jiff::Timestamp::from_str(source).unwrap().as_millisecond();
        assert_eq!(
            snapshot_age_at_publish_ms(source, observed + 4_999),
            Some(4_999)
        );
        assert_eq!(
            snapshot_age_at_publish_ms(source, observed + 5_001),
            Some(5_001)
        );
        assert_eq!(snapshot_age_at_publish_ms(source, observed - 1), Some(-1));
        assert_eq!(snapshot_age_at_publish_ms("invalid", observed), None);
    }

    #[test]
    fn source_failure_codes_are_bounded_and_do_not_expose_raw_errors() {
        assert_eq!(
            crate::source_capture::failure_code(&AgentError::FinancialCaptureTask(
                "PRIVATE_SOURCE_NOT_READY".into()
            )),
            "PRIVATE_SOURCE_NOT_READY"
        );
        assert_eq!(
            crate::source_capture::failure_code(&AgentError::FinancialCaptureTask(
                "API secret leaked: credential".into()
            )),
            "SOURCE_CAPTURE_FAILED"
        );
        assert_eq!(
            crate::source_capture::failure_code(&AgentError::Store(
                okx_trade_execution::StoreError::Invalid("SOURCE_CURSOR_REGRESSION")
            )),
            "SOURCE_CURSOR_REGRESSION"
        );
    }
    #[test]
    fn duplicate_writer_lease_rejected_across_aliases() {
        let root = root();
        let account = key();
        let first = acquire_identity_lease(&root, &account).unwrap();
        assert!(acquire_identity_lease(&root, &account).is_err());
        drop(first);
        assert!(acquire_identity_lease(&root, &account).is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn initialize_refuses_to_replace_installation() {
        let root = root();
        initialize_installation(&root, "installation-first").unwrap();
        assert!(initialize_installation(&root, "installation-second").is_err());
        let value = account_catalog_store::load(&root).unwrap();
        assert_eq!(value.installation_id, "installation-first");
        std::fs::remove_dir_all(root).unwrap();
    }
}
