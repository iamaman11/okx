//! Committed financial risk read model; never an independent admission grant.
use super::super::*;
impl AccountStore {
    pub(crate) fn financial_risk_sql(
        db: &Connection,
        account_scope: Option<(&str, &str)>,
        now: i64,
        instance: Option<&str>,
    ) -> StoreResult<FinancialRisk> {
        Self::financial_risk_with_nav_sql(db, account_scope, now, instance).map(|result| result.0)
    }

    pub(crate) fn financial_risk_with_nav_sql(
        db: &Connection,
        account_scope: Option<(&str, &str)>,
        now: i64,
        instance: Option<&str>,
    ) -> StoreResult<(FinancialRisk, Option<StrategyRiskNav>)> {
        Self::financial_risk_observed_sql(db, account_scope, now, instance)
            .map(|(risk, strategy_nav, _)| (risk, strategy_nav))
    }

    pub(crate) fn financial_risk_observed_sql(
        db: &Connection,
        account_scope: Option<(&str, &str)>,
        now: i64,
        instance: Option<&str>,
    ) -> StoreResult<(
        FinancialRisk,
        Option<StrategyRiskNav>,
        Option<AccountNavReadiness>,
    )> {
        use rusqlite::{params_from_iter, types::Value};
        if let Some((installation, account)) = account_scope {
            Self::verify_source_account_sql(db, installation, account)?;
        }
        let values = |mut original: Vec<Value>| {
            if let Some((installation, account)) = account_scope {
                original.push(installation.to_owned().into());
                original.push(account.to_owned().into());
            }
            original
        };
        let scope = instance
            .map(|s| format!("strategy:{s}"))
            .unwrap_or_else(|| "account".into());
        let daily: Option<String> = db
            .query_row(
                match account_scope {None=>"SELECT loss_usd FROM daily_losses WHERE scope_id=?1 AND utc_day=?2",Some(_)=>"SELECT loss_usd FROM daily_losses WHERE scope_id=?1 AND utc_day=?2 AND installation_id=?3 AND account_key=?4"},
                params_from_iter(values(vec![scope.clone().into(),crate::risk::utc_day(now).into()])),
                |r| r.get(0),
            )
            .optional()?;
        let daily_loss_usd = daily.map(decimal).transpose()?.unwrap_or(Decimal::ZERO);
        if let Some(instance) = instance {
            let witness = match account_scope {
                Some(scope) => Self::verified_strategy_risk_nav_sql(db, scope, now, instance)?,
                None => None,
            };
            let risk = FinancialRisk {
                daily_loss_usd,
                drawdown_ratio: witness.as_ref().map_or(Decimal::ZERO, |v| v.drawdown_ratio),
                nav_complete: witness.is_some(),
                source_as_of: witness.as_ref().map_or(0, |v| v.as_of),
            };
            return Ok((risk, witness, None));
        }
        let nav:Option<(String,String,i64,String)>=db.query_row(match account_scope {None=>"SELECT highwater,adjusted_equity,time,coverage FROM nav_watermarks WHERE scope_id=?1",Some(_)=>"SELECT highwater,adjusted_equity,time,coverage FROM nav_watermarks WHERE scope_id=?1 AND installation_id=?2 AND account_key=?3"},params_from_iter(values(vec![scope.clone().into()])),|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        let (drawdown, asof, observation) = if let Some((peak, equity, time, coverage)) = nav {
            let peak = decimal(peak)?;
            let equity = decimal(equity)?;
            let dd = if peak > Decimal::ZERO {
                peak.checked_sub(equity)
                    .and_then(|v| v.max(Decimal::ZERO).checked_div(peak))
                    .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?
            } else {
                Decimal::ZERO
            };
            (dd, time, Some((time, coverage == "COMPLETE")))
        } else {
            (Decimal::ZERO, 0, None)
        };
        // A captured cash NAV is needed by terminal reconciliation itself.
        // It is not a complete risk observation while futures fills remain
        // unprojected, including for manual admission without strategy NAV.
        let futures_pending = match account_scope {
            Some((installation, account)) => {
                Self::pending_futures_projection_sql(db, installation, account)?
            }
            None => false,
        };
        let readiness = AccountNavReadiness::from_observation(observation, now, futures_pending);
        Ok((
            FinancialRisk {
                daily_loss_usd,
                drawdown_ratio: drawdown,
                nav_complete: readiness == AccountNavReadiness::Complete,
                source_as_of: asof,
            },
            None,
            Some(readiness),
        ))
    }

    /// The current risk mark is usable only with the exact current
    /// economic revision, current account NAV and a complete capture cursor.
    /// A later fill, bill, assignment, account mark or a projection gap
    /// revokes that observation until the original owner reconciles again.
    fn verified_strategy_risk_nav_sql(
        db: &Connection,
        scope: (&str, &str),
        now: i64,
        instance: &str,
    ) -> StoreResult<Option<StrategyRiskNav>> {
        let scoped = Some(scope);
        let capital = match Self::capital_state_sql(
            db,
            scoped,
            now,
            Self::latest_capital_assignment_time_sql(db, scoped)?,
        ) {
            Ok(capital) => capital,
            Err(StoreError::Invalid(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        let principal = capital
            .strategy_principal_usd
            .get(instance)
            .copied()
            .unwrap_or(Decimal::ZERO);
        if capital.coverage != "COMPLETE" || principal <= Decimal::ZERO {
            return Ok(None);
        }
        let pending: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM fill_projection_pending
                 WHERE installation_id=?1 AND account_key=?2)
             OR EXISTS(SELECT 1 FROM funding_projection_pending
                 WHERE installation_id=?1 AND account_key=?2)",
            params![scope.0, scope.1],
            |r| r.get(0),
        )?;
        if pending || !Self::finance_proof_sealed_sql(db, scoped)? {
            return Ok(None);
        }
        let revision = Self::strategy_valuation_revision_sql(db, scoped, now)?;
        let version = format!("strategy-reconciled-v1:revision:{revision}");
        let nav_scope = format!("strategy:{instance}");
        let risk_scope = format!("strategy-risk:{instance}");
        let row: Option<(String, String, String, String, String)> = db
            .query_row(
                "SELECT n.equity,n.flows,n.pnl,w.highwater,w.adjusted_equity
                 FROM nav_watermarks w JOIN nav_points n
                 ON n.installation_id=w.installation_id AND n.account_key=w.account_key
                 AND n.scope_id=?3 AND n.time=w.time AND n.source_version=?4
                 JOIN operation_receipts o
                 ON o.installation_id=n.installation_id AND o.account_key=n.account_key
                 AND o.operation_id='strategy-nav:'||n.scope_id||':'||n.time||':'||n.source_version
                 JOIN source_cursors c
                 ON c.installation_id=w.installation_id AND c.account_key=w.account_key
                 AND c.source='strategy_valuation' AND c.stream_partition='account'
                 WHERE w.installation_id=?1 AND w.account_key=?2 AND w.scope_id=?5
                   AND w.coverage='COMPLETE' AND n.currency='USD' AND n.coverage='COMPLETE'
                   AND n.time=?6 AND n.mark_source=?7
                   AND o.kind='STRATEGY_NAV_RECONCILED' AND o.result_ref=n.mark_source
                   AND o.request_hash=?8 AND c.watermark=n.time AND c.generation>0
                   AND c.cursor='' AND c.coverage_gaps=''
                   AND 7=(SELECT COUNT(*) FROM source_cursors h
                     WHERE h.installation_id=w.installation_id AND h.account_key=w.account_key
                       AND h.generation=c.generation AND h.watermark>=n.time
                       AND h.cursor='' AND h.coverage_gaps=''
                       AND ((h.source='fills' AND h.stream_partition IN
                             ('SPOT','MARGIN','SWAP','FUTURES','OPTION'))
                            OR (h.source IN ('bills','account_snapshot')
                                AND h.stream_partition='account')))",
                params![
                    scope.0,
                    scope.1,
                    nav_scope,
                    version,
                    risk_scope,
                    capital.nav_source_as_of,
                    capital.nav_source_ref,
                    format!("revision:{revision}")
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((equity, flows, pnl, peak, adjusted)) = row else {
            return Ok(None);
        };
        let equity = decimal(equity)?;
        let pnl = decimal(pnl)?;
        let peak = decimal(peak)?;
        if decimal(flows)? != principal
            || decimal(adjusted)? != pnl
            || principal.checked_add(pnl) != Some(equity)
            || peak < Decimal::ZERO.max(pnl)
        {
            return Err(StoreError::Invalid("STRATEGY_RISK_NAV_PROJECTION_CONFLICT"));
        }
        let peak_equity = principal
            .checked_add(peak)
            .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?;
        let drawdown_ratio = peak
            .checked_sub(pnl)
            .and_then(|loss| loss.checked_div(peak_equity))
            .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?;
        Ok(Some(StrategyRiskNav {
            drawdown_ratio,
            equity_usd: equity,
            principal_usd: principal,
            as_of: capital.nav_source_as_of,
        }))
    }
}

#[cfg(test)]
mod account_nav_readiness_tests {
    use super::*;

    #[test]
    fn account_nav_readiness_distinguishes_existing_refusal_boundaries() {
        let now = 10_000;
        for (nav, pending, expected) in [
            (None, false, AccountNavReadiness::Missing),
            (
                Some((now, false)),
                false,
                AccountNavReadiness::CoverageIncomplete,
            ),
            (
                Some((now + 1, true)),
                false,
                AccountNavReadiness::SourceTimeAhead,
            ),
            (
                Some((now - 5_001, true)),
                false,
                AccountNavReadiness::SourceStale,
            ),
            (
                Some((now - 5_000, true)),
                true,
                AccountNavReadiness::FuturesProjectionPending,
            ),
            (
                Some((now - 5_000, true)),
                false,
                AccountNavReadiness::Complete,
            ),
        ] {
            let actual = AccountNavReadiness::from_observation(nav, now, pending);
            assert_eq!(actual, expected);
            let previous = nav.is_some_and(|(at, covered)| {
                covered && now >= at && now - at <= FINANCIAL_SOURCE_MAX_AGE_MS
            }) && !pending;
            assert_eq!(actual == AccountNavReadiness::Complete, previous);
        }
    }
}
