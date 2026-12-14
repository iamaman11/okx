//! Original scoped strategy/receipt decoders; no SQL handles escape the owner.
use super::super::*;
impl AccountStore {
    pub(crate) fn operation_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        id: &str,
    ) -> StoreResult<Option<OperationReceipt>> {
        let mut values = vec![rusqlite::types::Value::from(id.to_owned())];
        if let Some((installation, account)) = scope {
            Self::verify_source_account_sql(db, installation, account)?;
            values.push(installation.to_owned().into());
            values.push(account.to_owned().into());
        }
        Ok(db.query_row(match scope {None=>"SELECT kind,request_hash,result_ref,committed_at FROM operation_receipts WHERE operation_id=?1",Some(_)=>"SELECT kind,request_hash,result_ref,committed_at FROM operation_receipts WHERE operation_id=?1 AND installation_id=?2 AND account_key=?3"},rusqlite::params_from_iter(values),|r|Ok(OperationReceipt{operation_id:id.into(),kind:r.get(0)?,request_hash:r.get(1)?,result_ref:r.get(2)?,committed_at:r.get(3)?})).optional()?)
    }
    pub(crate) fn instance_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        id: &str,
    ) -> StoreResult<Option<StrategyInstance>> {
        let mut stmt = match scope {
            Some((installation, account)) => {
                Self::verify_source_account_sql(db, installation, account)?;
                db.prepare_cached("SELECT instance_id,definition_id,definition_version,parameters,enabled,policy_revision,budget,last_decision_key
                    FROM strategy_instances WHERE instance_id=?1 AND installation_id=?2 AND account_key=?3")?
            }
            None => db.prepare_cached("SELECT instance_id,definition_id,definition_version,parameters,enabled,policy_revision,budget,last_decision_key
                    FROM strategy_instances WHERE instance_id=?1")?,
        };
        let mut rows = match scope {
            Some((installation, account)) => stmt.query(params![id, installation, account])?,
            None => stmt.query([id])?,
        };
        rows.next()?.map(decode_instance).transpose()
    }

    /// The listing is one ordered, scoped scan. Never call instance_sql
    /// per row: that re-verifies the same account and runs N more SELECTs.
    pub(crate) fn instances_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
    ) -> StoreResult<Vec<StrategyInstance>> {
        let mut stmt = match scope {
            Some((installation, account)) => {
                Self::verify_source_account_sql(db, installation, account)?;
                db.prepare_cached("SELECT instance_id,definition_id,definition_version,parameters,enabled,policy_revision,budget,last_decision_key
                    FROM strategy_instances WHERE installation_id=?1 AND account_key=?2 ORDER BY instance_id")?
            }
            None => db.prepare_cached("SELECT instance_id,definition_id,definition_version,parameters,enabled,policy_revision,budget,last_decision_key
                    FROM strategy_instances ORDER BY instance_id")?,
        };
        let mut rows = match scope {
            Some((installation, account)) => stmt.query(params![installation, account])?,
            None => stmt.query([])?,
        };
        let mut instances = Vec::new();
        while let Some(row) = rows.next()? {
            instances.push(decode_instance(row)?);
        }
        Ok(instances)
    }
}

fn decode_instance(row: &rusqlite::Row<'_>) -> StoreResult<StrategyInstance> {
    Ok(StrategyInstance {
        instance_id: row.get(0)?,
        definition_id: row.get(1)?,
        definition_version: row.get(2)?,
        parameters: row.get(3)?,
        enabled: row.get(4)?,
        policy_revision: row.get(5)?,
        budget: decimal(row.get(6)?)?,
        last_decision_key: row.get(7)?,
    })
}
