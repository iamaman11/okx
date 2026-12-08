//! Bounded portfolio projections with a stable cross-account page cursor.
use crate::accounts::AccountRuntimeRegistry;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jiff::Timestamp;
use okx_ipc_contracts::{
    risk_authority::RiskBudgetSnapshot,
    trading::{PortfolioAction, PortfolioRequest},
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    query: String,
    time: i64,
    account: String,
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot: Option<String>,
}

type FinancialRisk = okx_trade_execution::FinancialRisk;
type NavWindow = okx_trade_execution::NavWindow;

// These projections are typed until the public IPC JSON boundary. Their wire
// fields intentionally match the original portfolio response, including
// explicit nulls for unavailable values and absent fields for other variants.
#[derive(Clone, Serialize)]
#[serde(untagged)]
enum ReadinessRow {
    Missing {
        account_requested: String,
        quality: &'static str,
        reason: &'static str,
        financial_risk: (),
    },
    SqlFailed {
        account: String,
        account_name: String,
        quality: &'static str,
        reason: &'static str,
        error: String,
        financial_risk: (),
    },
    Ready {
        account: String,
        account_name: String,
        t0: i64,
        financial_risk: FinancialRisk,
    },
}
impl ReadinessRow {
    fn snapshot_source(&self) -> (Option<&str>, Option<&str>, Option<&str>) {
        match self {
            Self::Missing {
                account_requested,
                reason,
                ..
            } => (None, Some(account_requested.as_str()), Some(*reason)),
            Self::SqlFailed {
                account, reason, ..
            } => (Some(account.as_str()), None, Some(*reason)),
            Self::Ready { account, .. } => (Some(account.as_str()), None, None),
        }
    }

    fn nav_complete(&self) -> bool {
        matches!(self, Self::Ready { financial_risk, .. } if financial_risk.nav_complete)
    }
}

#[derive(Serialize)]
struct HistoryRow {
    time: i64,
    account: String,
    account_name: String,
    component: String,
    amount: String,
    currency: String,
    strategy_instance: Option<String>,
    reference: String,
}

#[derive(Clone, Serialize)]
struct ComponentRow {
    kind: &'static str,
    environment: String,
    currency: String,
    component: String,
    amount: String,
}

#[derive(Clone, Serialize)]
struct AccountComponentRow {
    kind: &'static str,
    account_name: Option<String>,
    account: String,
    environment: String,
    strategy_instance: Option<String>,
    currency: String,
    component: String,
    amount: String,
    view: &'static str,
    additive_with_rollup: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
enum CoverageReason {
    #[serde(rename = "UNAVAILABLE_BEFORE_T0")]
    UnavailableBeforeT0,
    #[serde(rename = "MANUAL_USES_ACCOUNT_CAPITAL")]
    ManualUsesAccountCapital,
    #[serde(rename = "STRATEGY_CAPITAL_PROVENANCE_MISSING")]
    StrategyCapitalProvenanceMissing,
    #[serde(rename = "NAV_SOURCE_INCOMPLETE")]
    NavSourceIncomplete,
    #[serde(rename = "NAV_COVERAGE_INVALID")]
    NavCoverageInvalid,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum CapitalScope {
    Account,
    Strategy,
}

#[derive(Clone, Serialize)]
struct RequestedRange {
    start_ms: i64,
    end_ms: i64,
}

#[derive(Clone, Serialize)]
struct CoveredRange {
    start_ms: Option<i64>,
    end_ms: Option<i64>,
}

#[derive(Clone, Serialize)]
struct NavProjection {
    kind: &'static str,
    account: String,
    account_name: String,
    pnl_interpretation: &'static str,
    requested_range: RequestedRange,
    covered_range: CoveredRange,
    t0: i64,
    coverage_reason: Option<CoverageReason>,
    capital_scope: CapitalScope,
    additive_with_account_nav: bool,
    as_of_ms: Option<i64>,
    window: NavWindow,
}
impl NavProjection {
    fn coverage_complete(&self) -> bool {
        self.window.coverage == "COMPLETE"
            || (self.window.scope_id == "strategy:manual"
                && self.coverage_reason == Some(CoverageReason::ManualUsesAccountCapital))
    }

    fn diagnostic(&self) -> NavDiagnostic {
        NavDiagnostic {
            account: self.account.clone(),
            coverage_reason: self.coverage_reason,
            requested_range: self.requested_range.clone(),
            covered_range: self.covered_range.clone(),
            t0: self.t0,
            as_of_ms: self.as_of_ms,
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(untagged)]
enum SummaryRow {
    Component(ComponentRow),
    AccountComponent(AccountComponentRow),
    Nav(NavProjection),
}
impl SummaryRow {
    fn cursor_key(&self) -> String {
        match self {
            Self::Component(r) => {
                format!("component|{}|{}|{}", r.environment, r.currency, r.component)
            }
            Self::AccountComponent(r) => format!(
                "account_component|{}|{}|{}|{}|{}",
                r.account,
                r.environment,
                r.strategy_instance.as_deref().unwrap_or(""),
                r.currency,
                r.component
            ),
            Self::Nav(r) => format!(
                "nav|{}|{}|{}",
                r.account, r.window.scope_id, r.window.currency
            ),
        }
    }
}

#[derive(Serialize)]
struct NavDiagnostic {
    account: String,
    coverage_reason: Option<CoverageReason>,
    requested_range: RequestedRange,
    covered_range: CoveredRange,
    t0: i64,
    as_of_ms: Option<i64>,
}

#[derive(Serialize)]
struct CentralBudgetDiagnostic {
    central_budget: &'static str,
}

#[derive(Serialize)]
#[serde(untagged)]
enum SummaryDiagnostic {
    Readiness(ReadinessRow),
    Nav(NavDiagnostic),
    CentralBudget(CentralBudgetDiagnostic),
}

#[derive(Serialize)]
struct HistoryPage {
    rows: Vec<HistoryRow>,
    next_cursor: Option<String>,
    central_budget: Option<RiskBudgetSnapshot>,
    central_budget_error: Option<String>,
    as_of_ms: i64,
}

#[derive(Serialize)]
struct SummaryPage {
    rows: Vec<SummaryRow>,
    next_cursor: Option<String>,
    pagination_complete: bool,
    central_budget: Option<RiskBudgetSnapshot>,
    central_budget_error: Option<String>,
    account_count: usize,
    quality: &'static str,
    diagnostics: Vec<SummaryDiagnostic>,
    as_of_ms: i64,
}

#[derive(Serialize)]
#[serde(untagged)]
enum PortfolioBody {
    History(Box<HistoryPage>),
    Summary(Box<SummaryPage>),
}

#[derive(Serialize)]
#[serde(transparent)]
pub(crate) struct PortfolioResult(PortfolioBody);

impl PortfolioResult {
    pub(crate) fn quality(&self) -> okx_ipc_contracts::DataQuality {
        use okx_ipc_contracts::DataQuality;
        let partial = match &self.0 {
            PortfolioBody::History(page) => page.central_budget.is_none(),
            PortfolioBody::Summary(page) => page.quality != "complete",
        };
        if partial {
            DataQuality::Degraded
        } else {
            DataQuality::Fresh
        }
    }
}

#[cfg(test)]
fn to_wire_value<T: Serialize + ?Sized>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|e| e.to_string())
}
fn wire_size<T: Serialize + ?Sized>(row: &T) -> Result<usize, String> {
    serde_json::to_vec(row)
        .map(|encoded| encoded.len())
        .map_err(|e| e.to_string())
}
fn history_after(key: &str, cursor: Option<&Cursor>, from: i64) -> (i64, String) {
    match cursor {
        Some(c) if key < c.account.as_str() => (c.time, String::from("\u{10ffff}")),
        Some(c) if key == c.account => (c.time, c.id.clone()),
        Some(c) => (c.time, String::new()),
        None => (from.saturating_sub(1), String::new()),
    }
}
fn hash(v: &impl Serialize) -> Result<String, String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(v).map_err(|e| e.to_string())?)
    ))
}
/// Page cursors must refer to an unchanged logical summary; a fresh SQL/venue
/// point or newly reachable account invalidates the prior snapshot, not skips rows.
fn summary_snapshot(
    query: &str,
    rows: &[SummaryRow],
    readiness: &[ReadinessRow],
    central_budget_available: bool,
) -> Result<String, String> {
    // A summary cursor is ephemeral, not a financial journal identity.
    // Domain-separate the typed preimage so old cursors fail closed.
    let sources = readiness
        .iter()
        .map(ReadinessRow::snapshot_source)
        .collect::<Vec<_>>();
    hash(&(
        "portfolio-summary/v2",
        query,
        rows,
        sources,
        central_budget_available,
    ))
}

fn require_cursor_snapshot(cursor: Option<&Cursor>, snapshot: &str) -> Result<(), String> {
    if cursor.is_some_and(|c| c.snapshot.as_deref() != Some(snapshot)) {
        return Err("CURSOR_SNAPSHOT_CHANGED".into());
    }
    Ok(())
}
pub(crate) async fn portfolio(
    accounts: &Arc<AccountRuntimeRegistry>,
    request: &PortfolioRequest,
    trade: &crate::trade_service::TradeService,
) -> Result<PortfolioResult, String> {
    let central_budget = trade.risk_summary().await;
    let from = i64::try_from(request.start_ms).map_err(|_| "RANGE_OVERFLOW")?;
    let through = i64::try_from(request.end_ms).map_err(|_| "RANGE_OVERFLOW")?;
    let mut keys = BTreeSet::new();
    let mut missing = BTreeSet::new();
    let mut resolved = Vec::new();
    for account in &request.accounts {
        let Some(r) = accounts.resolve(account).await else {
            if request.action == PortfolioAction::History {
                // History must never advance a cursor past an unread account.
                return Err("ACCOUNT_UNAVAILABLE".into());
            }
            if !missing.insert(account.clone()) {
                return Err("DUPLICATE_ACCOUNT".into());
            }
            continue;
        };
        let key = r.configuration.account_key.wire();
        if !keys.insert(key.clone()) {
            return Err("DUPLICATE_ACCOUNT".into());
        }
        resolved.push((key, r));
    }
    resolved.sort_by(|a, b| a.0.cmp(&b.0));
    let query = hash(&(
        keys,
        &missing,
        from,
        through,
        &request.strategies,
        &request.currencies,
        &request.action,
    ))?;
    let cursor = request
        .cursor
        .as_ref()
        .map(|s| {
            URL_SAFE_NO_PAD
                .decode(s)
                .map_err(|_| "INVALID_CURSOR")
                .and_then(|bytes| {
                    serde_json::from_slice::<Cursor>(&bytes).map_err(|_| "INVALID_CURSOR")
                })
        })
        .transpose()?;
    if cursor
        .as_ref()
        .is_some_and(|c| c.query != query || c.time < from || c.time > through)
    {
        return Err("CURSOR_QUERY_MISMATCH".into());
    }
    if request.action == PortfolioAction::History
        && cursor
            .as_ref()
            .is_some_and(|c| !resolved.iter().any(|(key, _)| key == &c.account))
    {
        return Err("CURSOR_QUERY_MISMATCH".into());
    }
    let mut rows = Vec::new();
    let mut totals: BTreeMap<(String, String, String), Decimal> = BTreeMap::new();
    let mut attribution: BTreeMap<(String, String, Option<String>, String, String), Decimal> =
        BTreeMap::new();
    let mut account_names = BTreeMap::new();
    let mut finance_revisions = BTreeMap::new();
    let mut readiness = missing
        .into_iter()
        .map(|account_requested| ReadinessRow::Missing {
            account_requested,
            quality: "unavailable",
            reason: "ACCOUNT_UNAVAILABLE",
            financial_risk: (),
        })
        .collect::<Vec<_>>();
    let mut navigation = Vec::new();
    for (key, r) in resolved {
        let environment = match r.configuration.account_key.environment {
            okx_ipc_contracts::accounts::Environment::Real => "real",
            okx_ipc_contracts::accounts::Environment::Demo => "demo",
        };
        let alias = r.configuration.alias.clone();
        account_names.insert(key.clone(), alias.clone());
        let instances = request.strategies.clone().unwrap_or_default();
        let currencies = request.currencies.clone().unwrap_or_default();
        let history = request.action == PortfolioAction::History;
        let limit = usize::from(request.limit).min(50) + 1;
        let (after_time, after_id) = history_after(&key, cursor.as_ref(), from);
        let page = r
            .execution
            .store
            .finance_report(
                Instant::now() + Duration::from_secs(5),
                okx_trade_execution::FinanceReportQuery {
                    from,
                    through,
                    instances,
                    currencies,
                    view: if history {
                        okx_trade_execution::FinanceReportView::History {
                            after_time,
                            after_id,
                            limit,
                        }
                    } else {
                        okx_trade_execution::FinanceReportView::Summary
                    },
                },
            )
            .await;
        let page = match page {
            Ok(page) => page,
            Err(err) if !history => {
                readiness.push(ReadinessRow::SqlFailed {
                    account: key,
                    account_name: alias,
                    quality: "unavailable",
                    reason: "ACCOUNT_SQL_READ_FAILED",
                    error: err.to_string(),
                    financial_risk: (),
                });
                continue;
            }
            Err(err) => return Err(err.to_string()),
        };
        finance_revisions.insert(key.clone(), page.revision);
        for nav in page.nav {
            navigation.push(nav_projection(
                &key,
                &alias,
                nav,
                from,
                through,
                page.initialized_at,
            ));
        }
        readiness.push(ReadinessRow::Ready {
            account: key.clone(),
            account_name: alias.clone(),
            t0: page.initialized_at,
            financial_risk: page.financial_risk,
        });
        for entry in page.entries {
            rows.push((
                entry.time,
                key.clone(),
                entry.entry_id.clone(),
                HistoryRow {
                    time: entry.time,
                    account: key.clone(),
                    account_name: alias.clone(),
                    component: entry.component,
                    amount: entry.amount.normalize().to_string(),
                    currency: entry.currency,
                    strategy_instance: entry.instance_id,
                    reference: entry.entry_id,
                },
            ));
        }
        accumulate_finance(
            &key,
            environment,
            page.attribution,
            &mut totals,
            &mut attribution,
        )?;
    }
    if request.action == PortfolioAction::History {
        let history_snapshot = hash(&(query.as_str(), &finance_revisions))?;
        require_cursor_snapshot(cursor.as_ref(), &history_snapshot)?;
        rows.sort_by(|a, b| (&a.0, &a.1, &a.2).cmp(&(&b.0, &b.1, &b.2)));
        let more = rows.len() > usize::from(request.limit).min(50);
        rows.truncate(usize::from(request.limit).min(50));
        let mut output = Vec::new();
        let mut last = None;
        let mut bytes = 0;
        let mut truncated = false;
        for (time, account, id, row) in rows {
            let size = wire_size(&row)?;
            if bytes + size > 7000 {
                if output.is_empty() {
                    return Err("HISTORY_ROW_TOO_LARGE".into());
                }
                truncated = true;
                break;
            }
            bytes += size;
            last = Some(Cursor {
                query: query.clone(),
                time,
                account,
                id,
                snapshot: Some(history_snapshot.clone()),
            });
            output.push(row);
        }
        let next = if more || truncated {
            last.map(|c| serde_json::to_vec(&c).map(|v| URL_SAFE_NO_PAD.encode(v)))
                .transpose()
                .map_err(|e| e.to_string())?
        } else {
            None
        };
        let (central_budget, central_budget_error) = match central_budget {
            Ok(budget) => (Some(budget), None),
            Err(error) => (None, Some(error)),
        };
        let page = HistoryPage {
            rows: output,
            next_cursor: next,
            central_budget,
            central_budget_error,
            as_of_ms: Timestamp::now().as_millisecond(),
        };
        Ok(PortfolioResult(PortfolioBody::History(Box::new(page))))
    } else {
        let mut all = totals
            .into_iter()
            .map(|((environment, currency, component), amount)| {
                SummaryRow::Component(ComponentRow {
                    kind: "component",
                    environment,
                    currency,
                    component,
                    amount: amount.normalize().to_string(),
                })
            })
            .collect::<Vec<_>>();
        all.extend(attribution.into_iter().map(
            |((account, environment, instance, currency, component), amount)| {
                let view = if okx_trade_execution::finance::FinanceComponentScope::of(&component)
                    == okx_trade_execution::finance::FinanceComponentScope::StrategyOnly
                {
                    "strategy_only"
                } else {
                    "detail_of_environment_component"
                };
                SummaryRow::AccountComponent(AccountComponentRow {
                    kind: "account_component",
                    account_name: account_names.get(&account).cloned(),
                    account,
                    environment,
                    strategy_instance: instance,
                    currency,
                    component,
                    amount: amount.normalize().to_string(),
                    view,
                    additive_with_rollup: false,
                })
            },
        ));
        all.extend(navigation.iter().cloned().map(SummaryRow::Nav));
        let snapshot = summary_snapshot(&query, &all, &readiness, central_budget.is_ok())?;
        if cursor.as_ref().is_some_and(|c| c.account != "summary") {
            return Err("INVALID_CURSOR".into());
        }
        require_cursor_snapshot(cursor.as_ref(), &snapshot)?;
        let last_id = cursor.as_ref().map(|c| c.id.as_str()).unwrap_or("");
        let mut ordered = all
            .into_iter()
            .map(|row| (summary_key(&row), row))
            .filter(|(key, _)| key.as_str() > last_id)
            .collect::<Vec<_>>();
        ordered.sort_by(|a, b| a.0.cmp(&b.0));
        let total = ordered.len();
        let mut output = Vec::new();
        let mut bytes = 0;
        let mut last = None;
        for (key, row) in ordered.into_iter().take(usize::from(request.limit).min(50)) {
            let size = wire_size(&row)?;
            if bytes + size > 5500 {
                if output.is_empty() {
                    return Err("SUMMARY_ROW_TOO_LARGE".into());
                }
                break;
            }
            bytes += size;
            last = Some(key);
            output.push(row);
        }
        let next = if output.len() < total {
            last.map(|id| {
                serde_json::to_vec(&Cursor {
                    query,
                    time: from,
                    account: "summary".into(),
                    id,
                    snapshot: Some(snapshot.clone()),
                })
                .map(|v| URL_SAFE_NO_PAD.encode(v))
            })
            .transpose()
            .map_err(|e| e.to_string())?
        } else {
            None
        };
        let complete = summary_is_complete(
            &readiness,
            &navigation,
            central_budget.is_ok(),
            next.is_none(),
        );
        let diagnostics =
            summary_diagnostics(&readiness, &navigation, central_budget.as_ref().err());
        let (central_budget, central_budget_error) = match central_budget {
            Ok(budget) => (Some(budget), None),
            Err(error) => (None, Some(error)),
        };
        let page = SummaryPage {
            rows: output,
            pagination_complete: next.is_none(),
            next_cursor: next,
            central_budget,
            central_budget_error,
            account_count: readiness.len(),
            quality: if complete { "complete" } else { "partial" },
            diagnostics,
            as_of_ms: Timestamp::now().as_millisecond(),
        };
        Ok(PortfolioResult(PortfolioBody::Summary(Box::new(page))))
    }
}

type AccountFinance = okx_trade_execution::FinanceAttribution;
type EnvironmentTotals = BTreeMap<(String, String, String), Decimal>;
type AccountDetails = BTreeMap<(String, String, Option<String>, String, String), Decimal>;

/// A detail is a partition of account economic facts, not an additional
/// amount to add to the environment rollup or to NAV.
fn accumulate_finance(
    account: &str,
    environment: &str,
    scoped: AccountFinance,
    totals: &mut EnvironmentTotals,
    details: &mut AccountDetails,
) -> Result<(), String> {
    for ((instance, currency, component), amount) in scoped {
        use okx_trade_execution::finance::FinanceComponentScope;
        match FinanceComponentScope::of(&component) {
            FinanceComponentScope::Account => {
                let sum = totals
                    .entry((environment.to_owned(), currency.clone(), component.clone()))
                    .or_default();
                *sum = sum.checked_add(amount).ok_or("MONEY_OVERFLOW")?;
            }
            FinanceComponentScope::StrategyOnly => {
                if instance.as_deref().is_none_or(str::is_empty) {
                    return Err("STRATEGY_FINANCE_OWNER_REQUIRED".into());
                }
            }
        }
        details.insert(
            (
                account.to_owned(),
                environment.to_owned(),
                instance,
                currency,
                component,
            ),
            amount,
        );
    }
    Ok(())
}

fn nav_projection(
    account: &str,
    account_name: &str,
    nav: NavWindow,
    from: i64,
    through: i64,
    t0: i64,
) -> NavProjection {
    let manual = nav.scope_id == "strategy:manual";
    let coverage_reason = match nav.coverage.as_str() {
        "COMPLETE" => None,
        "UNAVAILABLE_BEFORE_T0" => Some(CoverageReason::UnavailableBeforeT0),
        "NOT_APPLICABLE" if manual => Some(CoverageReason::ManualUsesAccountCapital),
        "PARTIAL" if nav.scope_id.starts_with("strategy:") => {
            Some(CoverageReason::StrategyCapitalProvenanceMissing)
        }
        "PARTIAL" => Some(CoverageReason::NavSourceIncomplete),
        _ => Some(CoverageReason::NavCoverageInvalid),
    };
    NavProjection {
        kind: "nav",
        account: account.to_owned(),
        account_name: account_name.to_owned(),
        pnl_interpretation: "equity_change_less_external_flows_includes_valuation_fx_not_necessarily_realized_trade_pnl",
        requested_range: RequestedRange {
            start_ms: from,
            end_ms: through,
        },
        covered_range: CoveredRange {
            start_ms: nav.opening_as_of,
            end_ms: nav.current_as_of,
        },
        t0,
        coverage_reason,
        capital_scope: if manual || !nav.scope_id.starts_with("strategy:") {
            CapitalScope::Account
        } else {
            CapitalScope::Strategy
        },
        additive_with_account_nav: false,
        as_of_ms: nav.current_as_of,
        window: nav,
    }
}

fn summary_is_complete(
    readiness: &[ReadinessRow],
    navigation: &[NavProjection],
    central_budget_available: bool,
    pagination_complete: bool,
) -> bool {
    !navigation.is_empty()
        && central_budget_available
        && pagination_complete
        && readiness.iter().all(ReadinessRow::nav_complete)
        && navigation.iter().all(NavProjection::coverage_complete)
}

fn summary_diagnostics(
    readiness: &[ReadinessRow],
    navigation: &[NavProjection],
    central_budget_error: Option<&String>,
) -> Vec<SummaryDiagnostic> {
    let mut diagnostics = readiness
        .iter()
        .filter(|r| !r.nav_complete())
        .take(4)
        .cloned()
        .map(SummaryDiagnostic::Readiness)
        .collect::<Vec<_>>();
    diagnostics.extend(
        navigation
            .iter()
            .filter(|row| !row.coverage_complete())
            .take(4)
            .map(|row| SummaryDiagnostic::Nav(row.diagnostic())),
    );
    if central_budget_error.is_some() {
        diagnostics.push(SummaryDiagnostic::CentralBudget(CentralBudgetDiagnostic {
            central_budget: "UNAVAILABLE",
        }));
    }
    diagnostics.truncate(4);
    diagnostics
}
fn summary_key(value: &SummaryRow) -> String {
    value.cursor_key()
}
#[cfg(test)]
mod contract_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use okx_trade_execution::{
        AccountMeta, AccountStore, Bill, FinanceEntry, IngestPage, OpeningSnapshot,
    };
    #[test]
    fn futures_strategy_attribution_does_not_inflate_account_cash() {
        let component = okx_trade_execution::finance::FUTURES_STRATEGY_PNL_COMPONENT;
        let scoped = [
            (
                (None, "USDT".into(), "REALIZED_PNL".into()),
                Decimal::from(20),
            ),
            (
                (Some("a".into()), "USDT".into(), component.into()),
                Decimal::from(30),
            ),
            (
                (Some("b".into()), "USDT".into(), component.into()),
                Decimal::from(-10),
            ),
        ]
        .into_iter()
        .collect();
        let mut totals = EnvironmentTotals::new();
        let mut details = AccountDetails::new();
        accumulate_finance("account-a", "real", scoped, &mut totals, &mut details).unwrap();
        assert_eq!(totals.len(), 1);
        assert_eq!(
            totals[&("real".into(), "USDT".into(), "REALIZED_PNL".into())],
            Decimal::from(20)
        );
        assert_eq!(details.len(), 3);
        assert_eq!(
            details[&(
                "account-a".into(),
                "real".into(),
                Some("a".into()),
                "USDT".into(),
                component.into(),
            )],
            Decimal::from(30)
        );
    }

    #[test]
    fn sql_interruption_phase_preserves_other_storage_errors() {
        let interrupted = okx_trade_execution::StoreError::Sql(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
            None,
        ));
        assert_eq!(
            interrupted
                .with_interruption_stage("ACCOUNT_SQL_PORTFOLIO_NAV_INTERRUPTED")
                .to_string(),
            "ACCOUNT_SQL_PORTFOLIO_NAV_INTERRUPTED"
        );
        let unrelated = okx_trade_execution::StoreError::Invalid("ACCOUNT_WRITER_ALREADY_RUNNING");
        assert_eq!(
            unrelated
                .with_interruption_stage("ACCOUNT_SQL_PORTFOLIO_NAV_INTERRUPTED")
                .to_string(),
            "ACCOUNT_WRITER_ALREADY_RUNNING"
        );
    }
    fn store(account: &str) -> AccountStore {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).unwrap();
        let path =
            std::env::temp_dir().join(format!("portfolio-{:x}.sqlite", u128::from_le_bytes(nonce)));
        let opening = OpeningSnapshot {
            opening_equity_usd: Decimal::from(100),
            source_ref: "flat".into(),
            observed_at: 1,
            positions: 0,
            orders: 0,
            conditional_orders: 0,
            liabilities: Decimal::ZERO,
            balances: vec![("USD".into(), Decimal::from(100))],
        };
        let meta = AccountMeta {
            account_key: account.into(),
            installation_id: "fixture-installation".into(),
            initialized_at: 1,
            opening_source: "flat".into(),
            initialize_operation_id: "fixture-operation".into(),
            release_id: "fixture".into(),
        };
        let mut store = AccountStore::initialize_flat(path, meta, &opening).unwrap();
        let mut page = IngestPage::default();
        for (time, id) in [(9, "before"), (10, "a"), (10, "b"), (11, "after")] {
            page.finance.push(FinanceEntry {
                entry_id: id.into(),
                economic_event_key: format!("{account}:{id}"),
                component: "FEE".into(),
                allocation_leg: "account".into(),
                amount: -Decimal::ONE,
                currency: "USD".into(),
                instance_id: None,
                source_ref: "source".into(),
                time,
                reverses_entry_id: None,
            });
        }
        store.ingest_page(&page).unwrap();
        store
    }
    fn fixture_scoped_finance(account: &mut AccountStore, amounts: [i64; 3]) -> AccountFinance {
        use okx_trade_execution::StrategyInstance;
        for id in ["momentum", "mean_reversion"] {
            account
                .mutate_instance(
                    &format!("create-{id}"),
                    "definition-fixture",
                    "create",
                    &StrategyInstance {
                        instance_id: id.into(),
                        definition_id: id.into(),
                        definition_version: "1".into(),
                        parameters: "{}".into(),
                        enabled: false,
                        policy_revision: 1,
                        budget: Decimal::from(10),
                        last_decision_key: None,
                    },
                    None,
                    2,
                )
                .unwrap();
        }
        let mut page = IngestPage::default();
        for (n, (instance, amount)) in [
            (Some("momentum"), amounts[0]),
            (Some("mean_reversion"), amounts[1]),
            (None, amounts[2]),
        ]
        .into_iter()
        .enumerate()
        {
            // A strategy result must cite a durable venue source. The
            // unattributed residual is not claimed by any strategy.
            let source_ref = if let Some(instance_id) = instance {
                let bill_id = format!("fixture-{instance_id}-{n}");
                let source = format!("bill:{bill_id}");
                page.bills.push(Bill {
                    bill_id,
                    kind: "REALIZED_PNL".into(),
                    time: 12,
                    amount: Decimal::from(amount),
                    currency: "USD".into(),
                    economic_event_key: source.clone(),
                });
                source
            } else {
                "verified-exchange-fixture".into()
            };
            page.finance.push(FinanceEntry {
                entry_id: format!("fact-{n}"),
                economic_event_key: if instance.is_some() {
                    source_ref.clone()
                } else {
                    format!("economic-{n}")
                },
                component: "REALIZED_PNL".into(),
                allocation_leg: instance.unwrap_or("unattributed").into(),
                amount: Decimal::from(amount),
                currency: "USD".into(),
                instance_id: instance.map(str::to_owned),
                source_ref,
                time: 12,
                reverses_entry_id: None,
            });
        }
        account.ingest_page(&page).unwrap();
        // Replayed venue evidence is idempotent, not a second financial leg.
        account.ingest_page(&page).unwrap();
        account
            .finance_attribution_filtered(12, 12, &[], &["USD".into()])
            .unwrap()
    }

    fn ready(account: &str) -> ReadinessRow {
        ReadinessRow::Ready {
            account: account.into(),
            account_name: "Acceptance".into(),
            t0: 1,
            financial_risk: FinancialRisk {
                daily_loss_usd: Decimal::ZERO,
                drawdown_ratio: Decimal::ZERO,
                nav_complete: true,
                source_as_of: 1,
            },
        }
    }

    fn component(environment: &str, amount: &str) -> SummaryRow {
        SummaryRow::Component(ComponentRow {
            kind: "component",
            environment: environment.into(),
            currency: "USD".into(),
            component: "FEE".into(),
            amount: amount.into(),
        })
    }

    fn nav_row(account: &str, scope: &str, coverage: &str) -> NavProjection {
        nav_projection(
            account,
            "Acceptance",
            NavWindow {
                scope_id: scope.into(),
                currency: "USD".into(),
                opening_equity: None,
                current_equity: None,
                flows: None,
                pnl: None,
                opening_as_of: None,
                current_as_of: None,
                coverage: coverage.into(),
            },
            1,
            10,
            1,
        )
    }

    #[test]
    fn two_accounts_two_strategies_conserve_real_demo_and_unattributed_money() {
        let mut real = store("okx:real:uid-a");
        let mut demo = store("okx:demo:uid-b");
        let mut totals = EnvironmentTotals::new();
        let mut details = AccountDetails::new();
        accumulate_finance(
            "okx:real:uid-a",
            "real",
            fixture_scoped_finance(&mut real, [10, 5, -2]),
            &mut totals,
            &mut details,
        )
        .unwrap();
        accumulate_finance(
            "okx:demo:uid-b",
            "demo",
            fixture_scoped_finance(&mut demo, [7, -1, 4]),
            &mut totals,
            &mut details,
        )
        .unwrap();
        assert_eq!(totals.len(), 2);
        assert_eq!(
            totals[&("real".into(), "USD".into(), "REALIZED_PNL".into())],
            Decimal::from(13)
        );
        assert_eq!(
            totals[&("demo".into(), "USD".into(), "REALIZED_PNL".into())],
            Decimal::from(10)
        );
        assert_eq!(details.len(), 6);
        for (env, expected) in [("real", Decimal::from(13)), ("demo", Decimal::from(10))] {
            let detail_sum: Decimal = details
                .iter()
                .filter(|((_, e, _, _, _), _)| e == env)
                .map(|(_, amount)| amount)
                .copied()
                .sum();
            assert_eq!(detail_sum, expected);
        }
        assert_eq!(
            details[&(
                "okx:real:uid-a".into(),
                "real".into(),
                None,
                "USD".into(),
                "REALIZED_PNL".into(),
            )],
            Decimal::from(-2)
        );
        // Risk budgets are not financial facts or additional capital.
        assert_eq!(
            real.instance("momentum").unwrap().unwrap().budget,
            Decimal::from(10)
        );
        assert_eq!(
            demo.instance("momentum").unwrap().unwrap().budget,
            Decimal::from(10)
        );
        assert_eq!(
            real.finance_totals_filtered(12, 12, &[], &[]).unwrap()
                [&("USD".into(), "REALIZED_PNL".into())],
            Decimal::from(13)
        );
        assert_eq!(
            demo.finance_totals_filtered(12, 12, &[], &[]).unwrap()
                [&("USD".into(), "REALIZED_PNL".into())],
            Decimal::from(10)
        );
    }

    #[test]
    fn cross_account_cursor_preserves_all_equal_timestamp_rows() {
        let accounts = vec![("A", store("A")), ("B", store("B")), ("C", store("C"))];
        let mut cursor = None;
        let mut all = Vec::new();
        for _ in 0..16 {
            let mut rows = Vec::new();
            for (key, store) in &accounts {
                let (t, id) = history_after(key, cursor.as_ref(), 1);
                for e in store
                    .finance_history_filtered(1, 20, t, &id, 3, &[], &[])
                    .unwrap()
                {
                    rows.push((e.time, key.to_string(), e.entry_id));
                }
            }
            rows.sort();
            rows.truncate(2);
            if rows.is_empty() {
                break;
            }
            let last = rows.last().unwrap();
            cursor = Some(Cursor {
                query: "query".into(),
                time: last.0,
                account: last.1.clone(),
                id: last.2.clone(),
                snapshot: None,
            });
            all.extend(rows);
        }
        assert_eq!(all.len(), 12);
        assert_eq!(all.iter().collect::<BTreeSet<_>>().len(), 12);
        let same = all
            .iter()
            .filter(|r| r.0 == 10)
            .map(|r| format!("{}:{}", r.1, r.2))
            .collect::<Vec<_>>();
        assert_eq!(same, vec!["A:a", "A:b", "B:a", "B:b", "C:a", "C:b"]);
    }
    #[test]
    fn cross_account_resume_never_skips_later_accounts_at_boundary() {
        let c = Cursor {
            query: "q".into(),
            time: 10,
            account: "B".into(),
            id: "b".into(),
            snapshot: None,
        };
        assert_eq!(history_after("A", Some(&c), 1), (10, "\u{10ffff}".into()));
        assert_eq!(history_after("B", Some(&c), 1), (10, "b".into()));
        assert_eq!(history_after("C", Some(&c), 1), (10, String::new()));
    }

    #[test]
    fn four_accounts_preserve_strategy_and_unattributed_finance_isolation() {
        let specs = [
            ("okx:real:a", "real", [10, 5, -2], 13),
            ("okx:real:b", "real", [4, 2, -1], 5),
            ("okx:demo:c", "demo", [7, -1, 4], 10),
            ("okx:demo:d", "demo", [-4, 3, 2], 1),
        ];
        let mut totals = EnvironmentTotals::new();
        let mut details = AccountDetails::new();
        let mut stores = Vec::new();
        for (account, environment, components, expected) in specs {
            let mut s = store(account);
            let facts = fixture_scoped_finance(&mut s, components);
            assert_eq!(
                facts.values().copied().sum::<Decimal>(),
                Decimal::from(expected)
            );
            accumulate_finance(account, environment, facts, &mut totals, &mut details).unwrap();
            stores.push(s);
        }
        assert_eq!(stores.len(), 4);
        assert_eq!(details.len(), 12);
        assert_eq!(
            totals[&("real".into(), "USD".into(), "REALIZED_PNL".into())],
            Decimal::from(18)
        );
        assert_eq!(
            totals[&("demo".into(), "USD".into(), "REALIZED_PNL".into())],
            Decimal::from(11)
        );
        for (environment, expected) in [("real", Decimal::from(18)), ("demo", Decimal::from(11))] {
            let sum = details
                .iter()
                .filter(|((_, env, _, _, _), _)| env == environment)
                .map(|(_, value)| *value)
                .sum::<Decimal>();
            assert_eq!(sum, expected);
        }
        let before = stores[1]
            .finance_attribution_filtered(12, 12, &[], &[])
            .unwrap();
        // A new fact in account A must not alter account B or Demo financial truth.
        stores[0]
            .ingest_page(&IngestPage {
                finance: vec![FinanceEntry {
                    entry_id: "extra".into(),
                    economic_event_key: "extra".into(),
                    component: "REALIZED_PNL".into(),
                    allocation_leg: "unattributed".into(),
                    amount: Decimal::from(-3),
                    currency: "USD".into(),
                    instance_id: None,
                    source_ref: "verified-exchange-fixture".into(),
                    time: 13,
                    reverses_entry_id: None,
                }],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            stores[1]
                .finance_attribution_filtered(12, 12, &[], &[])
                .unwrap(),
            before
        );
        assert_eq!(
            stores[2].finance_totals_filtered(12, 13, &[], &[]).unwrap()
                [&("USD".into(), "REALIZED_PNL".into())],
            Decimal::from(10)
        );
        assert_eq!(
            stores[0].finance_totals_filtered(12, 13, &[], &[]).unwrap()
                [&("USD".into(), "REALIZED_PNL".into())],
            Decimal::from(10)
        );
    }

    #[test]
    fn typed_row_size_matches_public_json_and_rejects_legacy_summary_cursor() {
        let rows = vec![component("real", "13")];
        let readiness = vec![ready("okx:real:a")];
        let wire = to_wire_value(&rows[0]).unwrap();
        assert_eq!(
            wire_size(&rows[0]).unwrap(),
            serde_json::to_vec(&wire).unwrap().len()
        );
        let sources = readiness
            .iter()
            .map(ReadinessRow::snapshot_source)
            .collect::<Vec<_>>();
        let legacy = hash(&("request", to_wire_value(&rows).unwrap(), sources, true)).unwrap();
        let current = summary_snapshot("request", &rows, &readiness, true).unwrap();
        assert_ne!(legacy, current);
        let cursor = Cursor {
            query: "request".into(),
            time: 1,
            account: "summary".into(),
            id: "component|real|USD|REALIZED_PNL".into(),
            snapshot: Some(legacy),
        };
        assert_eq!(
            require_cursor_snapshot(Some(&cursor), &current),
            Err("CURSOR_SNAPSHOT_CHANGED".into())
        );
    }

    #[test]
    fn summary_cursor_rejects_changed_finance_or_account_availability() {
        let base = vec![component("real", "13")];
        let available = vec![ready("okx:real:a")];
        let snapshot = summary_snapshot("request", &base, &available, true).unwrap();
        let cursor = Cursor {
            query: "request".into(),
            time: 1,
            account: "summary".into(),
            id: "component|real|USD|REALIZED_PNL".into(),
            snapshot: Some(snapshot.clone()),
        };
        require_cursor_snapshot(Some(&cursor), &snapshot).unwrap();
        let changed = vec![component("real", "15")];
        let updated = summary_snapshot("request", &changed, &available, true).unwrap();
        assert_eq!(
            require_cursor_snapshot(Some(&cursor), &updated),
            Err("CURSOR_SNAPSHOT_CHANGED".into())
        );
        let missing = vec![ReadinessRow::Missing {
            account_requested: "a".into(),
            quality: "unavailable",
            reason: "ACCOUNT_UNAVAILABLE",
            financial_risk: (),
        }];
        let unavailable = summary_snapshot("request", &base, &missing, true).unwrap();
        assert_eq!(
            require_cursor_snapshot(Some(&cursor), &unavailable),
            Err("CURSOR_SNAPSHOT_CHANGED".into())
        );
        let old_token = Cursor {
            snapshot: None,
            ..cursor
        };
        assert_eq!(
            require_cursor_snapshot(Some(&old_token), &snapshot),
            Err("CURSOR_SNAPSHOT_CHANGED".into())
        );
    }

    #[test]
    fn late_backfilled_finance_invalidates_history_cursor_without_full_scan() {
        let mut a = store("okx:real:a");
        let b = store("okx:real:b");
        let mut revisions = BTreeMap::from([
            ("okx:real:a".to_owned(), a.finance_revision().unwrap()),
            ("okx:real:b".to_owned(), b.finance_revision().unwrap()),
        ]);
        let original = hash(&("request", &revisions)).unwrap();
        let cursor = Cursor {
            query: "request".into(),
            time: 10,
            account: "okx:real:a".into(),
            id: "b".into(),
            snapshot: Some(original.clone()),
        };
        require_cursor_snapshot(Some(&cursor), &original).unwrap();
        let mut page = IngestPage::default();
        page.finance.push(FinanceEntry {
            entry_id: "late-arrival".into(),
            economic_event_key: "late-arrival".into(),
            component: "FEE".into(),
            allocation_leg: "account".into(),
            amount: -Decimal::ONE,
            currency: "USD".into(),
            instance_id: None,
            source_ref: "venue-backfill".into(),
            time: 9,
            reverses_entry_id: None,
        });
        a.ingest_page(&page).unwrap();
        revisions.insert("okx:real:a".into(), a.finance_revision().unwrap());
        let updated = hash(&("request", &revisions)).unwrap();
        assert_eq!(
            require_cursor_snapshot(Some(&cursor), &updated),
            Err("CURSOR_SNAPSHOT_CHANGED".into())
        );
        // Replaying the same immutable economic fact is not a new revision.
        let before_replay = a.finance_revision().unwrap();
        a.ingest_page(&page).unwrap();
        assert_eq!(a.finance_revision().unwrap(), before_replay);
        assert_eq!(b.finance_revision().unwrap(), revisions["okx:real:b"]);
    }

    #[test]
    fn real_and_demo_components_have_distinct_summary_keys() {
        let real = component("real", "0");
        let demo = component("demo", "0");
        assert_ne!(summary_key(&real), summary_key(&demo));
    }

    #[test]
    fn manual_is_an_account_capital_label_without_duplicate_nav_or_partial_quality() {
        let nav = okx_trade_execution::NavWindow {
            scope_id: "strategy:manual".into(),
            currency: "USD".into(),
            opening_equity: None,
            current_equity: None,
            flows: None,
            pnl: None,
            opening_as_of: None,
            current_as_of: None,
            coverage: "NOT_APPLICABLE".into(),
        };
        let manual = nav_projection("okx:real:a", "A", nav, 2, 10, 1);
        let manual_wire = to_wire_value(&manual).unwrap();
        assert_eq!(manual_wire["capital_scope"], "account");
        assert_eq!(
            manual_wire["coverage_reason"],
            "MANUAL_USES_ACCOUNT_CAPITAL"
        );
        assert_eq!(manual_wire["additive_with_account_nav"], false);
        assert!(manual_wire["window"]["opening_equity"].is_null());
        let account = nav_row("okx:real:a", "account", "COMPLETE");
        let readiness = vec![ready("okx:real:a")];
        assert!(summary_is_complete(
            &readiness,
            &[account, manual.clone()],
            true,
            true
        ));
        assert!(summary_diagnostics(&readiness, &[manual], None).is_empty());
    }

    #[test]
    fn unknown_strategy_capital_is_an_explicit_partial_reason() {
        let nav = okx_trade_execution::NavWindow {
            scope_id: "strategy:ema".into(),
            currency: "USD".into(),
            opening_equity: None,
            current_equity: None,
            flows: None,
            pnl: None,
            opening_as_of: None,
            current_as_of: None,
            coverage: "PARTIAL".into(),
        };
        let row = nav_projection("okx:real:verified", "Acceptance", nav, 1, 10, 1);
        let wire = to_wire_value(&row).unwrap();
        assert_eq!(
            wire["coverage_reason"],
            "STRATEGY_CAPITAL_PROVENANCE_MISSING"
        );
        assert!(wire["window"]["opening_equity"].is_null());
        assert!(wire["window"]["pnl"].is_null());
    }
    #[test]
    fn portfolio_before_t0_is_partial() {
        let readiness = vec![ready("A")];
        let navigation = vec![nav_row("A", "account", "UNAVAILABLE_BEFORE_T0")];
        assert!(!summary_is_complete(&readiness, &navigation, true, true));
    }

    #[test]
    fn unavailable_account_cannot_be_misreported_as_zero_or_complete() {
        let readiness = vec![
            ready("okx:real:healthy"),
            ReadinessRow::Missing {
                account_requested: "offline".into(),
                quality: "unavailable",
                reason: "ACCOUNT_UNAVAILABLE",
                financial_risk: (),
            },
        ];
        let navigation = vec![nav_row("okx:real:healthy", "account", "COMPLETE")];
        assert!(!summary_is_complete(&readiness, &navigation, true, true));
        let diagnostics = summary_diagnostics(&readiness, &navigation, None);
        assert_eq!(diagnostics.len(), 1);
        let diagnostic = to_wire_value(&diagnostics[0]).unwrap();
        assert_eq!(diagnostic["reason"], "ACCOUNT_UNAVAILABLE");
        assert!(diagnostic["financial_risk"].is_null());
    }

    #[test]
    fn summary_requires_complete_requested_window_and_fresh_account_nav() {
        let readiness = vec![ready("A")];
        let navigation = vec![nav_row("A", "account", "COMPLETE")];
        assert!(summary_is_complete(&readiness, &navigation, true, true));
    }
}
