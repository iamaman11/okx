-- Forward-only v10 -> v11. Same immutable intent plan, with disjoint product
-- mechanics. Old contract plan fields and intent/decision identities are copied
-- exactly; no SPOT execution is granted by this storage migration.
DROP TRIGGER immutable_plan_update;
DROP TRIGGER immutable_plan_delete;
ALTER TABLE intent_plans RENAME TO intent_plans_v10;
CREATE TABLE intent_plans(
 installation_id TEXT NOT NULL CHECK(length(installation_id)>0),
 account_key TEXT NOT NULL CHECK(length(account_key)>0),
 intent_id TEXT,
 operation TEXT NOT NULL,
 side TEXT NOT NULL,
 quantity TEXT NOT NULL,
 limit_price TEXT NOT NULL,
 stop_price TEXT,
 strategy_instance TEXT NOT NULL,
 planned_loss_usd TEXT NOT NULL,
 source_generation INTEGER,
 position_side TEXT CHECK(position_side IN('long','short')),
 private_source_generation INTEGER,
 contract_value TEXT,
 inverse INTEGER CHECK(inverse IN(0,1)),
 settlement_currency TEXT,
 strategy_definition_id TEXT NOT NULL,
 strategy_definition_version TEXT NOT NULL,
 strategy_parameters_digest TEXT NOT NULL,
 product TEXT NOT NULL DEFAULT 'contract' CHECK(product IN('contract','spot')),
 cash_plan TEXT,
 CHECK((product='contract' AND contract_value IS NOT NULL AND inverse IS NOT NULL
       AND position_side IS NOT NULL AND settlement_currency IS NOT NULL
       AND source_generation IS NOT NULL AND private_source_generation IS NOT NULL
       AND cash_plan IS NULL)
    OR (product='spot' AND contract_value IS NULL AND inverse IS NULL
       AND position_side IS NULL AND settlement_currency IS NULL
       AND source_generation IS NULL AND private_source_generation IS NULL
       AND cash_plan IS NOT NULL AND json_valid(cash_plan) AND json_type(cash_plan)='object')),
 PRIMARY KEY(installation_id,account_key,intent_id),
 FOREIGN KEY(installation_id,account_key,intent_id) REFERENCES intents(installation_id,account_key,intent_id),
 FOREIGN KEY(installation_id,account_key,strategy_definition_id,strategy_definition_version,strategy_parameters_digest) REFERENCES strategy_definition_versions(installation_id,account_key,definition_id,version,parameters_digest),
 FOREIGN KEY(installation_id,account_key) REFERENCES account_meta(installation_id,account_key)
) STRICT;
INSERT INTO intent_plans(
 installation_id,account_key,intent_id,operation,side,quantity,limit_price,
 stop_price,strategy_instance,planned_loss_usd,source_generation,position_side,
 private_source_generation,contract_value,inverse,settlement_currency,
 strategy_definition_id,strategy_definition_version,strategy_parameters_digest)
SELECT installation_id,account_key,intent_id,operation,side,quantity,limit_price,
 stop_price,strategy_instance,planned_loss_usd,source_generation,position_side,
 private_source_generation,contract_value,inverse,settlement_currency,
 strategy_definition_id,strategy_definition_version,strategy_parameters_digest
FROM intent_plans_v10;
DROP TABLE intent_plans_v10;
CREATE TRIGGER immutable_plan_update BEFORE UPDATE ON intent_plans BEGIN SELECT RAISE(ABORT,'IMMUTABLE_INTENT_PLAN'); END;
CREATE TRIGGER immutable_plan_delete BEFORE DELETE ON intent_plans BEGIN SELECT RAISE(ABORT,'IMMUTABLE_INTENT_PLAN'); END;
CREATE TRIGGER immutable_spot_fill_source_update BEFORE UPDATE ON operation_receipts
 WHEN OLD.kind='SPOT_FILL_SOURCE'
 BEGIN SELECT RAISE(ABORT,'IMMUTABLE_SPOT_FILL_SOURCE'); END;
CREATE TRIGGER immutable_spot_fill_source_delete BEFORE DELETE ON operation_receipts
 WHEN OLD.kind='SPOT_FILL_SOURCE'
 BEGIN SELECT RAISE(ABORT,'IMMUTABLE_SPOT_FILL_SOURCE'); END;
PRAGMA user_version=11;
