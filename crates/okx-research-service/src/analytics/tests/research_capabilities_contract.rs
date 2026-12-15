use super::*;

#[test]
fn compact_capabilities_discovery_is_complete_and_bounded() {
    use ResearchCapabilitySection as Section;
    let overview = research_capabilities_section(Some(Section::Overview));
    assert_eq!(overview["schema"], "okx.research.capabilities.overview/v1");
    assert_eq!(overview["quality"], "fresh");
    assert_eq!(overview["trading_authority"], false);
    let names = overview["sections"].as_array().unwrap();
    assert_eq!(overview["section_count"], names.len());
    let unique = names
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(unique.len(), names.len());
    crate::edge_runtime::assert_catalog_fits_transport(&overview);
    assert!(names.iter().any(|value| value == "pin_dataset"));
    assert!(names.iter().any(|value| value == "dated_source"));
    assert!(names.iter().any(|value| value == "event_study"));
    assert!(names.iter().any(|value| value == "multivariate_study"));
    assert!(names.iter().any(|value| value == "hypothesis_study"));
    assert!(names.iter().any(|value| value == "hypothesis_family"));
    assert!(names.iter().any(|value| value == "basket_backtest"));
    assert!(names.iter().any(|value| value == "linear_backtest"));
    assert!(names.iter().any(|value| value == "mixed_backtest"));
    assert!(names.iter().any(|value| value == "retention"));
    assert!(
        names
            .iter()
            .any(|value| value == "portfolio_anchor_transfer")
    );
    assert!(names.iter().any(|value| value == "economics"));
    for action in [
        "graph_grid_proof",
        "graph_grid_cost_stress",
        "graph_grid_oos_cost_stress",
        "graph_grid_oos_temporal_attribution",
        "graph_grid_oos_multi_period_robustness",
        "graph_grid_anchor_transfer",
    ] {
        assert!(
            names.iter().any(|value| value == action),
            "missing {action}"
        );
    }

    let legacy = research_capabilities();
    for name in names {
        let section: Section = serde_json::from_value(name.clone()).unwrap();
        let response = research_capabilities_section(Some(section));
        assert_eq!(response["schema"], "okx.research.capability-section/v1");
        assert_eq!(response["section"], *name);
        assert_eq!(response["trading_authority"], false);
        assert!(!response["descriptor"].is_null(), "missing section: {name}");
        crate::edge_runtime::assert_catalog_fits_transport(&response);
        if section == Section::NamedHistorical {
            assert!(legacy.get("named_historical").is_none());
            assert_eq!(
                response["descriptor"]["actions"].as_array().unwrap().len(),
                3
            );
            assert_eq!(response["descriptor"]["data_mode"], "counterfactual");
            let reference = &response["descriptor"]["dataset_reference"];
            assert_eq!(
                reference["dataset_manifest_from"],
                "result.data.dataset_artifact"
            );
            assert_eq!(reference["job_result_wrapper_from"], "status.data.artifact");
            assert_eq!(reference["wrapper_is_dataset_manifest"], false);
            assert_eq!(
                reference["read_request"],
                json!({"action":"result","view":"summary","limit":1})
            );
            assert_eq!(
                reference["recipe_fields"]["named_graph_backtest"],
                "recipe.dataset_artifact_id"
            );
            assert_eq!(
                reference["recipe_fields"]["named_graph_grid"],
                "recipe.template.dataset_artifact_id"
            );
            assert_eq!(
                reference["recipe_fields"]["named_portfolio_backtest"],
                json!(["recipe.primary.artifact_id", "recipe.secondary.artifact_id"])
            );
        } else if section == Section::DatedSource {
            assert_eq!(response["descriptor"]["action"], "dated_source");
            assert_eq!(
                response["descriptor"]["historical_publication_verified"],
                false
            );
        } else if section == Section::PinDataset {
            assert_eq!(
                response["descriptor"]["artifact_schema"],
                pinned_dataset::DATASET_SCHEMA
            );
            assert_eq!(
                response["descriptor"]["result_identity"]["dataset_manifest"],
                "result.data.dataset_artifact"
            );
            assert_eq!(
                response["descriptor"]["result_identity"]["wrapper_is_dataset_manifest"],
                false
            );
        } else if section == Section::Retention {
            assert!(legacy.get("retention").is_none());
            assert_eq!(response["descriptor"]["pin_quota"], 1024);
            assert_eq!(
                response["descriptor"]["sha_payload_storage"]["max_bytes"],
                okx_research::DEFAULT_RESEARCH_STORAGE_BYTE_LIMIT
            );
            assert_eq!(
                response["descriptor"]["orphan_reclamation"],
                "startup_only_bounded_evidence_sha"
            );
            assert_eq!(response["descriptor"]["trading_authority"], false);
        } else if section == Section::MultivariateStudy {
            assert!(legacy.get("multivariate_study").is_none());
            assert_eq!(response["descriptor"]["action"], "multivariate_study");
            assert_eq!(response["descriptor"]["max_ports"], MAX_MULTIVARIATE_PORTS);
            assert_eq!(
                response["descriptor"]["historical_publication_verified"],
                false
            );
            assert_eq!(response["descriptor"]["trading_authority"], false);
        } else if section == Section::DatedBacktest {
            assert_eq!(response["descriptor"]["action"], "dated_backtest");
            assert_eq!(
                response["descriptor"]["historical_publication_verified"],
                false
            );
        } else if section == Section::MixedBacktest {
            assert!(legacy.get("mixed_backtest").is_none());
            assert_eq!(response["descriptor"]["action"], "mixed_backtest");
            assert_eq!(response["descriptor"]["spot_collateral"], false);
            assert_eq!(response["descriptor"]["trading_authority"], false);
        } else if section == Section::LinearBacktest {
            assert!(legacy.get("linear_backtest").is_none());
            assert_eq!(response["descriptor"]["action"], "linear_backtest");
            assert_eq!(response["descriptor"]["venue_margin_verified"], false);
            assert_eq!(response["descriptor"]["trading_authority"], false);
        } else if section == Section::BasketBacktest {
            assert!(legacy.get("basket_backtest").is_none());
            assert_eq!(response["descriptor"]["action"], "basket_backtest");
            assert_eq!(response["descriptor"]["trading_authority"], false);
        } else if section == Section::HypothesisFamily {
            assert!(legacy.get("hypothesis_family").is_none());
            assert_eq!(response["descriptor"]["action"], "hypothesis_family");
            assert_eq!(
                response["descriptor"]["members"]["max"],
                MAX_HYPOTHESIS_FAMILY_MEMBERS
            );
            assert_eq!(
                response["descriptor"]["multiple_testing_control"],
                "holm_conditional_asymptotic_complete_family"
            );
            assert_eq!(
                response["descriptor"]["statistical_significance_verified"],
                false
            );
        } else if section == Section::HypothesisStudy {
            assert!(legacy.get("hypothesis_study").is_none());
            assert_eq!(response["descriptor"]["action"], "hypothesis_study");
            assert_eq!(response["descriptor"]["holdout_periods"]["max"], 4);
            let numeric = &response["descriptor"]["numeric_predictor"];
            assert_eq!(numeric["version"], NUMERIC_HYPOTHESIS_VERSION);
            assert_eq!(numeric["min_train_pairs"], 30);
            assert_eq!(numeric["family_holm"], "not_applicable");
            assert_eq!(numeric["statistical_significance_verified"], false);
            assert_eq!(
                response["descriptor"]["inference"]["partition"],
                "pooled_holdout"
            );
            assert_eq!(
                response["descriptor"]["statistical_significance_verified"],
                false
            );
            assert_eq!(response["descriptor"]["trading_authority"], false);
        } else if section == Section::JointGatePortfolioBacktest {
            assert!(legacy.get("joint_gate_portfolio_backtest").is_none());
            assert_eq!(
                response["descriptor"]["schema"],
                portfolio_joint_gate::ROOT_SCHEMA
            );
            assert_eq!(response["descriptor"]["gates"], json!(["and", "or"]));
        } else if section == Section::GraphGridProof {
            assert!(legacy.get("graph_grid_proof").is_none());
            assert_eq!(response["descriptor"]["action"], "graph_grid_proof");
            assert_eq!(
                response["descriptor"]["available_result_views"],
                json!(["summary", "export"])
            );
            assert_eq!(response["descriptor"]["trading_authority"], false);
            assert_eq!(
                response["descriptor"]["lifecycle"]["submit"],
                "graph_grid_proof"
            );
        } else if matches!(
            section,
            Section::GraphGridCostStress
                | Section::GraphGridOosCostStress
                | Section::GraphGridOosTemporalAttribution
                | Section::GraphGridOosMultiPeriodRobustness
                | Section::GraphGridAnchorTransfer
        ) {
            assert!(legacy.get(name.as_str().unwrap()).is_none());
            assert_eq!(response["descriptor"]["action"], *name);
            assert_eq!(response["descriptor"]["trading_authority"], false);
            assert_eq!(
                response["descriptor"]["historical_publication_verified"],
                false
            );
            assert_eq!(
                response["descriptor"]["statistical_significance_verified"],
                false
            );
            assert_eq!(
                response["descriptor"]["available_result_views"],
                json!(["summary", "variants", "export"])
            );
            assert_eq!(response["descriptor"]["lifecycle"]["submit"], *name);
            assert_eq!(response["descriptor"]["lifecycle"]["status"], "status");
            assert_eq!(response["descriptor"]["lifecycle"]["result"], "result");
            assert_eq!(
                response["descriptor"]["lifecycle"]["export"],
                json!({"action":"result","view":"export"})
            );
            assert_eq!(
                response["descriptor"]["lifecycle"]["required_fields"],
                json!({"status":["job_id"],"result":["job_id","limit"]})
            );
            assert_eq!(
                response["descriptor"]["lifecycle"]["result_limit"],
                json!({"min":1,"max":50})
            );
            assert_eq!(
                response["descriptor"]["lifecycle"]["source_reference_from_status"],
                json!({"job_id":"id","result_id":"artifact","required_state":"completed"})
            );
        } else {
            assert_eq!(response["descriptor"], legacy[name.as_str().unwrap()]);
        }
    }
    assert_eq!(research_capabilities_section(None), legacy);
}

#[test]
fn graph_grid_derived_capabilities_describe_exact_immutable_source_chains() {
    use ResearchCapabilitySection as Section;
    let cases = [
        (
            Section::GraphGridCostStress,
            "okx.research.graph-grid-cost-stress/v1",
            "graph_grid",
            "okx.research.graph-grid/v2",
        ),
        (
            Section::GraphGridOosCostStress,
            "okx.research.graph-grid-oos-cost-stress/v1",
            "graph_grid_cost_stress",
            "okx.research.graph-grid-cost-stress/v1",
        ),
        (
            Section::GraphGridOosTemporalAttribution,
            "okx.research.graph-grid-oos-temporal/v1",
            "graph_grid_oos_cost_stress",
            "okx.research.graph-grid-oos-cost-stress/v1",
        ),
        (
            Section::GraphGridOosMultiPeriodRobustness,
            "okx.research.graph-grid-oos-multi-period/v1",
            "graph_grid_oos_temporal_attribution",
            "okx.research.graph-grid-oos-temporal/v1",
        ),
        (
            Section::GraphGridAnchorTransfer,
            "okx.research.graph-grid-anchor-transfer/v1",
            "graph_grid",
            "okx.research.graph-grid/v2",
        ),
    ];
    for (section, output_schema, source_kind, source_schema) in cases {
        let descriptor = research_capabilities_section(Some(section))["descriptor"].clone();
        assert_eq!(descriptor["version"], output_schema);
        let source = if section == Section::GraphGridOosMultiPeriodRobustness {
            &descriptor["sources"]
        } else if section == Section::GraphGridAnchorTransfer {
            &descriptor["anchor"]
        } else {
            &descriptor["source"]
        };
        assert_eq!(source["kind"], source_kind);
        assert_eq!(source["schema"], source_schema);
        assert_eq!(
            descriptor["reference_fields"],
            json!(["job_id", "result_id"])
        );
        assert_eq!(descriptor["trading_authority"], false);
    }
    let stress = research_capabilities_section(Some(Section::GraphGridCostStress));
    assert_eq!(stress["descriptor"]["scenarios"]["max"], 4);
    assert_eq!(
        stress["descriptor"]["scenarios"]["adverse_delta_bps"]["max"],
        1000
    );
    let multi = research_capabilities_section(Some(Section::GraphGridOosMultiPeriodRobustness));
    assert_eq!(multi["descriptor"]["sources"]["min"], 2);
    assert_eq!(multi["descriptor"]["sources"]["max"], 8);
    assert_eq!(
        multi["descriptor"]["sources"]["nonoverlapping_periods"],
        true
    );
    assert_eq!(multi["descriptor"]["minimum_holdout_bars"], 24);
    assert_eq!(
        multi["descriptor"]["equal_holdout_bar_count_required"],
        true
    );
    assert_eq!(
        multi["descriptor"]["same_selected_graph_and_variant_required"],
        true
    );
    let transfer = research_capabilities_section(Some(Section::GraphGridAnchorTransfer));
    assert_eq!(transfer["descriptor"]["targets"]["kind"], "graph_grid");
    assert_eq!(
        transfer["descriptor"]["targets"]["schema"],
        "okx.research.graph-grid/v2"
    );
    assert_eq!(transfer["descriptor"]["targets"]["min"], 1);
    assert_eq!(transfer["descriptor"]["targets"]["max"], 8);
    assert_eq!(transfer["descriptor"]["minimum_holdout_bars"], 24);
    assert_eq!(
        transfer["descriptor"]["equal_holdout_bar_count_required"],
        true
    );
    assert_eq!(
        transfer["descriptor"]["target_dataset_must_follow_anchor"],
        true
    );
}

#[test]
fn research_capabilities_fit_the_public_edge_response_budget() {
    let capabilities = research_capabilities();
    crate::edge_runtime::assert_catalog_fits_transport(&capabilities);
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
    assert_eq!(caps["trading_authority"], false);
    let validation = &caps["validation"];
    assert_eq!(validation["kind"], "expanding_walk_forward");
    assert_eq!(validation["train_fraction_bps"], json!([5000, 9000]));
    assert_eq!(validation["folds"], json!([2, 4]));
    assert_eq!(validation["candidates"], json!([2, 8]));
    assert_eq!(validation["train_min_bars"], 60);
    assert_eq!(validation["train_only"], true);
    assert_eq!(validation["full_semantic_export"], true);
}

#[test]
fn portfolio_anchor_transfer_advertises_only_frozen_research_and_fits_mcp_budget() {
    let capabilities = research_capabilities();
    let transfer = &capabilities["portfolio_anchor_transfer"];
    assert_eq!(
        transfer["version"],
        super::portfolio_anchor_transfer::ROOT_SCHEMA
    );
    assert_eq!(transfer["targets"], json!([2, 4]));
    assert_eq!(transfer["frozen"], true);
    assert_eq!(transfer["trading_authority"], false);
    crate::edge_runtime::assert_catalog_fits_transport(&capabilities);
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
    assert_eq!(supported.len(), 37);
    assert!(
        supported.contains(&okx_research_protocol::strategy_contract::SeriesOp::RollingFrequency)
    );
    assert!(
        supported.contains(&okx_research_protocol::strategy_contract::SeriesOp::LogReturnsSeries)
    );
    assert!(supported.contains(&okx_research_protocol::strategy_contract::SeriesOp::RollingBeta));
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
        caps["resource_proof"]["benchmark_result_views"],
        json!(["summary", "export"])
    );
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
