-- Forward-only native v8 -> v9: raw lifecycle bills and public price facts.
-- A recorded price does not itself prove a position or its monetary allocation.
CREATE TABLE futures_bill_sources(
 installation_id TEXT NOT NULL,
 account_key TEXT NOT NULL,
 bill_id TEXT NOT NULL CHECK(length(bill_id)>0),
 instrument_id TEXT NOT NULL CHECK(length(instrument_id)>0),
 instrument_type TEXT NOT NULL CHECK(instrument_type='FUTURES'),
 margin_mode TEXT NOT NULL,
 reported_size TEXT NOT NULL,
 reported_price TEXT NOT NULL,
 reported_pnl TEXT NOT NULL,
 reported_fee TEXT NOT NULL,
 reported_balance_change TEXT NOT NULL,
 reported_position_balance_change TEXT NOT NULL,
 reported_position_balance TEXT NOT NULL,
 reported_balance TEXT NOT NULL,
 PRIMARY KEY(installation_id,account_key,bill_id),
 FOREIGN KEY(installation_id,account_key,bill_id) REFERENCES bills(installation_id,account_key,bill_id)
) STRICT;
CREATE TRIGGER immutable_futures_bill_source_update BEFORE UPDATE ON futures_bill_sources
 BEGIN SELECT RAISE(ABORT,'IMMUTABLE_FUTURES_BILL_SOURCE'); END;
CREATE TRIGGER immutable_futures_bill_source_delete BEFORE DELETE ON futures_bill_sources
 BEGIN SELECT RAISE(ABORT,'IMMUTABLE_FUTURES_BILL_SOURCE'); END;
CREATE TABLE futures_event_prices(
 installation_id TEXT NOT NULL,
 region TEXT NOT NULL CHECK(region IN('global','eea','us_au')),
 demo INTEGER NOT NULL CHECK(demo IN(0,1)),
 instrument_id TEXT NOT NULL CHECK(length(instrument_id)>0),
 kind TEXT NOT NULL CHECK(kind IN('DAILY_SETTLEMENT','DELIVERY')),
 event_at_ms INTEGER NOT NULL CHECK(event_at_ms>0),
 price TEXT NOT NULL CHECK(length(price)>0),
 raw_sha256 TEXT NOT NULL CHECK(length(raw_sha256)=64),
 raw_response BLOB NOT NULL CHECK(length(raw_response) BETWEEN 1 AND 33554432),
 http_status INTEGER NOT NULL CHECK(http_status BETWEEN 200 AND 299),
 PRIMARY KEY(installation_id,region,demo,instrument_id,kind,event_at_ms)
) STRICT;
CREATE TRIGGER immutable_futures_event_price_update BEFORE UPDATE ON futures_event_prices
 BEGIN SELECT RAISE(ABORT,'IMMUTABLE_FUTURES_EVENT_PRICE'); END;
CREATE TRIGGER immutable_futures_event_price_delete BEFORE DELETE ON futures_event_prices
 BEGIN SELECT RAISE(ABORT,'IMMUTABLE_FUTURES_EVENT_PRICE'); END;
PRAGMA user_version=9;
