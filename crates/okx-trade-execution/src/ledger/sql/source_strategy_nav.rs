//! Immutable valuation revisions and NAV receipts in the caller transaction.
use super::super::*;
impl AccountStore {
    pub(crate) fn strategy_valuation_revision_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        through: i64,
    ) -> StoreResult<String> {
        let mut values = vec![rusqlite::types::Value::from(through)];
        if let Some((installation, account)) = scope {
            Self::verify_source_account_sql(db, installation, account)?;
            values.push(installation.to_owned().into());
            values.push(account.to_owned().into());
        }
        let (finance, fills, bills, lots, flows, nav): (i64, i64, i64, i64, i64, i64) =
            db.query_row(
                match scope {None=>"SELECT
                    (SELECT COALESCE(MAX(rowid),0) FROM finance_entries WHERE time<=?1),
                    (SELECT COALESCE(MAX(rowid),0) FROM fills WHERE time<=?1),
                    (SELECT COALESCE(MAX(rowid),0) FROM bills WHERE time<=?1),
                    (SELECT COALESCE(MAX(rowid),0) FROM position_lots WHERE opened_at<=?1),
                    (SELECT COALESCE(MAX(rowid),0) FROM cash_flows WHERE time<=?1),
                    (SELECT COALESCE(MAX(rowid),0) FROM nav_points
                     WHERE scope_id='account' AND currency='USD' AND time<=?1)",Some(_)=>"SELECT
                    (SELECT COALESCE(MAX(rowid),0) FROM finance_entries WHERE time<=?1 AND installation_id=?2 AND account_key=?3),
                    (SELECT COALESCE(MAX(rowid),0) FROM fills WHERE time<=?1 AND installation_id=?2 AND account_key=?3),
                    (SELECT COALESCE(MAX(rowid),0) FROM bills WHERE time<=?1 AND installation_id=?2 AND account_key=?3),
                    (SELECT COALESCE(MAX(rowid),0) FROM position_lots WHERE opened_at<=?1 AND installation_id=?2 AND account_key=?3),
                    (SELECT COALESCE(MAX(rowid),0) FROM cash_flows WHERE time<=?1 AND installation_id=?2 AND account_key=?3),
                    (SELECT COALESCE(MAX(rowid),0) FROM nav_points
                     WHERE scope_id='account' AND currency='USD' AND time<=?1 AND installation_id=?2 AND account_key=?3)"},
                rusqlite::params_from_iter(values),
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )?;
        Ok(format!(
            "f{finance}:x{fills}:b{bills}:p{lots}:c{flows}:n{nav}"
        ))
    }
    pub(crate) fn commit_reconciled_strategy_nav_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        evidence: &StrategyValuationEvidence,
        cursor: Option<&SourceCursor>,
    ) -> StoreResult<StrategyValuationReconciliation> {
        use rusqlite::{params_from_iter, types::Value};
        let values = |mut original: Vec<Value>| {
            if let Some((installation, account)) = scope {
                original.push(installation.to_owned().into());
                original.push(account.to_owned().into());
            }
            original
        };
        let summary = Self::reconcile_strategy_valuation_sql(tx, scope, evidence)?;
        if summary.strategies.is_empty() && cursor.is_none() {
            return Ok(summary);
        }
        let revision = if summary.strategies.is_empty() {
            String::new()
        } else {
            Self::strategy_valuation_revision_sql(tx, scope, evidence.as_of)?
        };
        let (initialized_at,opening_source):(i64,String)=match scope {
            None=>tx.query_row("SELECT initialized_at,opening_source FROM account_meta WHERE singleton=1",[],|r|Ok((r.get(0)?,r.get(1)?)))?,
            Some((installation,account))=>tx.query_row("SELECT initialized_at,opening_source FROM account_meta WHERE singleton=1 AND installation_id=?1 AND account_key=?2",params![installation,account],|r|Ok((r.get(0)?,r.get(1)?)))?
        };
        for row in &summary.strategies {
            let scope_id = format!("strategy:{}", row.instance_id);
            let points = [
                (
                    initialized_at,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    opening_source.as_str(),
                    String::from("opening"),
                ),
                (
                    evidence.as_of,
                    row.equity_usd,
                    row.realized_usd
                        .checked_add(row.unrealized_usd)
                        .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?,
                    row.capital_usd,
                    evidence.account_nav_source.as_str(),
                    format!("revision:{revision}"),
                ),
            ];
            for (time, equity, pnl, flows, source, version) in points {
                // Same as-of can be revalued after an out-of-order fill, bill
                // or account correction. Keep both revisions immutable;
                // readback accepts only the currently verified source revision.
                let source_version = format!("strategy-reconciled-v1:{version}");
                let receipt_id = format!("strategy-nav:{scope_id}:{time}:{source_version}");
                let previous:Option<(String,String,String)>=tx.query_row(
                    match scope {None=>"SELECT kind,request_hash,result_ref FROM operation_receipts WHERE operation_id=?1",Some(_)=>"SELECT kind,request_hash,result_ref FROM operation_receipts WHERE operation_id=?1 AND installation_id=?2 AND account_key=?3"},
                    params_from_iter(values(vec![receipt_id.clone().into()])),|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))
                ).optional()?;
                if previous.is_some_and(|(kind, hash, refid)| {
                    kind != "STRATEGY_NAV_RECONCILED" || hash != version || refid != source
                }) {
                    return Err(StoreError::Invalid("STRATEGY_NAV_WITNESS_CONFLICT"));
                }
                tx.execute(
                    match scope {None=>"INSERT INTO operation_receipts VALUES(?1,'STRATEGY_NAV_RECONCILED',?2,?3,?4) ON CONFLICT(operation_id) DO NOTHING",Some(_)=>"INSERT INTO operation_receipts VALUES(?5,?6,?1,'STRATEGY_NAV_RECONCILED',?2,?3,?4) ON CONFLICT(installation_id,account_key,operation_id) DO NOTHING"},
                    params_from_iter(values(vec![receipt_id.clone().into(),version.clone().into(),source.to_owned().into(),time.into()]))
                )?;
                tx.execute(
                    match scope {None=>"INSERT INTO nav_points VALUES(?1,?2,?3,?4,?5,?6,'USD','COMPLETE',?7) ON CONFLICT(scope_id,time,source_version) DO NOTHING",Some(_)=>"INSERT INTO nav_points VALUES(?8,?9,?1,?2,?3,?4,?5,?6,'USD','COMPLETE',?7) ON CONFLICT(installation_id,account_key,scope_id,time,source_version) DO NOTHING"},
                    params_from_iter(values(vec![scope_id.clone().into(),time.into(),source_version.clone().into(),exact(equity).into(),exact(pnl).into(),exact(flows).into(),source.to_owned().into()]))
                )?;
                let actual:(String,String,String,String)=tx.query_row(
                    match scope {None=>"SELECT equity,pnl,flows,mark_source FROM nav_points WHERE scope_id=?1 AND time=?2 AND source_version=?3",Some(_)=>"SELECT equity,pnl,flows,mark_source FROM nav_points WHERE scope_id=?1 AND time=?2 AND source_version=?3 AND installation_id=?4 AND account_key=?5"},
                    params_from_iter(values(vec![scope_id.clone().into(),time.into(),source_version.clone().into()])),|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))
                )?;
                if actual != (exact(equity), exact(pnl), exact(flows), source.to_owned()) {
                    return Err(StoreError::Invalid("STRATEGY_NAV_WITNESS_CONFLICT"));
                }
            }
            tx.execute(
                match scope {
                    None => "INSERT INTO nav_scopes VALUES(?1,'USD') ON CONFLICT DO NOTHING",
                    Some(_) => {
                        "INSERT INTO nav_scopes VALUES(?2,?3,?1,'USD') ON CONFLICT DO NOTHING"
                    }
                },
                params_from_iter(values(vec![scope_id.clone().into()])),
            )?;
            // Only the scoped production reconciliation with its exact
            // source cursor can update the independent financial projection.
            // Raw NAV ingest and historical report-only writes cannot do so.
            if let (Some(scope), Some(_)) = (scope, cursor) {
                Self::project_strategy_risk_nav_sql(tx, scope, row, evidence.as_of)?;
            }
        }
        if let Some(cursor) = cursor {
            Self::upsert_source_cursor_sql(tx, scope, cursor)?;
        }
        Ok(summary)
    }

    /// Cash-flow-neutral absolute loss: preserve the maximum observed
    /// cumulative economic PnL (at least zero), not the maximum principal.
    /// The risk readback uses current principal + peak PnL as the denominator.
    /// A capital allocation never resets the accumulated profit/loss peak.
    fn project_strategy_risk_nav_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        row: &StrategyValuation,
        as_of: i64,
    ) -> StoreResult<()> {
        let risk_scope = format!("strategy-risk:{}", row.instance_id);
        let pnl = row
            .equity_usd
            .checked_sub(row.capital_usd)
            .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?;
        let prior: Option<(String, i64)> = tx
            .prepare_cached(
                "SELECT highwater,time FROM nav_watermarks
                 WHERE installation_id=?1 AND account_key=?2 AND scope_id=?3",
            )?
            .query_row(params![scope.0, scope.1, risk_scope], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        if prior.as_ref().is_some_and(|(_, time)| *time > as_of) {
            return Ok(());
        }
        let mut peak = Decimal::ZERO.max(pnl);
        if let Some((saved, _)) = prior {
            peak = peak.max(decimal(saved)?);
        } else {
            // First projection on an existing database: retain the
            // conservative high-water of all independently witnessed marks.
            // Subsequent captures are constant-size indexed updates.
            let nav_scope = format!("strategy:{}", row.instance_id);
            let mut query = tx.prepare(
                "SELECT n.pnl FROM nav_points n JOIN operation_receipts o
                 ON o.installation_id=n.installation_id AND o.account_key=n.account_key
                 AND o.operation_id='strategy-nav:'||n.scope_id||':'||n.time||':'||n.source_version
                 WHERE n.installation_id=?1 AND n.account_key=?2 AND n.scope_id=?3
                   AND n.time<=?4 AND n.currency='USD' AND n.coverage='COMPLETE'
                   AND n.source_version LIKE 'strategy-reconciled-v1:revision:%'
                   AND o.kind='STRATEGY_NAV_RECONCILED' AND o.result_ref=n.mark_source
                   AND o.request_hash=substr(n.source_version,length('strategy-reconciled-v1:')+1)",
            )?;
            let mut rows = query.query(params![scope.0, scope.1, nav_scope, as_of])?;
            while let Some(mark) = rows.next()? {
                peak = peak.max(decimal(mark.get::<_, String>(0)?)?);
            }
        }
        // Preserve corrections at the same timestamp and repair incomplete
        // coverage, but keep exact replays out of SQLite's update path.
        tx.prepare_cached(
            "INSERT INTO nav_watermarks(installation_id,account_key,scope_id,highwater,
                adjusted_equity,time,coverage) VALUES(?1,?2,?3,?4,?5,?6,'COMPLETE')
             ON CONFLICT(installation_id,account_key,scope_id) DO UPDATE SET
                highwater=excluded.highwater,adjusted_equity=excluded.adjusted_equity,
                time=excluded.time,coverage=excluded.coverage
             WHERE nav_watermarks.highwater IS NOT excluded.highwater
                OR nav_watermarks.adjusted_equity IS NOT excluded.adjusted_equity
                OR nav_watermarks.time IS NOT excluded.time
                OR nav_watermarks.coverage IS NOT excluded.coverage",
        )?
        .execute(params![
            scope.0,
            scope.1,
            risk_scope,
            exact(peak),
            exact(pnl),
            as_of
        ])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_risk_nav_replay_skips_update_but_corrections_preserve_peak() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE nav_watermarks(
                installation_id TEXT, account_key TEXT, scope_id TEXT, highwater TEXT,
                adjusted_equity TEXT, time INTEGER, coverage TEXT,
                PRIMARY KEY(installation_id,account_key,scope_id));
             INSERT INTO nav_watermarks VALUES('installation','account','strategy-risk:s','4','4',10,'COMPLETE');",
        ).unwrap();
        let tx = db.transaction().unwrap();
        let project = |profit: i64, time| {
            let row = StrategyValuation {
                instance_id: "s".into(),
                capital_usd: Decimal::from(100),
                realized_usd: Decimal::from(profit),
                unrealized_usd: Decimal::ZERO,
                equity_usd: Decimal::from(100 + profit),
            };
            AccountStore::project_strategy_risk_nav_sql(
                &tx,
                ("installation", "account"),
                &row,
                time,
            )
            .unwrap();
        };
        let before = tx.total_changes();
        project(4, 10);
        project(9, 9);
        assert_eq!(tx.total_changes(), before);
        project(2, 10);
        project(2, 11);
        project(2, 11);
        assert_eq!(tx.total_changes(), before + 2);
        let saved: (String, String, i64) = tx
            .query_row(
                "SELECT highwater,adjusted_equity,time FROM nav_watermarks",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(saved, ("4".into(), "2".into(), 11));
    }
}
