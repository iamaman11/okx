use std::{
    str::FromStr,
    time::{Duration, Instant},
};

use clap::Parser;
use okx_api::{
    AccountApi, Credentials, MarginMode, OkxEnvironment, OkxRestClient, Region, TradeApi,
};

#[derive(Debug, Parser)]
#[command(name = "okx-capabilities")]
#[command(about = "Read-only probe of actual OKX account capabilities")]
struct Args {
    #[arg(long, default_value = "global")]
    region: String,

    #[arg(long)]
    demo: bool,

    #[arg(
        long,
        help = "Read authenticated opening-risk inventory using GET only; no trading"
    )]
    opening_inventory: bool,

    #[arg(long, default_value = "BTC-USDT-SWAP")]
    instrument: String,

    #[arg(long, default_value = "cross")]
    margin: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum OpeningInventoryState {
    Incomplete,
    DerivativesExposureEmpty,
    ExposurePresent,
}

#[derive(serde::Serialize)]
struct OpeningInventory {
    schema: &'static str,
    state: OpeningInventoryState,
    complete: bool,
    position_rows: usize,
    pending_order_rows: usize,
    pending_derivative_algo_rows: usize,
    algo_scopes_checked: usize,
    algo_received_at_ms: u64,
    authenticated_reads_only: bool,
}

impl OpeningInventory {
    fn from_counts(
        position_rows: usize,
        pending_order_rows: usize,
        pending_derivative_algo_rows: usize,
        algo_scopes_checked: usize,
        algo_received_at_ms: u64,
        complete_within_bound: bool,
    ) -> Self {
        let complete = complete_within_bound && algo_scopes_checked == 16;
        let state = if !complete {
            OpeningInventoryState::Incomplete
        } else if position_rows == 0 && pending_order_rows == 0 && pending_derivative_algo_rows == 0
        {
            OpeningInventoryState::DerivativesExposureEmpty
        } else {
            OpeningInventoryState::ExposurePresent
        };
        Self {
            schema: "okx.readonly-opening-inventory/v1",
            state,
            complete,
            position_rows,
            pending_order_rows,
            pending_derivative_algo_rows,
            algo_scopes_checked,
            algo_received_at_ms,
            authenticated_reads_only: true,
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let region = Region::from_str(&args.region)?;
    let margin = MarginMode::from_str(&args.margin)?;
    let credentials = Credentials::from_env()?;

    let client = OkxRestClient::new(OkxEnvironment::new(region, args.demo), credentials)?;
    if args.opening_inventory {
        // No broad "account flat" claim: all returned position rows are blockers,
        // including zero-size rows. This is an authenticated, bounded derivative
        // position/order/algo census; any missing or saturated source fails closed.
        let account = AccountApi::new(client.clone());
        let positions = account.positions().await?;
        let orders = account.pending_orders().await?;
        let algos = TradeApi::new(client)
            .pending_derivative_risk_algos_until(Instant::now() + Duration::from_secs(30))
            .await?;
        // No UID, key, instrument, order ID, financial amounts or samples.
        let inventory = OpeningInventory::from_counts(
            positions.len(),
            orders.len(),
            algos.rows,
            algos.scopes_checked,
            algos.received_at_ms,
            algos.complete_within_bound,
        );
        println!("{}", serde_json::to_string(&inventory)?);
        return Ok(());
    }
    let account = AccountApi::new(client);
    let capabilities = account.probe_capabilities(&args.instrument, margin).await?;

    println!("{}", serde_json::to_string_pretty(&capabilities)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn incomplete_census_never_claims_empty_exposure() {
        for (scopes, bounded) in [(15, true), (16, false), (17, true)] {
            let report = OpeningInventory::from_counts(0, 0, 0, scopes, 123, bounded);
            assert_eq!(report.state, OpeningInventoryState::Incomplete);
            assert!(!report.complete);
        }
    }

    #[test]
    fn every_returned_row_blocks_empty_exposure() {
        for (positions, orders, algos) in [(1, 0, 0), (0, 1, 0), (0, 0, 1)] {
            let report = OpeningInventory::from_counts(positions, orders, algos, 16, 123, true);
            assert_eq!(report.state, OpeningInventoryState::ExposurePresent);
            assert!(report.complete);
        }
    }

    #[test]
    fn complete_empty_census_preserves_exact_wire_contract() {
        let report = OpeningInventory::from_counts(0, 0, 0, 16, 123, true);
        assert_eq!(
            serde_json::to_value(report).unwrap(),
            json!({
                "schema": "okx.readonly-opening-inventory/v1",
                "state": "DERIVATIVES_EXPOSURE_EMPTY",
                "complete": true,
                "position_rows": 0,
                "pending_order_rows": 0,
                "pending_derivative_algo_rows": 0,
                "algo_scopes_checked": 16,
                "algo_received_at_ms": 123,
                "authenticated_reads_only": true
            })
        );
    }
}
