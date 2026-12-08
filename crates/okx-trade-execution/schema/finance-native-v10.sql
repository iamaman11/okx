-- Immutable authenticated fill facts; do not infer position authority.
CREATE TABLE futures_fill_sources(
 installation_id TEXT NOT NULL,
 account_key TEXT NOT NULL,
 fill_id TEXT NOT NULL CHECK(length(fill_id)>0),
 bill_id TEXT NOT NULL,
 client_order_id TEXT NOT NULL,
 instrument_type TEXT NOT NULL CHECK(instrument_type='FUTURES'),
 sub_type TEXT NOT NULL,
 position_side TEXT NOT NULL,
 reported_fill_pnl TEXT NOT NULL,
 reported_fill_time_ms TEXT NOT NULL,
 reported_timestamp_ms TEXT NOT NULL,
 PRIMARY KEY(installation_id,account_key,fill_id),
 FOREIGN KEY(installation_id,account_key,fill_id) REFERENCES fills(installation_id,account_key,fill_id)
) STRICT;
CREATE INDEX futures_fill_sources_bill ON futures_fill_sources(installation_id,account_key,bill_id);
CREATE TRIGGER immutable_futures_fill_source_update BEFORE UPDATE ON futures_fill_sources
 BEGIN SELECT RAISE(ABORT,'IMMUTABLE_FUTURES_FILL_SOURCE'); END;
CREATE TRIGGER immutable_futures_fill_source_delete BEFORE DELETE ON futures_fill_sources
 BEGIN SELECT RAISE(ABORT,'IMMUTABLE_FUTURES_FILL_SOURCE'); END;
PRAGMA user_version=10;
