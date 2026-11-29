use super::*;

#[test]
fn research_capabilities_fit_the_public_edge_response_budget() {
    // Edge limits normal MCP responses to 12_288 bytes, including the native
    // response envelope. Reserve 288 bytes for that envelope and request ID.
    let capabilities = research_capabilities();
    let bytes = serde_json::to_vec(&capabilities).expect("capabilities serialize");
    assert!(
        bytes.len() <= 12_000,
        "research.capabilities has {} bytes before the Edge response envelope (12_000 max)",
        bytes.len()
    );
    assert_eq!(
        capabilities["graph_grid"]["available_result_views"],
        json!(["summary", "variants", "export"])
    );
    assert!(
        capabilities["graph_grid"]["oos"]
            .as_str()
            .unwrap()
            .contains("variants_sha_bound_oos_comparison")
    );
}

#[test]
fn portfolio_capabilities_advertise_both_live_verified_and_opt_in_validation_modes() {
    let caps = &research_capabilities()["portfolio_backtest"];
    assert_eq!(caps["action"], "portfolio_backtest");
    assert_eq!(
        caps["version"],
        okx_research_protocol::analytics::PORTFOLIO_BACKTEST_VERSION
    );
    assert_eq!(
        caps["validation_version"],
        super::portfolio_validation::ROOT_SCHEMA
    );
    assert_eq!(caps["max_bars_per_source"], 8192);
    assert_eq!(caps["max_combined_graph_cells"], 8_000_000);
    assert_eq!(caps["data_mode"], "counterfactual");
    assert_eq!(caps["historical_publication_verified"], false);
    assert_eq!(caps["trading_authority"], false);
    assert_eq!(caps["side_effects"], "none");
    assert_eq!(
        caps["available_result_views"],
        json!(["summary", "trades", "equity", "export"])
    );
    let validation = &caps["validation"];
    assert_eq!(validation["kind"], "expanding_walk_forward");
    assert_eq!(
        validation["train_fraction_bps"],
        json!({"min":5000,"max":9000})
    );
    assert_eq!(validation["folds"], json!({"min":2,"max":4}));
    assert_eq!(validation["minimum_effective_train_bars"], 60);
    assert_eq!(
        validation["effective_train_bars_basis"],
        "train_end_index_minus_native_graph_warmup_bars"
    );
    assert_eq!(
        validation["candidates"],
        json!({"min":2,"max":8,"base":"implicit_current_weights"})
    );
    assert_eq!(
        validation["selection"],
        "train_net_pnl_desc_drawdown_asc_id_asc"
    );
    assert_eq!(
        validation["stress"],
        "frozen_oos_fee_plus_5_slip_plus_5_joint_plus_10"
    );
    assert_eq!(
        validation["test_fold_capital"],
        "fresh_10000_each_no_compounding"
    );
    assert_eq!(validation["statistical_significance"], "not_evaluated");
    assert_eq!(validation["full_semantic_export"], true);
    assert_eq!(
        validation["available_result_views"],
        json!(["summary", "trades", "equity", "export"])
    );
}

#[test]
fn pair_residual_capabilities_explicitly_reject_price_spread_and_trading_claims() {
    let caps = &research_capabilities()["pair_residual_study"];
    assert_eq!(caps["action"], "pair_residual_study");
    assert_eq!(
        caps["version"],
        okx_research_protocol::analytics::PAIR_RESIDUAL_STUDY_VERSION
    );
    assert_eq!(
        caps["models"],
        json!([
            "fixed_return_beta",
            "train_prefix_return_ols_v1",
            "train_prefix_return_ols_diagnostics_v1",
            "expanding_walk_forward_return_ols_v1",
            "sensitivity_walk_forward_v1",
            "lagged_return_ols_v1"
        ])
    );
    assert_eq!(caps["train_fraction_bps"]["min"], 5_000);
    assert_eq!(caps["train_fraction_bps"]["max"], 9_000);
    assert_eq!(caps["train_min_valid_pairs"], 30);
    assert_eq!(caps["train_ols_has_intercept"], true);
    assert_eq!(caps["sensitivity"]["max_configurations"], 8);
    assert_eq!(
        caps["sensitivity"]["max_total_fold_bar_evaluations"],
        8_000_000
    );
    assert_eq!(caps["sensitivity"]["folds"], json!({"min":2,"max":4}));
    assert_eq!(
        caps["sensitivity"]["comparison"],
        "not_proven_distinct_train_and_holdout_clocks"
    );
    assert_eq!(caps["sensitivity"]["selection"], "none");
    assert_eq!(
        caps["sensitivity"]["case_cursor"],
        "case:INDEX_zero_based_summary_only"
    );
    assert_eq!(caps["lagged_return_ols"]["predictor_lag_bars"], 1);
    assert_eq!(
        caps["lagged_return_ols"]["raw_source_coverage_distinct_from_shifted_predictor_coverage"],
        true
    );
    assert_eq!(caps["lagged_return_ols"]["live_forecast_verified"], false);
    assert_eq!(caps["lagged_return_ols"]["no_silent_fill"], true);
    assert_eq!(
        caps["train_ols_score"],
        "holdout_only_with_frozen_coefficients"
    );
    assert_eq!(
        caps["join_policy"],
        "exact_closed_only_no_asof_or_cross_timeframe_resampling"
    );
    assert_eq!(caps["residual_unit"], "ratio");
    assert_eq!(caps["beta_unit"], "coefficient");
    assert_eq!(caps["available_result_views"], json!(["summary", "export"]));
    assert_eq!(caps["semantic_reexecution_verified"], false);
    assert_eq!(caps["historical_publication_verified"], false);
    assert_eq!(
        caps["ols_estimation"],
        "causal_frozen_train_prefix_single_predictor_only"
    );
    assert_eq!(caps["cointegration_claim"], false);
    assert_eq!(caps["price_spread"], false);
    assert_eq!(caps["trading_authority"], false);
    assert_eq!(caps["position_ledger"], false);
}

#[test]
fn joint_series_discovery_is_explicit_about_inputs_mathematics_and_missing_proof() {
    let joint = &research_capabilities()["joint_analysis"];
    assert_eq!(joint["action"], "joint_analysis");
    assert_eq!(
        joint["input"],
        "two_immutable_sha256_spot_ohlcv_source_ports"
    );
    assert_eq!(
        joint["join_policies"],
        json!(["exact_closed", "last_completed"])
    );
    assert_eq!(joint["min_paired_returns_for_pearson"], 30);
    assert_eq!(
        joint["available_result_views"],
        json!(["summary", "export"])
    );
    assert_eq!(joint["historical_publication_verified"], false);
    assert_eq!(joint["trading_authority"], false);
    assert_eq!(joint["position_ledger"], false);
}

#[test]
fn joint_native_graph_study_capabilities_keep_both_streams_and_missingness_explicit() {
    let joint = &research_capabilities()["joint_graph_study"];
    assert_eq!(joint["action"], "joint_graph_study");
    assert_eq!(
        joint["version"],
        okx_research_protocol::analytics::JOINT_GRAPH_STUDY_VERSION
    );
    assert_eq!(
        joint["input"],
        "two_immutable_sha256_spot_ohlcv_native_graph_ports"
    );
    assert_eq!(
        joint["join_policies"],
        json!(["exact_closed", "last_completed"])
    );
    assert_eq!(joint["gates"], json!(["and", "or"]));
    assert_eq!(joint["max_graph_steps_each"], 32);
    assert_eq!(joint["max_combined_graph_cells"], 8_000_000);
    assert_eq!(joint["max_total_source_bars"], 1_000_000);
    assert_eq!(joint["native_graph_missing_policy"], "hold_required");
    assert_eq!(
        joint["native_warmup"],
        "each_independent_graph_on_own_closed_grid_before_join"
    );
    assert_eq!(
        joint["summary_native_warmup_fields"],
        json!([
            "primary_graph_native_warmup_bars",
            "secondary_graph_native_warmup_bars"
        ])
    );
    assert_eq!(
        joint["native_signal_unavailable"],
        "null_during_native_warmup_or_missing_graph_value_never_converted_to_false"
    );
    assert_eq!(
        joint["primary_and_secondary_signal_units"],
        "boolean_or_event_only"
    );
    assert_eq!(
        joint["available_result_views"],
        json!(["summary", "export"])
    );
    assert_eq!(joint["data_mode"], "counterfactual");
    assert_eq!(joint["historical_publication_verified"], false);
    assert_eq!(joint["semantic_reexecution_verified"], false);
    assert_eq!(joint["model_next_open_replay"], false);
    assert_eq!(joint["position_ledger"], false);
    assert_eq!(joint["trading_authority"], false);
    assert_eq!(joint["fx_conversion"], false);
}

#[test]
fn graph_backtest_capabilities_follow_the_same_typed_catalog_as_market_and_compiler() {
    let capabilities = research_capabilities();
    let contracts = okx_analysis::query_plan::series_operation_contracts();
    let supported = contracts
        .iter()
        .filter(|contract| contract.graph_backtest_supported)
        .map(|contract| contract.op)
        .collect::<Vec<_>>();
    let unavailable = contracts
        .iter()
        .filter(|contract| !contract.graph_backtest_supported)
        .map(|contract| contract.op)
        .collect::<Vec<_>>();
    assert_eq!(
        capabilities["graph_backtest"]["supported_operators"],
        json!(supported)
    );
    assert_eq!(
        capabilities["graph_backtest"]["unavailable_operators"],
        json!(unavailable)
    );
    assert_eq!(supported.len(), 26);
    let graph_sources = okx_analysis::query_plan::series_source_contracts()
        .into_iter()
        .filter(|contract| contract.graph_backtest_supported)
        .map(|contract| contract.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        capabilities["graph_backtest"]["sources"],
        json!(graph_sources)
    );
    assert_eq!(
        graph_sources,
        vec!["open", "high", "low", "close", "volume"]
    );
    assert_eq!(
        unavailable,
        vec![okx_research_protocol::strategy_contract::SeriesOp::ForwardReturnLabel]
    );
    assert_eq!(capabilities["graph_backtest"]["trading_authority"], false);
    assert_eq!(
        capabilities["graph_backtest"]["oos"]["split"],
        "train_70_holdout_30"
    );
    assert_eq!(
        capabilities["graph_backtest"]["oos"]["selection"],
        "fixed_graph_no_model_fitting"
    );
    assert_eq!(capabilities["oos"]["single_graph_train_holdout"], true);
    assert_eq!(capabilities["oos"]["single_graph_optimization"], false);
}

#[test]
fn t10_capabilities_separate_memory_permit_from_observed_rss_and_full_slo() {
    let caps = research_capabilities();
    assert_eq!(caps["limits"]["research_memory_total_mib"], 4096);
    assert_eq!(caps["limits"]["max_heavy_concurrent_jobs"], 2);
    assert_eq!(
        caps["resource_proof"]["memory_admission"],
        "shared_estimated_mib_permit_lease_through_terminal_sql_attempt"
    );
    assert_eq!(
        caps["resource_proof"]["cancel_while_waiting"],
        "both_heavy_and_memory_permits_released"
    );
    assert_eq!(
        caps["resource_proof"]["memory_measurement_scope"],
        "whole_process_not_per_job_and_not_hard_enforcement"
    );
    assert_eq!(
        caps["resource_proof"]["mcp_and_finance_under_load"],
        "not_evaluated"
    );
    assert_eq!(caps["ipc_isolation"]["critical_in_flight"], 2);
    assert_eq!(caps["ipc_isolation"]["observation_in_flight"], 4);
    assert_eq!(caps["ipc_isolation"]["work_in_flight"], 32);
    assert_eq!(
        caps["ipc_isolation"]["observation_commands"],
        json!(["explain", "capabilities", "status", "list"])
    );
    assert_eq!(
        caps["ipc_isolation"]["engine_and_finance_slo_under_load"],
        "not_evaluated"
    );
}
#[test]
fn native_capabilities_do_not_advertise_unavailable_historical_mode() {
    let report = research_capabilities();
    assert_eq!(report["supported_data_modes"], json!(["counterfactual"]));
    assert_eq!(
        report["unavailable_data_modes"][0]["reason_code"],
        "HISTORICAL_RULES_AND_FEES_UNAVAILABLE"
    );
    assert_eq!(report["limits"]["max_grid_variants"], 64);
    assert_eq!(report["strategy_ids"].as_array().unwrap().len(), 3);
    assert_eq!(
        report["strategy_definitions"]["close_breakout_v1"]["parameters"]["lookback"]["min"],
        2
    );
    assert_eq!(report["decisions"]["trading_authority"], false);
    assert_eq!(
        report["economics"]["replay_products"],
        json!(["spot", "linear_swap"])
    );
    assert_eq!(
        report["economics"]["counterfactual_oracle"]["cashflow_attribution"]["identity"],
        "gross_minus_fees_minus_signed_funding_equals_net"
    );
    assert_eq!(
        report["economics"]["counterfactual_oracle"]["cashflow_attribution"]["signed_funding"],
        true
    );
    assert_eq!(
        report["economics"]["counterfactual_oracle"]["fx_conversion"],
        false
    );
    assert_eq!(
        report["economics"]["observed_funding"]["settlement_join"],
        "funding_event_at_preceding_closed_bar_end_no_forward_fill"
    );
    assert_eq!(
        report["economics"]["observed_funding"]["publication_time_verified"],
        false
    );
    assert_eq!(
        report["economics"]["observed_funding"]["observation_semantics"],
        "observed_zero_distinct_from_absent_settlement"
    );
    assert_eq!(
        report["economics"]["observed_funding"]["export_evidence"],
        "capture_counts_and_every_replay_bar_projection_verified"
    );
    assert!(report["economics"]["observed_funding"]["expected_events"].is_null());
    assert_eq!(
        report["source_evidence"]["funding_event_capture_when_requested"],
        true
    );
}
