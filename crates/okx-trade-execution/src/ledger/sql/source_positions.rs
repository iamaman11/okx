//! Original lot ownership and projection ACKs in the financial transaction.
use super::super::*;
impl AccountStore {
    pub(crate) fn record_position_lots_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        lots: &[StoredLot],
    ) -> StoreResult<()> {
        use rusqlite::{params_from_iter, types::Value};
        if let Some((installation, account)) = scope {
            Self::verify_source_account_sql(tx, installation, account)?;
        }
        let values = |mut original: Vec<Value>| {
            if let Some((installation, account)) = scope {
                original.push(installation.to_owned().into());
                original.push(account.to_owned().into());
            }
            original
        };
        for l in lots {
            if l.remaining_qty < Decimal::ZERO
                || l.cost < Decimal::ZERO
                || !matches!(l.side.as_str(), "long" | "short")
            {
                return Err(StoreError::Invalid("INVALID_POSITION_LOT"));
            }
            if let Some(intent) = &l.intent_id {
                let owner:(Option<String>,String)=tx.query_row(match scope {None=>"SELECT instance_id,instrument_id FROM intents JOIN decisions USING(decision_id) WHERE intent_id=?1",Some(_)=>"SELECT d.instance_id,i.instrument_id FROM intents i JOIN decisions d ON d.installation_id=i.installation_id AND d.account_key=i.account_key AND d.decision_id=i.decision_id WHERE i.intent_id=?1 AND i.installation_id=?2 AND i.account_key=?3"}, params_from_iter(values(vec![intent.clone().into()])),|r|Ok((r.get(0)?,r.get(1)?)))?;
                if owner != (l.instance_id.clone(), l.instrument_id.clone()) {
                    return Err(StoreError::Invalid("LOT_OWNER_MISMATCH"));
                }
            } else if l.instance_id.is_some() {
                return Err(StoreError::Invalid("EXTERNAL_FILL_MUST_BE_UNATTRIBUTED"));
            }
            let changed=tx.execute(match scope {None=>"INSERT INTO position_lots VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(lot_id) DO UPDATE SET remaining_qty=excluded.remaining_qty,cost=excluded.cost WHERE instance_id IS excluded.instance_id AND instrument_id=excluded.instrument_id AND side=excluded.side AND intent_id IS excluded.intent_id AND fill_id IS excluded.fill_id AND (remaining_qty IS NOT excluded.remaining_qty OR cost IS NOT excluded.cost)",Some(_)=>"INSERT INTO position_lots VALUES(?10,?11,?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(installation_id,account_key,lot_id) DO UPDATE SET remaining_qty=excluded.remaining_qty,cost=excluded.cost WHERE instance_id IS excluded.instance_id AND instrument_id=excluded.instrument_id AND side=excluded.side AND intent_id IS excluded.intent_id AND fill_id IS excluded.fill_id AND (remaining_qty IS NOT excluded.remaining_qty OR cost IS NOT excluded.cost)"}, params_from_iter(values(vec![l.lot_id.clone().into(),l.instance_id.clone().into(),l.intent_id.clone().into(),l.fill_id.clone().into(),l.instrument_id.clone().into(),l.side.clone().into(),exact(l.remaining_qty).clone().into(),exact(l.cost).clone().into(),l.opened_at.into()])))?;
            if changed == 0 {
                // A zero-row UPSERT can mean either an exact replay or a
                // conflicting identity. Confirm the full existing identity
                // and mutable values inside the same owner transaction.
                let replay: bool = tx.query_row(
                    match scope {
                        None => {
                            "SELECT EXISTS(SELECT 1 FROM position_lots
                            WHERE lot_id=?1 AND instance_id IS ?2 AND intent_id IS ?3
                              AND fill_id IS ?4 AND instrument_id=?5 AND side=?6
                              AND remaining_qty=?7 AND cost=?8)"
                        }
                        Some(_) => {
                            "SELECT EXISTS(SELECT 1 FROM position_lots
                            WHERE lot_id=?1 AND instance_id IS ?2 AND intent_id IS ?3
                              AND fill_id IS ?4 AND instrument_id=?5 AND side=?6
                              AND remaining_qty=?7 AND cost=?8
                              AND installation_id=?9 AND account_key=?10)"
                        }
                    },
                    params_from_iter(values(vec![
                        l.lot_id.clone().into(),
                        l.instance_id.clone().into(),
                        l.intent_id.clone().into(),
                        l.fill_id.clone().into(),
                        l.instrument_id.clone().into(),
                        l.side.clone().into(),
                        exact(l.remaining_qty).into(),
                        exact(l.cost).into(),
                    ])),
                    |r| r.get(0),
                )?;
                if !replay {
                    return Err(StoreError::Invalid("LOT_OWNER_MISMATCH"));
                }
            } else if changed != 1 {
                return Err(StoreError::Invalid("LOT_OWNER_MISMATCH"));
            }
        }
        Ok(())
    }
    pub(crate) fn acknowledge_projected_fills_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        ids: &[String],
    ) -> StoreResult<()> {
        use rusqlite::{params_from_iter, types::Value};
        if let Some((installation, account)) = scope {
            Self::verify_source_account_sql(tx, installation, account)?;
        }
        let values = |mut original: Vec<Value>| {
            if let Some((installation, account)) = scope {
                original.push(installation.to_owned().into());
                original.push(account.to_owned().into());
            }
            original
        };
        for id in ids {
            tx.execute(match scope {None=>"DELETE FROM fill_projection_pending WHERE fill_id=?1",Some(_)=>"DELETE FROM fill_projection_pending WHERE fill_id=?1 AND installation_id=?2 AND account_key=?3"}, params_from_iter(values(vec![id.clone().into()])))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_position_lot_replay_skips_update_and_preserves_conflict_checks() {
        for scoped in [false, true] {
            let mut db = Connection::open_in_memory().unwrap();
            if scoped {
                db.execute_batch(
                    "CREATE TABLE account_meta(installation_id TEXT, account_key TEXT);
                     INSERT INTO account_meta VALUES('installation','account-a'),
                         ('installation','account-b');
                     CREATE TABLE position_lots(
                         installation_id TEXT, account_key TEXT, lot_id TEXT,
                         instance_id TEXT, intent_id TEXT, fill_id TEXT,
                         instrument_id TEXT, side TEXT, remaining_qty TEXT,
                         cost TEXT, opened_at INTEGER,
                         PRIMARY KEY(installation_id,account_key,lot_id));",
                )
                .unwrap();
            } else {
                db.execute_batch(
                    "CREATE TABLE position_lots(
                         lot_id TEXT PRIMARY KEY, instance_id TEXT, intent_id TEXT,
                         fill_id TEXT, instrument_id TEXT, side TEXT,
                         remaining_qty TEXT, cost TEXT, opened_at INTEGER);",
                )
                .unwrap();
            }
            let tx = db.transaction().unwrap();
            let scope = scoped.then_some(("installation", "account-a"));
            let mut lot = StoredLot {
                lot_id: "lot".into(),
                instance_id: None,
                intent_id: None,
                fill_id: Some("fill".into()),
                instrument_id: "BTC-USDT-SWAP".into(),
                side: "long".into(),
                remaining_qty: Decimal::ONE,
                cost: Decimal::from(100),
                opened_at: 5,
            };
            let write = |lot: &StoredLot| {
                AccountStore::record_position_lots_sql(&tx, scope, std::slice::from_ref(lot))
            };
            let before = tx.total_changes();
            write(&lot).unwrap();
            write(&lot).unwrap();
            assert_eq!(tx.total_changes(), before + 1);

            lot.remaining_qty = Decimal::ZERO;
            lot.cost = Decimal::ZERO;
            write(&lot).unwrap();
            write(&lot).unwrap();
            assert_eq!(tx.total_changes(), before + 2);

            lot.fill_id = Some("different-fill".into());
            assert!(matches!(
                write(&lot),
                Err(StoreError::Invalid("LOT_OWNER_MISMATCH"))
            ));
            lot.fill_id = Some("fill".into());
            lot.side = "short".into();
            assert!(matches!(
                write(&lot),
                Err(StoreError::Invalid("LOT_OWNER_MISMATCH"))
            ));
            assert_eq!(tx.total_changes(), before + 2);

            if scoped {
                AccountStore::record_position_lots_sql(
                    &tx,
                    Some(("installation", "account-b")),
                    std::slice::from_ref(&lot),
                )
                .unwrap();
                assert_eq!(tx.total_changes(), before + 3);
            }
            let saved: (String, String, String, i64) = tx
                .query_row(
                    if scoped {
                        "SELECT side,remaining_qty,cost,opened_at FROM position_lots
                         WHERE installation_id='installation' AND account_key='account-a'"
                    } else {
                        "SELECT side,remaining_qty,cost,opened_at FROM position_lots"
                    },
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap();
            assert_eq!(saved, ("long".into(), "0".into(), "0".into(), 5));
        }
    }
}
