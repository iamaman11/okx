//! Independent, hand-calculated balance-sheet fixtures for P1-B1.
//!
//! These tests intentionally don't call the production Money helper (or use
//! the production ledger's arithmetic as their expected-value oracle).
//! All fixture amounts below are closed-form values in quote currency.

use okx_research::portfolio_replay::{
    BasketAssetRules, BasketReplayRules, BasketTargetExposure, PortfolioReplayRules,
    PortfolioTargetExposure, replay_basket, replay_portfolio,
};
use okx_research::strategy_registry::Bar;
use serde_json::{Value, to_value};

const HOUR: u64 = 3_600_000;

fn bar(index: u64, open: f64, close: f64) -> Bar {
    Bar {
        time: index * HOUR,
        open,
        high: open.max(close),
        low: open.min(close),
        close,
        volume: 100.0,
        funding_rate: None,
    }
}

fn rules(lot: &str, minimum: &str) -> PortfolioReplayRules {
    PortfolioReplayRules {
        primary_lot_size: lot.into(),
        secondary_lot_size: lot.into(),
        min_notional_quote: minimum.into(),
    }
}

fn weights(primary_bps: u16, secondary_bps: u16) -> PortfolioTargetExposure {
    PortfolioTargetExposure::SetWeights {
        primary_bps,
        secondary_bps,
    }
}

#[allow(clippy::too_many_arguments)]
fn replay(
    primary: &[Bar],
    secondary: &[Bar],
    decisions: &[PortfolioTargetExposure],
    lot: &str,
    minimum: &str,
    fee_bps: f64,
    slippage_bps: f64,
    start: usize,
    end: usize,
) -> Result<Value, String> {
    replay_portfolio(
        primary,
        secondary,
        decisions,
        &rules(lot, minimum),
        fee_bps,
        slippage_bps,
        HOUR,
        start,
        end,
        &|| false,
    )
    .and_then(|result| to_value(result).map_err(|error| error.to_string()))
}

#[test]
fn two_assets_one_cash_ledger_next_open_numerical_oracle() {
    // Close 0 sets 40% BTC, 30% ETH, 30% cash. There is no execution at
    // close 0. Open 1 (100/50) buys exactly 40/60 base units, leaving 3,000.
    // Close 1 (110/45) marks 40*110 + 60*45 + 3000 = 10,100 (+1%).
    // The prior close used for *quantity intent* is also 100/50 here. This
    // fixture isolates the ledger's arithmetic from gap repricing.
    let btc = [bar(0, 777.0, 100.0), bar(1, 100.0, 110.0)];
    let eth = [bar(0, 123.0, 50.0), bar(1, 50.0, 45.0)];
    let result = replay(
        &btc,
        &eth,
        &[weights(4000, 3000), PortfolioTargetExposure::NoTrade],
        "1",
        "1",
        0.0,
        0.0,
        1,
        2,
    )
    .unwrap();
    assert_eq!(result["summary"]["final_nav_exact"], "10100");
    assert_eq!(result["summary"]["net_pnl_exact"], "100");
    assert_eq!(result["summary"]["fees_exact"], "0");
    assert_eq!(result["summary"]["final_cash_exact"], "3000");
    assert_eq!(result["summary"]["final_primary_base_exact"], "40");
    assert_eq!(result["summary"]["final_secondary_base_exact"], "60");
    assert_eq!(result["trades"].as_array().unwrap().len(), 2);
    assert_eq!(result["trades"][0]["time_ms"], HOUR);
    assert_eq!(result["trades"][0]["quantity_exact"], "40");
    assert_eq!(result["trades"][0]["notional_exact"], "4000");
    assert_eq!(result["trades"][1]["quantity_exact"], "60");
    assert_eq!(result["trades"][1]["notional_exact"], "3000");
    // Equity is valued on the *close* of bar 1, not mislabeled by its open.
    assert_eq!(result["equity"][0]["time_ms"], 2 * HOUR);
    assert_eq!(result["equity"][0]["nav_exact"], "10100");
}

#[test]
fn future_open_can_change_cash_limited_fill_but_not_past_quantity_intent() {
    // An all-BTC decision at close 0 sees 100 USDT and intends 100 BTC.
    // When only the *future* opening price is lowered to 50, a causal
    // implementation still buys 100 BTC and retains 5k cash. Recalculating
    // the target quantity from the future open would incorrectly buy 200.
    let decision = [weights(10000, 0), PortfolioTargetExposure::NoTrade];
    let cheap_open = [bar(0, 100.0, 100.0), bar(1, 50.0, 50.0)];
    let expensive_open = [bar(0, 100.0, 100.0), bar(1, 200.0, 200.0)];
    let eth = [bar(0, 50.0, 50.0), bar(1, 50.0, 50.0)];
    let cheap = replay(&cheap_open, &eth, &decision, "1", "1", 0.0, 0.0, 1, 2).unwrap();
    let expensive = replay(&expensive_open, &eth, &decision, "1", "1", 0.0, 0.0, 1, 2).unwrap();
    assert_eq!(cheap["summary"]["final_primary_base_exact"], "100");
    assert_eq!(cheap["summary"]["final_cash_exact"], "5000");
    // At open 200, only 50 of the intended 100 units fit available cash.
    assert_eq!(expensive["summary"]["final_primary_base_exact"], "50");
    assert_eq!(expensive["summary"]["final_cash_exact"], "0");
}

#[test]
fn shared_cash_shortage_is_allocated_proportionally_without_asset_order_bias() {
    // Both targets are determined at close=100. The next open gaps to 200;
    // the two precommitted purchase intents of 50 base units each would cost
    // 20,000, but the single account holds only 10,000. Pro-rata allocation
    // buys 25 of EACH, never 50 primary and zero secondary merely because of
    // iteration order.
    let first = [bar(0, 100.0, 100.0), bar(1, 200.0, 200.0)];
    let second = [bar(0, 100.0, 100.0), bar(1, 200.0, 200.0)];
    let equal = replay(
        &first,
        &second,
        &[weights(5000, 5000), PortfolioTargetExposure::NoTrade],
        "1",
        "1",
        0.0,
        0.0,
        1,
        2,
    )
    .unwrap();
    assert_eq!(equal["summary"]["final_primary_base_exact"], "25");
    assert_eq!(equal["summary"]["final_secondary_base_exact"], "25");
    assert_eq!(equal["summary"]["final_cash_exact"], "0");
    assert_eq!(equal["summary"]["final_nav_exact"], "10000");

    // The second fixture deliberately uses unequal weights. Swapping asset
    // order AND weights must merely swap the two base quantities, preserving
    // aggregate economics. Any sequential primary-first buy cap fails.
    let smaller_primary = replay(
        &first,
        &second,
        &[weights(3000, 7000), PortfolioTargetExposure::NoTrade],
        "1",
        "1",
        0.0,
        0.0,
        1,
        2,
    )
    .unwrap();
    let smaller_secondary = replay(
        &second,
        &first,
        &[weights(7000, 3000), PortfolioTargetExposure::NoTrade],
        "1",
        "1",
        0.0,
        0.0,
        1,
        2,
    )
    .unwrap();
    assert_eq!(smaller_primary["summary"]["final_primary_base_exact"], "15");
    assert_eq!(
        smaller_primary["summary"]["final_secondary_base_exact"],
        "35"
    );
    assert_eq!(
        smaller_secondary["summary"]["final_primary_base_exact"],
        "35"
    );
    assert_eq!(
        smaller_secondary["summary"]["final_secondary_base_exact"],
        "15"
    );
    assert_eq!(smaller_primary["summary"]["final_cash_exact"], "0");
    assert_eq!(smaller_secondary["summary"]["final_cash_exact"], "0");
    assert_eq!(smaller_primary["summary"]["final_nav_exact"], "10000");
    assert_eq!(smaller_secondary["summary"]["final_nav_exact"], "10000");
}

#[test]
fn microlot_pro_rata_cash_fee_and_slippage_exact_oracle() {
    // Independent fixed-point oracle, not a call into the replay's payment
    // helper: prior close=100, intended 50+50 base; next open=200. With
    // +13 bps adverse slip, fill=200.26; +37 bps taker fee means exact cost
    // per base 200.26*(1+0.0037) = 201.000962 USDT. The two 50-base
    // requests total 20,100.0962, exceeding 10k. Uniform cash scaling and
    // 0.001-base rounding gives 24.875 of each.
    // Each notional=4,981.4675, fee=18.43142975, spend=4,999.89892975;
    // residual cash=0.2021405, total fees=36.8628595. Marking at the
    // candle's clean close 200 gives NAV=9,950.2021405. All amounts are
    // finite decimal arithmetic and no asset receives a privileged fill.
    let btc = [bar(0, 100.0, 100.0), bar(1, 200.0, 200.0)];
    let eth = [bar(0, 100.0, 100.0), bar(1, 200.0, 200.0)];
    let decision = [weights(5000, 5000), PortfolioTargetExposure::NoTrade];
    let result = replay(&btc, &eth, &decision, "0.001", "0.01", 37.0, 13.0, 1, 2).unwrap();
    assert_eq!(result["summary"]["final_primary_base_exact"], "24.875");
    assert_eq!(result["summary"]["final_secondary_base_exact"], "24.875");
    assert_eq!(result["summary"]["fees_exact"], "36.8628595");
    assert_eq!(result["summary"]["final_cash_exact"], "0.2021405");
    assert_eq!(result["summary"]["final_nav_exact"], "9950.2021405");
    assert_eq!(result["summary"]["net_pnl_exact"], "-49.7978595");
    assert_eq!(result["trades"].as_array().unwrap().len(), 2);
    for fill in result["trades"].as_array().unwrap() {
        assert_eq!(fill["quantity_exact"], "24.875");
        assert_eq!(fill["execution_price_exact"], "200.26");
        assert_eq!(fill["notional_exact"], "4981.4675");
        assert_eq!(fill["fee_exact"], "18.43142975");
    }

    let reversed = replay(&eth, &btc, &decision, "0.001", "0.01", 37.0, 13.0, 1, 2).unwrap();
    assert_eq!(reversed["summary"]["final_cash_exact"], "0.2021405");
    assert_eq!(reversed["summary"]["final_nav_exact"], "9950.2021405");
    assert_eq!(reversed["summary"]["fees_exact"], "36.8628595");
}

#[test]
fn fees_consume_quote_cash_and_cannot_create_implicit_borrowing() {
    // 100% BTC target: 100 units at price 100 would cost 10,100 after 1%
    // fee. The cash constraint reduces the fill to floor(10000/101, 0.01)
    // = 99.00 units: notional 9900, fee 99, cash 1, NAV at mark 100 = 9901.
    let btc = [bar(0, 100.0, 100.0), bar(1, 100.0, 100.0)];
    let eth = [bar(0, 50.0, 50.0), bar(1, 50.0, 50.0)];
    let result = replay(
        &btc,
        &eth,
        &[weights(10000, 0), PortfolioTargetExposure::NoTrade],
        "0.01",
        "1",
        100.0,
        0.0,
        1,
        2,
    )
    .unwrap();
    assert_eq!(result["summary"]["final_primary_base_exact"], "99");
    assert_eq!(result["summary"]["final_cash_exact"], "1");
    assert_eq!(result["summary"]["fees_exact"], "99");
    assert_eq!(result["summary"]["final_nav_exact"], "9901");
    assert_eq!(result["summary"]["net_pnl_exact"], "-99");
    assert_eq!(result["trades"][0]["notional_exact"], "9900");
    assert_eq!(result["trades"][0]["fee_exact"], "99");
}

#[test]
fn max_drawdown_uses_single_portfolio_nav_peak_not_component_peaks() {
    // First NAV=10,100; next NAV=3,000+40*90+60*40=9,000.
    // Drawdown is exactly 1,100 / 10,100 = 0.108910891089... .
    let btc = [
        bar(0, 100.0, 100.0),
        bar(1, 100.0, 110.0),
        bar(2, 110.0, 90.0),
    ];
    let eth = [bar(0, 50.0, 50.0), bar(1, 50.0, 45.0), bar(2, 45.0, 40.0)];
    let result = replay(
        &btc,
        &eth,
        &[
            weights(4000, 3000),
            PortfolioTargetExposure::NoTrade,
            PortfolioTargetExposure::NoTrade,
        ],
        "1",
        "1",
        0.0,
        0.0,
        1,
        3,
    )
    .unwrap();
    assert_eq!(result["summary"]["final_nav_exact"], "9000");
    let drawdown = result["summary"]["max_drawdown_fraction"].as_f64().unwrap();
    assert!((drawdown - 1100.0 / 10100.0).abs() < 1e-12);
}

#[test]
fn adverse_slippage_is_a_real_equity_cost_even_without_explicit_fee() {
    // 1% adverse buy slip changes fill price 100 -> 101, while the subsequent
    // mark remains 100. With lot 1, the spend fits only 99 units: 9999 used,
    // 1 cash, NAV 99*100+1=9901. No imaginary leveraged 100th unit.
    let btc = [bar(0, 100.0, 100.0), bar(1, 100.0, 100.0)];
    let eth = [bar(0, 50.0, 50.0), bar(1, 50.0, 50.0)];
    let result = replay(
        &btc,
        &eth,
        &[weights(10000, 0), PortfolioTargetExposure::NoTrade],
        "1",
        "1",
        0.0,
        100.0,
        1,
        2,
    )
    .unwrap();
    assert_eq!(result["summary"]["final_primary_base_exact"], "99");
    assert_eq!(result["summary"]["final_cash_exact"], "1");
    assert_eq!(result["summary"]["fees_exact"], "0");
    assert_eq!(result["summary"]["final_nav_exact"], "9901");
}

#[test]
fn below_minimum_notional_cannot_be_an_unreported_fractional_fill() {
    // 1 bps of 10k is 1 USDT, below explicitly assumed minimum 10 USDT.
    // The only conservative first-version policy is a skipped fill.
    let btc = [bar(0, 100.0, 100.0), bar(1, 100.0, 100.0)];
    let eth = [bar(0, 50.0, 50.0), bar(1, 50.0, 50.0)];
    let result = replay(
        &btc,
        &eth,
        &[weights(1, 0), PortfolioTargetExposure::NoTrade],
        "0.001",
        "10",
        0.0,
        0.0,
        1,
        2,
    )
    .unwrap();
    assert!(result["trades"].as_array().unwrap().is_empty());
    assert_eq!(result["summary"]["final_cash_exact"], "10000");
    assert_eq!(result["summary"]["final_nav_exact"], "10000");
}

#[test]
fn moving_from_btc_to_eth_sells_before_buying_and_stays_cash_solvency() {
    // At open 1, put 10k into 100 BTC. At open 2, price BTC=120;
    // liquidate 100 BTC for 12k and buy 200 ETH at 60. Starting the ETH
    // purchase before the BTC sale would violate no borrowing.
    let btc = [
        bar(0, 100.0, 100.0),
        bar(1, 100.0, 100.0),
        bar(2, 120.0, 120.0),
    ];
    let eth = [bar(0, 50.0, 50.0), bar(1, 50.0, 50.0), bar(2, 60.0, 60.0)];
    let result = replay(
        &btc,
        &eth,
        &[
            weights(10000, 0),
            weights(0, 10000),
            PortfolioTargetExposure::NoTrade,
        ],
        "1",
        "1",
        0.0,
        0.0,
        1,
        3,
    )
    .unwrap();
    assert_eq!(result["summary"]["final_nav_exact"], "12000");
    assert_eq!(result["summary"]["net_pnl_exact"], "2000");
    assert_eq!(result["summary"]["final_primary_base_exact"], "0");
    assert_eq!(result["summary"]["final_secondary_base_exact"], "200");
    assert_eq!(result["summary"]["final_cash_exact"], "0");
    assert_eq!(result["trades"].as_array().unwrap().len(), 3);
}

#[test]
fn intentional_no_trade_and_unknown_do_not_mean_liquidate_to_cash() {
    let btc = [
        bar(0, 100.0, 100.0),
        bar(1, 100.0, 100.0),
        bar(2, 110.0, 110.0),
        bar(3, 120.0, 120.0),
    ];
    let eth = [
        bar(0, 50.0, 50.0),
        bar(1, 50.0, 50.0),
        bar(2, 50.0, 50.0),
        bar(3, 50.0, 50.0),
    ];
    let result = replay(
        &btc,
        &eth,
        &[
            weights(10000, 0),
            PortfolioTargetExposure::NoTrade,
            PortfolioTargetExposure::Unknown {
                reason: "NO_CLOSED_BAR".into(),
            },
            PortfolioTargetExposure::NoTrade,
        ],
        "1",
        "1",
        0.0,
        0.0,
        1,
        4,
    )
    .unwrap();
    assert_eq!(result["trades"].as_array().unwrap().len(), 1);
    assert_eq!(result["summary"]["final_cash_exact"], "0");
    assert_eq!(result["summary"]["final_primary_base_exact"], "100");
    assert_eq!(result["summary"]["final_nav_exact"], "12000");
}

#[test]
fn oos_starts_with_fresh_ten_thousand_even_after_train_wealth_changes() {
    // The train prefix can contain arbitrary earlier targets and prices.
    // The OOS replay starts with a fresh 10k, yet can consume the last train
    // close's *signal* as its first next-open target. No training cash leaks.
    let btc = [bar(0, 10.0, 10.0), bar(1, 10.0, 10.0), bar(2, 100.0, 110.0)];
    let eth = [bar(0, 5.0, 5.0), bar(1, 5.0, 5.0), bar(2, 50.0, 50.0)];
    let result = replay(
        &btc,
        &eth,
        &[
            weights(0, 10000),
            weights(10000, 0),
            PortfolioTargetExposure::NoTrade,
        ],
        "1",
        "1",
        0.0,
        0.0,
        2,
        3,
    )
    .unwrap();
    assert_eq!(result["summary"]["initial_nav_exact"], "10000");
    assert_eq!(result["summary"]["final_nav_exact"], "11000");
    assert_eq!(result["summary"]["final_primary_base_exact"], "100");
}

#[test]
fn changed_future_suffix_cannot_rewrite_train_money_or_result_identity() {
    // Scoring stops before index 3. All bars and signal decisions at/after
    // index 3 are a future suffix and must not influence train accounting,
    // booked fills, cash/equity or its content-addressed result identity.
    let btc = [
        bar(0, 100.0, 100.0),
        bar(1, 100.0, 110.0),
        bar(2, 110.0, 100.0),
        bar(3, 120.0, 120.0),
        bar(4, 130.0, 130.0),
    ];
    let eth = [
        bar(0, 50.0, 50.0),
        bar(1, 50.0, 45.0),
        bar(2, 45.0, 47.0),
        bar(3, 51.0, 51.0),
        bar(4, 52.0, 52.0),
    ];
    let decisions = [
        weights(4000, 3000),
        PortfolioTargetExposure::NoTrade,
        PortfolioTargetExposure::NoTrade,
        weights(0, 10000),
        PortfolioTargetExposure::NoTrade,
    ];
    let original = replay(&btc, &eth, &decisions, "1", "1", 0.0, 0.0, 1, 3).unwrap();
    let mut changed_btc = btc.clone();
    let mut changed_eth = eth.clone();
    changed_btc[3] = bar(3, 999.0, 1000.0);
    changed_btc[4] = bar(4, 800.0, 799.0);
    changed_eth[3] = bar(3, 0.1, 0.2);
    changed_eth[4] = bar(4, 0.2, 0.1);
    let mut changed_decisions = decisions;
    changed_decisions[3] = weights(10000, 0);
    changed_decisions[4] = weights(5000, 5000);
    let with_poison = replay(
        &changed_btc,
        &changed_eth,
        &changed_decisions,
        "1",
        "1",
        0.0,
        0.0,
        1,
        3,
    )
    .unwrap();
    assert_eq!(with_poison, original);
}

#[test]
fn malformed_cross_source_grid_or_excessive_weights_are_rejected() {
    let btc = [bar(0, 100.0, 100.0), bar(1, 100.0, 100.0)];
    let eth = [bar(0, 50.0, 50.0), bar(2, 50.0, 50.0)];
    assert!(
        replay(
            &btc,
            &eth,
            &[weights(1000, 1000), PortfolioTargetExposure::NoTrade],
            "1",
            "1",
            0.0,
            0.0,
            1,
            2,
        )
        .is_err()
    );
    let aligned_eth = [bar(0, 50.0, 50.0), bar(1, 50.0, 50.0)];
    assert!(
        replay(
            &btc,
            &aligned_eth,
            &[weights(10000, 10000), PortfolioTargetExposure::NoTrade],
            "1",
            "1",
            0.0,
            0.0,
            1,
            2,
        )
        .is_err()
    );
}

fn basket_rules(capital: &str, assets: usize) -> BasketReplayRules {
    BasketReplayRules {
        initial_cash_quote: capital.into(),
        assets: vec![
            BasketAssetRules {
                lot_size: "1".into(),
                min_notional_quote: "1".into(),
            };
            assets
        ],
    }
}

#[test]
fn three_asset_custom_capital_cash_fee_and_joint_drawdown_oracle() {
    let a = [
        bar(0, 100.0, 100.0),
        bar(1, 100.0, 110.0),
        bar(2, 110.0, 90.0),
    ];
    let b = [bar(0, 50.0, 50.0), bar(1, 50.0, 45.0), bar(2, 45.0, 40.0)];
    let c = [bar(0, 20.0, 20.0), bar(1, 20.0, 22.0), bar(2, 22.0, 20.0)];
    let decisions = [
        BasketTargetExposure::SetWeights {
            weights_bps: vec![3000, 2000, 1000],
        },
        BasketTargetExposure::NoTrade,
        BasketTargetExposure::NoTrade,
    ];
    let rules = basket_rules("12000", 3);
    let result = replay_basket(
        &[&a, &b, &c],
        &decisions,
        &rules,
        100.0,
        0.0,
        HOUR,
        1,
        3,
        &|| false,
    )
    .unwrap();
    // Prior close: 3600/100=36, 2400/50=48, 1200/20=60.
    // 7200 spend + 72 fee; first close holdings=7440, second=6360.
    assert_eq!(result.summary.initial_nav_exact, "12000");
    assert_eq!(result.summary.final_base_exact, ["36", "48", "60"]);
    assert_eq!(result.summary.final_cash_exact, "4728");
    assert_eq!(result.summary.fees_exact, "72");
    assert_eq!(result.equity[0].gross_exposure_quote_exact, "7440");
    assert_eq!(result.equity[0].nav_exact, "12168");
    assert_eq!(result.summary.final_nav_exact, "11088");
    assert_eq!(result.summary.net_pnl_exact, "-912");
    assert_eq!(result.trades.len(), 3);
    assert!((result.summary.max_drawdown_fraction - 1080.0 / 12168.0).abs() < 1e-12);
    let repeated = replay_basket(
        &[&a, &b, &c],
        &decisions,
        &rules,
        100.0,
        0.0,
        HOUR,
        1,
        3,
        &|| false,
    )
    .unwrap();
    assert_eq!(result, repeated);
}

#[test]
fn basket_roster_budget_cash_scaling_and_cancellation() {
    let a = [bar(0, 100.0, 100.0), bar(1, 200.0, 200.0)];
    let b = a.clone();
    let c = a.clone();
    let sources: &[&[Bar]] = &[&a, &b, &c];
    let rules = basket_rules("10000", 3);
    let target = |weights_bps| {
        [
            BasketTargetExposure::SetWeights { weights_bps },
            BasketTargetExposure::NoTrade,
        ]
    };
    let replay =
        |sources: &[&[Bar]], decisions: &[BasketTargetExposure], rules: &BasketReplayRules| {
            replay_basket(sources, decisions, rules, 0.0, 0.0, HOUR, 1, 2, &|| false)
        };
    let result = replay(sources, &target(vec![2000, 3000, 5000]), &rules).unwrap();
    assert_eq!(result.summary.final_base_exact, ["10", "15", "25"]);
    assert_eq!(result.summary.final_cash_exact, "0");
    assert_eq!(result.summary.final_nav_exact, "10000");
    let swapped = replay(&[&c, &b, &a], &target(vec![5000, 3000, 2000]), &rules).unwrap();
    assert_eq!(swapped.summary.final_base_exact, ["25", "15", "10"]);
    assert_eq!(
        swapped.summary.final_nav_exact,
        result.summary.final_nav_exact
    );
    assert!(replay(sources, &target(vec![5000, 5000, 1]), &rules).is_err());
    assert!(replay(sources, &target(vec![1000, 2000]), &rules).is_err());
    assert!(
        replay(
            sources,
            &target(vec![1000, 2000, 3000]),
            &basket_rules("0", 3)
        )
        .is_err()
    );
    assert!(replay(&[], &target(vec![]), &basket_rules("10000", 0)).is_err());
    assert!(replay(&[&a, &b], &target(vec![1000, 2000]), &rules).is_err());
    assert_eq!(
        replay_basket(
            sources,
            &target(vec![2000, 3000, 5000]),
            &rules,
            0.0,
            0.0,
            HOUR,
            1,
            2,
            &|| true
        )
        .unwrap_err(),
        "CANCELLED"
    );
}
