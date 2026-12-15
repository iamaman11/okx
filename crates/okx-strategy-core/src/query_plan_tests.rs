use super::*;

#[test]
fn t02_t03_t13_serialized_checked_plan_roundtrips_only_after_recompilation() {
    let original = CheckedComposition::compile(two_step_composition(), 7).unwrap();
    let snapshot = serde_json::to_value(&original).unwrap();
    let restored: CheckedComposition = serde_json::from_value(snapshot.clone()).unwrap();
    assert_eq!(restored, original);
    assert_eq!(restored.version(), COMPOSITION_VERSION);
    assert_eq!(restored.steps().len(), 2);
    assert_eq!(restored.result_steps(), &["w1".to_owned()]);
    assert_eq!(restored.estimated_cells(), 14);
    assert_eq!(
        restored.evaluate(&[100.0, 110.0, 99.0]),
        original.evaluate(&[100.0, 110.0, 99.0])
    );
    // A durable QueryPlan with the same checked graph remains readable.
    let range = ClosedRange::strict(0, 420_000, 60_000).unwrap();
    let query = QueryPlan::compile(
        vec!["BTC-USDT".into()],
        range,
        vec![Operator::Returns],
        BTreeMap::new(),
        vec![],
        None,
    )
    .unwrap()
    .with_composition(Some(two_step_composition()))
    .unwrap();
    let wire = serde_json::to_value(&query).unwrap();
    let decoded: QueryPlan = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded, query);
}

#[test]
fn t02_t03_checked_graph_restore_rejects_forged_units_edges_depth_and_limits() {
    let baseline =
        serde_json::to_value(CheckedComposition::compile(two_step_composition(), 7).unwrap())
            .unwrap();
    let mutations: Vec<(&str, serde_json::Value)> = vec![
        ("unit", {
            let mut v = baseline.clone();
            v["steps"][1]["unit"] = serde_json::json!("price");
            v
        }),
        ("depth", {
            let mut v = baseline.clone();
            v["steps"][1]["depth"] = serde_json::json!(1);
            v
        }),
        ("output", {
            let mut v = baseline.clone();
            v["result_steps"] = serde_json::json!(["not_a_step"]);
            v
        }),
        ("forward", {
            let mut v = baseline.clone();
            v["steps"][0]["step"]["input"] = serde_json::json!("w1");
            v
        }),
        ("unit_from_op", {
            let mut v = baseline.clone();
            v["steps"][1]["step"]["op"] = serde_json::json!("returns_series");
            v
        }),
        ("version", {
            let mut v = baseline.clone();
            v["version"] = serde_json::json!("future-version");
            v
        }),
        ("non_integral_cells", {
            let mut v = baseline.clone();
            v["estimated_cells"] = serde_json::json!(13);
            v
        }),
        ("over_budget", {
            let mut v = baseline.clone();
            v["estimated_cells"] = serde_json::json!(8_000_002);
            v
        }),
        ("undeclared", {
            let mut v = baseline.clone();
            v["authority"] = serde_json::json!("trade");
            v
        }),
    ];
    for (name, forged) in mutations {
        assert!(
            serde_json::from_value::<CheckedComposition>(forged).is_err(),
            "forged {name} cannot construct a checked plan"
        );
    }
    // This is the same decoding route as a persisted QueryPlan snapshot.
    let range = ClosedRange::strict(0, 420_000, 60_000).unwrap();
    let query = QueryPlan::compile(
        vec!["BTC-USDT".into()],
        range,
        vec![Operator::Returns],
        BTreeMap::new(),
        vec![],
        None,
    )
    .unwrap()
    .with_composition(Some(two_step_composition()))
    .unwrap();
    let mut wire = serde_json::to_value(query).unwrap();
    for (name, path, value) in [
        (
            "binding",
            vec!["composition", "steps", "0", "unit"],
            serde_json::json!("boolean"),
        ),
        (
            "timeframe",
            vec!["timeframe_ms"],
            serde_json::json!(120_000),
        ),
        (
            "range_budget",
            vec!["range", "expected_bars"],
            serde_json::json!(1),
        ),
        ("required_source", vec!["sources"], serde_json::json!([])),
        (
            "composition_cells",
            vec!["composition", "estimated_cells"],
            serde_json::json!(12),
        ),
    ] {
        let mut invalid = wire.clone();
        let mut target = &mut invalid;
        for segment in &path {
            target = if let Ok(index) = segment.parse::<usize>() {
                &mut target[index]
            } else {
                &mut target[*segment]
            };
        }
        *target = value;
        assert!(
            serde_json::from_value::<QueryPlan>(invalid).is_err(),
            "forged {name} must not restore a checked query plan"
        );
    }
    // Keep the original intact for legacy immutable artifact replay.
    let valid: QueryPlan = serde_json::from_value(wire.take()).unwrap();
    assert_eq!(valid.composition.unwrap().estimated_cells(), 14);
}

#[test]
fn t02_t04_t07_native_volume_is_composable_but_never_an_implicit_price_or_contract() {
    let request: CompositionRequest = serde_json::from_value(serde_json::json!({
        "version":COMPOSITION_VERSION,
        "steps":[
            {"id":"short","op":"rolling_mean","input":"volume","period":2},
            {"id":"long","op":"rolling_mean","input":"volume","period":3},
            {"id":"lift","op":"greater_than_series","input":"short","other":"long"},
            {"id":"entry","op":"rising_edge","input":"lift"},
            {"id":"change","op":"returns_series","input":"volume"}
        ],
        "result_steps":["short","lift","entry","change"]
    }))
    .unwrap();
    let checked = CheckedComposition::compile(request, 5).unwrap();
    assert_eq!(input("volume").unwrap().unit, Unit::NativeVolume);
    assert_eq!(checked.steps[0].unit, Unit::NativeVolume);
    assert_eq!(checked.steps[1].unit, Unit::NativeVolume);
    assert_eq!(checked.steps[2].unit, Unit::Boolean);
    assert_eq!(checked.steps[3].unit, Unit::Event);
    assert_eq!(checked.steps[4].unit, Unit::Ratio);
    assert_eq!(checked.sources(), BTreeSet::from([Source::Candles]));
    assert!(checked.uses_source("volume"));
    assert!(!checked.uses_source("open"));
    let close = [100.0; 5];
    let volume = [10.0, 10.0, 10.0, 10.0, 30.0];
    let candles = CandlePriceInputs {
        volume: Some(&volume),
        ..Default::default()
    };
    let (result, causes) = checked
        .evaluate_with_candle_sources_diagnostics(&close, candles, None, None)
        .unwrap();
    assert!(causes.is_empty());
    assert_eq!(result["short"], (Some(20.0), Unit::NativeVolume));
    assert_eq!(result["lift"], (Some(1.0), Unit::Boolean));
    assert_eq!(result["entry"], (Some(1.0), Unit::Event));
    assert_eq!(result["change"], (Some(2.0), Unit::Ratio));
    let mut missing = volume;
    missing[4] = f64::NAN;
    let (partial, causes) = checked
        .evaluate_with_candle_sources_diagnostics(
            &close,
            CandlePriceInputs {
                volume: Some(&missing),
                ..Default::default()
            },
            None,
            None,
        )
        .unwrap();
    assert_eq!(partial["lift"].0, None);
    assert_eq!(causes["lift"].reason, "SOURCE_OBSERVATION_MISSING");
    assert_eq!(causes["lift"].origin_step, "volume");
    let mut negative = volume;
    negative[4] = -1.0;
    assert_eq!(
        checked
            .evaluate_with_candle_sources_diagnostics(
                &close,
                CandlePriceInputs {
                    volume: Some(&negative),
                    ..Default::default()
                },
                None,
                None,
            )
            .unwrap_err(),
        "composition.sources.volume:INVALID_NON_NEGATIVE_VOLUME"
    );
    let mut zero = volume;
    zero[4] = 0.0;
    let (values, causes) = checked
        .evaluate_with_candle_sources_diagnostics(
            &close,
            CandlePriceInputs {
                volume: Some(&zero),
                ..Default::default()
            },
            None,
            None,
        )
        .unwrap();
    assert_eq!(values["short"].0, Some(5.0));
    assert_eq!(values["change"].0, None);
    assert_eq!(causes["change"].reason, "NON_POSITIVE_RETURN_INPUT");
}

#[test]
fn t02_native_volume_static_mismatch_and_source_shadowing_fail_before_io() {
    let build = |input: &str, other: &str| {
        serde_json::from_value::<CompositionRequest>(serde_json::json!({
            "version":COMPOSITION_VERSION,
            "steps":[{"id":"comparison","op":"greater_than_series","input":input,"other":other}],
            "result_steps":["comparison"]
        }))
        .unwrap()
    };
    assert_eq!(
        CheckedComposition::compile(build("volume", "close"), 5).unwrap_err(),
        "composition.steps[0].other:UNIT_MISMATCH:expected=native_volume:actual=price"
    );
    assert_eq!(
        CheckedComposition::compile(build("volume", "open_interest"), 5).unwrap_err(),
        "composition.steps[0].other:UNIT_MISMATCH:expected=native_volume:actual=contracts"
    );
    let shadow: CompositionRequest = serde_json::from_value(serde_json::json!({
        "version":COMPOSITION_VERSION,
        "steps":[{"id":"volume","op":"rolling_mean","input":"close","period":2}],
        "result_steps":["volume"]
    }))
    .unwrap();
    assert_eq!(
        CheckedComposition::compile(shadow, 5).unwrap_err(),
        "composition.steps[0].id:DUPLICATE"
    );
}

#[test]
fn t03_t07_t15_two_price_windows_compose_into_a_causal_crossing_event() {
    let request: CompositionRequest = serde_json::from_value(serde_json::json!({
        "version":COMPOSITION_VERSION,
        "steps":[
            {"id":"fast","op":"rolling_mean","input":"close","period":1},
            {"id":"slow","op":"rolling_mean","input":"close","period":3},
            {"id":"above","op":"greater_than_series","input":"fast","other":"slow"},
            {"id":"cross","op":"rising_edge","input":"above"}
        ],
        "result_steps":["above","cross"]
    }))
    .unwrap();
    let checked = CheckedComposition::compile(request, 5).unwrap();
    assert_eq!(checked.sources(), BTreeSet::from([Source::Candles]));
    assert_eq!(checked.steps[2].unit, Unit::Boolean);
    assert_eq!(checked.steps[3].unit, Unit::Event);
    let close = [3.0, 2.0, 1.0, 2.0, 4.0];
    assert_eq!(checked.evaluate_at(&close, 2)["above"].0, Some(0.0));
    assert_eq!(checked.evaluate_at(&close, 3)["cross"].0, Some(1.0));
    assert_eq!(checked.evaluate(&close)["cross"].0, Some(0.0));
    let mut future_changed = close;
    future_changed[4] = 1000.0;
    assert_eq!(
        checked.evaluate_at(&future_changed, 3),
        checked.evaluate_at(&close, 3)
    );
}

#[test]
fn t02_t03_t04_ohlc_composition_has_strict_units_and_missing_source_diagnostics() {
    let request: CompositionRequest = serde_json::from_value(serde_json::json!({
        "version":COMPOSITION_VERSION,
        "steps":[
            {"id":"body","op":"greater_than_series","input":"close","other":"open"},
            {"id":"spread","op":"greater_than_series","input":"high","other":"low"},
            {"id":"signal","op":"and","input":"body","other":"spread"}
        ],
        "result_steps":["signal"]
    }))
    .unwrap();
    let checked = CheckedComposition::compile(request.clone(), 3).unwrap();
    assert_eq!(checked.sources(), BTreeSet::from([Source::Candles]));
    assert!(checked.uses_source("open"));
    assert!(checked.uses_source("high"));
    assert!(checked.uses_source("low"));
    let close = [100.0, 103.0, 110.0];
    let open = [99.0, 102.0, 105.0];
    let high = [102.0, 105.0, f64::NAN];
    let low = [98.0, 101.0, 104.0];
    let candles = CandlePriceInputs {
        open: Some(&open),
        high: Some(&high),
        low: Some(&low),
        volume: None,
    };
    let (values, causes) = checked
        .evaluate_with_candle_sources_diagnostics(&close, candles, None, None)
        .unwrap();
    assert_eq!(values["signal"].0, None);
    assert_eq!(causes["signal"].reason, "SOURCE_OBSERVATION_MISSING");
    assert_eq!(causes["signal"].origin_step, "high");
    let mut valid_high = [102.0, 105.0, 111.0];
    let valid = checked
        .evaluate_with_candle_sources_diagnostics(
            &close,
            CandlePriceInputs {
                high: Some(&valid_high),
                ..candles
            },
            None,
            None,
        )
        .unwrap();
    assert_eq!(valid.0["signal"], (Some(1.0), Unit::Boolean));
    valid_high[2] = 104.0;
    let invalid = checked
        .evaluate_with_candle_sources_diagnostics(
            &close,
            CandlePriceInputs {
                high: Some(&valid_high),
                ..candles
            },
            None,
            None,
        )
        .unwrap();
    assert_eq!(invalid.0["signal"].0, Some(0.0));
    assert_eq!(
        checked
            .evaluate_with_candle_sources_diagnostics(
                &close,
                CandlePriceInputs {
                    high: None,
                    ..candles
                },
                None,
                None,
            )
            .unwrap_err(),
        "composition.sources.high:REQUIRED"
    );
    assert_eq!(
        checked
            .evaluate_with_candle_sources_diagnostics(
                &close,
                CandlePriceInputs {
                    low: Some(&[1.0]),
                    ..candles
                },
                None,
                None,
            )
            .unwrap_err(),
        "composition.sources.low:ALIGNMENT_LENGTH_MISMATCH"
    );

    let mut wrong_units = request.clone();
    wrong_units.steps.insert(
        0,
        SeriesStep {
            factor: None,
            id: "r".into(),
            op: SeriesOp::ReturnsSeries,
            input: "close".into(),
            other: None,
            period: None,
            quantile_bps: None,
            threshold: None,
            when: None,
        },
    );
    wrong_units.steps[1].other = Some("r".into());
    assert_eq!(
        CheckedComposition::compile(wrong_units, 3).unwrap_err(),
        "composition.steps[1].other:UNIT_MISMATCH:expected=price:actual=ratio"
    );
    let mut no_second = request.clone();
    no_second.steps[0].other = None;
    assert_eq!(
        CheckedComposition::compile(no_second, 3).unwrap_err(),
        "composition.steps[0].other:REQUIRED"
    );
    let mut bad_threshold = request.clone();
    bad_threshold.steps[0].threshold = Some(0.0);
    assert_eq!(
        CheckedComposition::compile(bad_threshold, 3).unwrap_err(),
        "composition.steps[0].threshold:UNEXPECTED"
    );
    let mut unprojected = request;
    unprojected.result_steps = vec!["body".into()];
    let checked = CheckedComposition::compile(unprojected, 3).unwrap();
    assert!(checked.uses_source("open"));
    assert!(!checked.uses_source("high"));
    assert!(!checked.uses_source("low"));
}
fn two_step_composition() -> CompositionRequest {
    CompositionRequest {
        version: COMPOSITION_VERSION.into(),
        steps: vec![
            SeriesStep {
                factor: None,
                id: "r1".into(),
                op: SeriesOp::ReturnsSeries,
                input: "close".into(),
                period: None,
                quantile_bps: None,
                threshold: None,
                when: None,
                other: None,
            },
            SeriesStep {
                factor: None,
                id: "w1".into(),
                op: SeriesOp::RollingMean,
                input: "r1".into(),
                period: Some(2),
                quantile_bps: None,
                threshold: None,
                when: None,
                other: None,
            },
        ],
        result_steps: vec!["w1".into()],
    }
}
#[test]
fn t05_returns_series_can_feed_a_ratio_window_without_changing_scalar_returns() {
    let checked = CheckedComposition::compile(two_step_composition(), 3).unwrap();
    assert_eq!(checked.steps[0].unit, Unit::Ratio);
    assert_eq!(checked.steps[1].unit, Unit::Ratio);
    assert_eq!(checked.estimated_cells, 6);
    let result = checked.evaluate(&[100.0, 110.0, 99.0]);
    assert!(result["w1"].0.unwrap().abs() < 1e-12);
    assert_eq!(result["w1"].1, Unit::Ratio);
    assert!(
        (crate::operators::scalar(
            Operator::Returns,
            &[100.0, 110.0, 99.0],
            &[],
            &[],
            &[],
            14,
            60_000
        )
        .unwrap()
        .unwrap()
            + 0.01)
            .abs()
            < 1e-12
    );
}

#[test]
fn t10_only_projected_dependency_closure_executes_while_all_declarations_validate() {
    let baseline = two_step_composition();
    let mut request = baseline.clone();
    // These valid but unprojected branches must neither become extra
    // public data reads nor change the scalar value or its diagnostics.
    request.steps.extend([
        SeriesStep {
            factor: None,
            id: "dead_oi".into(),
            op: SeriesOp::ReturnsSeries,
            input: "open_interest".into(),
            period: None,
            quantile_bps: None,
            threshold: None,
            when: None,
            other: None,
        },
        SeriesStep {
            factor: None,
            id: "dead_funding".into(),
            op: SeriesOp::RollingMean,
            input: "funding_rate".into(),
            period: Some(2),
            quantile_bps: None,
            threshold: None,
            when: None,
            other: None,
        },
        SeriesStep {
            factor: None,
            id: "dead_joint".into(),
            op: SeriesOp::And,
            input: "dead_oi".into(),
            period: None,
            quantile_bps: None,
            threshold: None,
            when: None,
            other: Some("dead_funding".into()),
        },
    ]);
    // An unused invalid step remains a pre-I/O error. The graph cannot
    // hide a future-reference or an incompatible unit in a dead branch.
    assert!(
        CheckedComposition::compile(request.clone(), 3)
            .unwrap_err()
            .contains("UNIT_MISMATCH")
    );
    request.steps[4].op = SeriesOp::SubtractSeries;
    request.steps[4].input = "dead_funding".into();
    request.steps[4].other = Some("dead_funding".into());
    let checked = CheckedComposition::compile(request, 3).unwrap();
    let plain = CheckedComposition::compile(baseline, 3).unwrap();
    assert_eq!(checked.steps.len(), 5);
    assert_eq!(
        checked.reachable_steps(),
        BTreeSet::from(["close", "r1", "w1"])
    );
    assert_eq!(checked.sources(), BTreeSet::from([Source::Candles]));
    assert_eq!(checked.estimated_cells, 15); // conservative declared budget
    let prices = [100.0, 110.0, 99.0];
    assert_eq!(
        checked.evaluate_with_diagnostics(&prices),
        plain.evaluate_with_diagnostics(&prices)
    );
    let oi = [None; 3];
    let funding = [None; 3];
    assert_eq!(
        checked
            .evaluate_with_sources_diagnostics(&prices, Some(&oi), Some(&funding))
            .unwrap(),
        plain.evaluate_with_diagnostics(&prices)
    );
}
#[test]
fn t02_scalar_window_and_contract_currency_mix_fail_before_sources() {
    let scalar: CompositionRequest = serde_json::from_value(serde_json::json!({
        "version":COMPOSITION_VERSION,
        "steps":[{"id":"wrong","op":"rolling_mean","input":"returns","period":2}],
        "result_steps":["wrong"]
    }))
    .unwrap();
    assert_eq!(
        CheckedComposition::compile(scalar, 100).unwrap_err(),
        "composition.steps[0].input:UNKNOWN_OR_FORWARD_STEP:returns"
    );
    let contracts: CompositionRequest = serde_json::from_value(serde_json::json!({
        "version":COMPOSITION_VERSION,
        "steps":[{"id":"wrong","op":"add_series","input":"open_interest","other":"close"}],
        "result_steps":["wrong"]
    }))
    .unwrap();
    assert_eq!(
        CheckedComposition::compile(contracts, 100).unwrap_err(),
        "composition.steps[0].other:UNIT_MISMATCH:expected=contracts:actual=price"
    );
    let zero: CompositionRequest = serde_json::from_value(serde_json::json!({
        "version":COMPOSITION_VERSION,
        "steps":[
            {"id":"return","op":"returns_series","input":"close"},
            {"id":"window","op":"rolling_mean","input":"return","period":1}
        ],"result_steps":["window"]
    }))
    .unwrap();
    let checked = CheckedComposition::compile(zero, 2).unwrap();
    assert_eq!(checked.evaluate_at(&[100.0, 100.0], 0)["window"].0, None);
    assert_eq!(
        checked.evaluate_at(&[100.0, 100.0], 1)["window"].0,
        Some(0.0)
    );
    let loss = checked.evaluate_at(&[100.0, 90.0], 1)["window"].0.unwrap();
    assert!((loss + 0.1).abs() < 1e-12);
}
#[test]
fn t03_checked_composition_allows_branching_and_repeated_ops_but_rejects_bad_refs() {
    let mut spec = two_step_composition();
    spec.steps.push(SeriesStep {
        factor: None,
        id: "w2".into(),
        op: SeriesOp::RollingMean,
        input: "r1".into(),
        period: Some(3),
        quantile_bps: None,
        threshold: None,
        when: None,
        other: None,
    });
    spec.result_steps.push("w2".into());
    let checked = CheckedComposition::compile(spec.clone(), 20).unwrap();
    assert_eq!(checked.steps.len(), 3);
    let mut duplicate = spec.clone();
    duplicate.steps[2].id = "w1".into();
    assert!(
        CheckedComposition::compile(duplicate, 20)
            .unwrap_err()
            .contains("DUPLICATE")
    );
    let mut forward = spec.clone();
    forward.steps[0].input = "w2".into();
    assert!(
        CheckedComposition::compile(forward, 20)
            .unwrap_err()
            .contains("UNKNOWN_OR_FORWARD_STEP")
    );
    let mut wrong_type = spec.clone();
    wrong_type.steps[2].op = SeriesOp::ReturnsSeries;
    wrong_type.steps[2].period = None;
    assert_eq!(
        CheckedComposition::compile(wrong_type, 20).unwrap_err(),
        "composition.steps[2].input:UNIT_MISMATCH:expected=price:actual=ratio"
    );
    let mut unexpected_period = spec.clone();
    unexpected_period.steps[0].period = Some(2);
    assert_eq!(
        CheckedComposition::compile(unexpected_period, 20).unwrap_err(),
        "composition.steps[0].period:UNEXPECTED"
    );
    let mut invalid_window = spec.clone();
    invalid_window.steps[1].period = Some(0);
    assert_eq!(
        CheckedComposition::compile(invalid_window, 20).unwrap_err(),
        "composition.steps[1].period:INVALID"
    );
    let mut wrong_version = spec.clone();
    wrong_version.version = "v2".into();
    assert_eq!(
        CheckedComposition::compile(wrong_version, 20).unwrap_err(),
        "composition.version:UNSUPPORTED"
    );
    assert!(
        CheckedComposition::compile(spec, 3_000_000)
            .unwrap_err()
            .contains("CELLS_LIMIT")
    );
}
#[test]
fn t03_t07_boolean_branches_are_typed_causal_and_unknown_is_not_false() {
    let graph: CompositionRequest = serde_json::from_value(serde_json::json!({
        "version":COMPOSITION_VERSION,
        "steps":[
            {"id":"returns","op":"returns_series","input":"close"},
            {"id":"positive","op":"greater_than","input":"returns","threshold":0},
            {"id":"previous","op":"lag","input":"positive","period":1},
            {"id":"both","op":"and","input":"positive","other":"previous"},
            {"id":"either","op":"or","input":"positive","other":"previous"},
            {"id":"event","op":"rising_edge","input":"both"}
        ],
        "result_steps":["both","either","event"]
    }))
    .unwrap();
    let compiled = CheckedComposition::compile(graph.clone(), 6).unwrap();
    assert_eq!(compiled.steps[3].unit, Unit::Boolean);
    assert_eq!(compiled.steps[4].unit, Unit::Boolean);
    let series = [100.0, 110.0, 121.0, 108.9, 119.79, 131.769];
    assert_eq!(compiled.evaluate_at(&series, 0)["both"].0, None);
    assert_eq!(compiled.evaluate_at(&series, 1)["either"].0, None);
    assert_eq!(compiled.evaluate_at(&series, 3)["both"].0, Some(0.0));
    assert_eq!(compiled.evaluate_at(&series, 3)["either"].0, Some(1.0));
    assert_eq!(compiled.evaluate_at(&series, 5)["both"].0, Some(1.0));
    assert_eq!(compiled.evaluate_at(&series, 5)["event"].0, Some(1.0));
    let mut broken = series;
    broken[2] = f64::NAN;
    assert_eq!(compiled.evaluate_at(&broken, 2)["both"].0, None);
    assert_eq!(compiled.evaluate_at(&broken, 2)["either"].0, None);
    let mut future_changed = series;
    future_changed[4] = 1.0;
    future_changed[5] = 2.0;
    assert_eq!(
        compiled.evaluate_at(&series, 3),
        compiled.evaluate_at(&future_changed, 3)
    );
    let mut bad_input = graph.clone();
    bad_input.steps[3].input = "close".into();
    assert_eq!(
        CheckedComposition::compile(bad_input, 6).unwrap_err(),
        "composition.steps[3].input:UNIT_MISMATCH:expected=boolean:actual=price"
    );
    let mut bad_other = graph.clone();
    bad_other.steps[4].other = Some("returns".into());
    assert_eq!(
        CheckedComposition::compile(bad_other, 6).unwrap_err(),
        "composition.steps[4].other:UNIT_MISMATCH:expected=boolean:actual=ratio"
    );
    let mut absent_other = graph.clone();
    absent_other.steps[3].other = None;
    assert_eq!(
        CheckedComposition::compile(absent_other, 6).unwrap_err(),
        "composition.steps[3].other:REQUIRED"
    );
    let mut bad_extra = graph.clone();
    bad_extra.steps[4].period = Some(1);
    assert_eq!(
        CheckedComposition::compile(bad_extra, 6).unwrap_err(),
        "composition.steps[4].period:UNEXPECTED"
    );
    let mut future = graph;
    future.steps.push(SeriesStep {
        factor: None,
        id: "outcome".into(),
        op: SeriesOp::ForwardReturnLabel,
        input: "close".into(),
        period: Some(2),
        quantile_bps: None,
        threshold: None,
        when: Some("event".into()),
        other: None,
    });
    future.steps.push(SeriesStep {
        factor: None,
        id: "leak".into(),
        op: SeriesOp::Or,
        input: "positive".into(),
        period: None,
        quantile_bps: None,
        threshold: None,
        when: None,
        other: Some("outcome".into()),
    });
    assert_eq!(
        CheckedComposition::compile(future, 6).unwrap_err(),
        "composition.steps[7].other:UNIT_MISMATCH:expected=boolean:actual=outcome_ratio"
    );
}
#[test]
fn t10_composition_checks_cells_steps_and_depth_at_the_boundary() {
    let parallel_steps = |count: usize| CompositionRequest {
        version: COMPOSITION_VERSION.into(),
        steps: (0..count)
            .map(|i| SeriesStep {
                factor: None,
                id: format!("w{i}"),
                op: SeriesOp::RollingMean,
                input: "close".into(),
                period: Some(1),
                quantile_bps: None,
                threshold: None,
                when: None,
                other: None,
            })
            .collect(),
        result_steps: vec!["w0".into()],
    };
    let eight = parallel_steps(8);
    assert_eq!(
        CheckedComposition::compile(eight.clone(), 1_000_000)
            .unwrap()
            .estimated_cells,
        8_000_000
    );
    assert_eq!(
        CheckedComposition::compile(eight, 1_000_001).unwrap_err(),
        "composition:CELLS_LIMIT"
    );
    assert_eq!(
        CheckedComposition::compile(parallel_steps(33), 1).unwrap_err(),
        "composition.steps:COUNT_LIMIT"
    );
    assert_eq!(
        CheckedComposition::compile(parallel_steps(8), u64::MAX).unwrap_err(),
        "composition:CELLS_OVERFLOW"
    );

    let mut chained = parallel_steps(9);
    for (i, step) in chained.steps.iter_mut().enumerate().take(9).skip(1) {
        step.input = format!("w{}", i - 1);
    }
    assert_eq!(
        CheckedComposition::compile(chained.clone(), 1).unwrap_err(),
        "composition.steps[8]:DEPTH_LIMIT"
    );
    chained.steps.pop();
    assert!(CheckedComposition::compile(chained, 1).is_ok());
}
#[test]
fn t04_missing_observations_and_warmup_are_not_converted_to_zero() {
    let checked = CheckedComposition::compile(two_step_composition(), 3).unwrap();
    assert_eq!(checked.evaluate(&[100.0, f64::NAN, 99.0])["w1"].0, None);
    assert_eq!(checked.evaluate(&[100.0, 110.0])["w1"].0, None);
    assert!(
        checked.evaluate(&[100.0, 110.0, 99.0])["w1"]
            .0
            .unwrap()
            .abs()
            < 1e-12
    );
}

fn causal_event_graph() -> CompositionRequest {
    let step = |id: &str, op, input: &str, period, threshold, when: Option<&str>| SeriesStep {
        factor: None,
        id: id.into(),
        op,
        input: input.into(),
        period,
        quantile_bps: None,
        threshold,
        when: when.map(str::to_owned),
        other: None,
    };
    CompositionRequest {
        version: COMPOSITION_VERSION.into(),
        steps: vec![
            step("return", SeriesOp::ReturnsSeries, "close", None, None, None),
            step(
                "positive",
                SeriesOp::GreaterThan,
                "return",
                None,
                Some(0.0),
                None,
            ),
            step("entry", SeriesOp::RisingEdge, "positive", None, None, None),
            step("previous", SeriesOp::Lag, "close", Some(1), None, None),
            step(
                "outcome",
                SeriesOp::ForwardReturnLabel,
                "close",
                Some(2),
                None,
                Some("entry"),
            ),
        ],
        result_steps: vec![
            "return".into(),
            "positive".into(),
            "entry".into(),
            "previous".into(),
            "outcome".into(),
        ],
    }
}

#[test]
fn t06_causal_graph_lag_boolean_edge_and_outcomes_have_separate_time_directions() {
    let graph = CheckedComposition::compile(causal_event_graph(), 7).unwrap();
    let prices = [100.0, 90.0, 95.0, 99.0, 120.0, 110.0, 108.0];
    let at_event = graph.evaluate_at(&prices, 2);
    assert_eq!(at_event["positive"], (Some(1.0), Unit::Boolean));
    assert_eq!(at_event["entry"], (Some(1.0), Unit::Event));
    assert_eq!(at_event["previous"], (Some(90.0), Unit::Price));
    assert!((at_event["outcome"].0.unwrap() - (120.0 / 95.0 - 1.0)).abs() < 1e-12);
    assert_eq!(at_event["outcome"].1, Unit::OutcomeRatio);
    assert_eq!(graph.evaluate_at(&prices, 3)["entry"].0, Some(0.0));
    assert_eq!(graph.evaluate_at(&prices, 1)["entry"].0, None);
    assert_eq!(graph.evaluate(&prices)["outcome"].0, None);

    let first_three = graph.evaluate_at(&prices[..3], 2);
    let altered_future = graph.evaluate_at(&[100.0, 90.0, 95.0, 99.0, 60.0, 200.0], 2);
    for causal in ["return", "positive", "entry", "previous"] {
        assert_eq!(first_three[causal], at_event[causal]);
        assert_eq!(altered_future[causal], at_event[causal]);
    }
    assert_eq!(first_three["outcome"].0, None);
    assert!((altered_future["outcome"].0.unwrap() - (60.0 / 95.0 - 1.0)).abs() < 1e-12);
}

#[test]
fn t06_every_causal_projection_is_prefix_invariant_for_each_closed_index() {
    let graph = CheckedComposition::compile(causal_event_graph(), 7).unwrap();
    let closes = [100.0, 90.0, 95.0, 99.0, 120.0, 110.0, 108.0];
    for at in 0..closes.len() {
        let full = graph.evaluate_at(&closes, at);
        let prefix = graph.evaluate_at(&closes[..=at], at);
        let mut changed_future = closes;
        for later in &mut changed_future[at + 1..] {
            *later = 55.0;
        }
        let changed = graph.evaluate_at(&changed_future, at);
        for feature in ["return", "positive", "entry", "previous"] {
            assert_eq!(
                full[feature], prefix[feature],
                "prefix mismatch: {feature} at {at}"
            );
            assert_eq!(
                full[feature], changed[feature],
                "future leak: {feature} at {at}"
            );
        }
    }
}

#[test]
fn t05_original_composition_wire_omits_new_optional_graph_fields() {
    let old = two_step_composition();
    let encoded = serde_json::to_value(&old).unwrap();
    assert_eq!(encoded["steps"][0]["op"], "returns_series");
    assert!(encoded["steps"][0].get("threshold").is_none());
    assert!(encoded["steps"][0].get("when").is_none());
    assert_eq!(
        serde_json::from_value::<CompositionRequest>(encoded).unwrap(),
        old
    );
}

#[test]
fn t07_outcome_cannot_be_a_feature_or_event_condition() {
    let spec = causal_event_graph();
    let mut leakage = spec.clone();
    leakage.steps.push(SeriesStep {
        factor: None,
        id: "leak".into(),
        op: SeriesOp::GreaterThan,
        input: "outcome".into(),
        period: None,
        quantile_bps: None,
        threshold: Some(0.0),
        when: None,
        other: None,
    });
    assert_eq!(
        CheckedComposition::compile(leakage.clone(), 7).unwrap_err(),
        "composition.steps[5].input:UNIT_MISMATCH:expected=numeric_series:actual=outcome_ratio"
    );
    leakage.steps[5].op = SeriesOp::Lag;
    leakage.steps[5].period = Some(1);
    leakage.steps[5].threshold = None;
    assert_eq!(
        CheckedComposition::compile(leakage, 7).unwrap_err(),
        "composition.steps[5].input:UNIT_MISMATCH:expected=causal_series:actual=outcome_ratio"
    );

    let mut missing_event = spec.clone();
    missing_event.steps[4].when = Some("future".into());
    assert_eq!(
        CheckedComposition::compile(missing_event, 7).unwrap_err(),
        "composition.steps[4].when:UNKNOWN_OR_FORWARD_STEP:future"
    );
    let mut non_event = spec.clone();
    non_event.steps[4].when = Some("positive".into());
    assert_eq!(
        CheckedComposition::compile(non_event, 7).unwrap_err(),
        "composition.steps[4].when:UNIT_MISMATCH:expected=event:actual=boolean"
    );
    let mut no_event = spec.clone();
    no_event.steps[4].when = None;
    assert_eq!(
        CheckedComposition::compile(no_event, 7).unwrap_err(),
        "composition.steps[4].when:REQUIRED_EVENT"
    );
    let mut bad_threshold = spec.clone();
    bad_threshold.steps[1].threshold = Some(f64::NAN);
    assert_eq!(
        CheckedComposition::compile(bad_threshold, 7).unwrap_err(),
        "composition.steps[1].threshold:INVALID"
    );
    let mut bad_horizon = spec.clone();
    bad_horizon.steps[4].period = Some(0);
    assert_eq!(
        CheckedComposition::compile(bad_horizon, 7).unwrap_err(),
        "composition.steps[4].period:INVALID"
    );
    let mut unexpected_when = spec;
    unexpected_when.steps[0].when = Some("entry".into());
    assert_eq!(
        CheckedComposition::compile(unexpected_when, 7).unwrap_err(),
        "composition.steps[0].when:UNEXPECTED"
    );
}

#[test]
fn t04_causal_graph_preserves_nulls_across_missing_and_warmup_bars() {
    let graph = CheckedComposition::compile(causal_event_graph(), 6).unwrap();
    let inputs = [100.0, f64::NAN, 95.0, 99.0, 120.0, 110.0];
    assert_eq!(graph.evaluate_at(&inputs, 2)["return"].0, None);
    assert_eq!(graph.evaluate_at(&inputs, 2)["positive"].0, None);
    assert_eq!(graph.evaluate_at(&inputs, 2)["entry"].0, None);
    assert_eq!(graph.evaluate_at(&inputs, 2)["previous"].0, None);
    assert_eq!(graph.evaluate_at(&inputs, 2)["outcome"].0, None);
    assert_eq!(graph.evaluate_at(&inputs, 0)["previous"].0, None);
}
fn fixture() -> (Vec<String>, ClosedRange, Vec<Operator>) {
    (
        vec!["BTC-USDT-SWAP".into()],
        ClosedRange::strict(0, 20 * 3_600_000, 3_600_000).unwrap(),
        vec![Operator::Returns, Operator::SpreadBps],
    )
}
#[test]
fn k7_compiled_plan_has_typed_sources_units_and_deterministic_provenance() {
    let (universe, range, ops) = fixture();
    let plan = QueryPlan::compile(
        universe,
        range,
        ops,
        BTreeMap::new(),
        Vec::new(),
        Some(Rank {
            operator: Operator::Returns,
            descending: true,
        }),
    )
    .unwrap();
    assert_eq!(plan.sources, vec![Source::Candles, Source::Ticker]);
    assert_eq!(plan.operators[0].output_unit, Unit::Ratio);
    assert_eq!(plan.operators[1].output_unit, Unit::Bps);
    assert!(plan.operators.iter().all(|o| o.deterministic));
    assert_eq!(plan.range.expected_bars, 20);
}
#[test]
fn t02_t03_t10_plan_owns_defaults_and_binds_global_universe_once() {
    let range = ClosedRange::strict(0, 100 * 60_000, 60_000).unwrap();
    let query = QueryPlan::compile(
        vec![],
        range,
        vec![Operator::Ema, Operator::Returns],
        BTreeMap::new(),
        Vec::new(),
        None,
    )
    .unwrap();
    assert_eq!(query.parameters["ema_period"], 14.0);
    assert_eq!(query.parameters["atr_period"], 14.0);
    assert_eq!(query.parameters["rsi_period"], 14.0);
    assert_eq!(query.warmup_bars, 14);
    let symbols = (0..512)
        .map(|idx| format!("ASSET{idx}-USDT-SWAP"))
        .collect::<Vec<_>>();
    assert_eq!(
        query
            .clone()
            .with_resolved_universe(symbols.clone(), false)
            .unwrap_err(),
        "universe:RESOLVED_INSTRUMENT_LIMIT:100"
    );
    let bound = query
        .clone()
        .with_resolved_universe(symbols.clone(), true)
        .unwrap();
    assert_eq!(bound.universe.len(), 512);
    assert_eq!(bound.operators, query.operators);
    assert_eq!(bound.parameters, query.parameters);
    let mut excessive = symbols.clone();
    excessive.push("EXTRA-USDT-SWAP".into());
    assert_eq!(
        query
            .clone()
            .with_resolved_universe(excessive, true)
            .unwrap_err(),
        "universe:RESOLVED_INSTRUMENT_LIMIT:512"
    );
    let mut duplicate = symbols;
    duplicate[1] = duplicate[0].clone();
    assert_eq!(
        query.with_resolved_universe(duplicate, true).unwrap_err(),
        "universe:DUPLICATE_INSTRUMENT"
    );
}
#[test]
fn t10_resolved_global_market_budget_is_checked_before_job_admission() {
    let names = (0..100)
        .map(|i| format!("ASSET{i}-USDT"))
        .collect::<Vec<_>>();
    let plan = |bars: u64| {
        QueryPlan::compile(
            Vec::new(),
            ClosedRange::strict(0, bars * 60_000, 60_000).unwrap(),
            vec![Operator::Returns],
            BTreeMap::new(),
            Vec::new(),
            None,
        )
        .unwrap()
    };
    assert_eq!(
        plan(10_000)
            .with_resolved_universe(names.clone(), true)
            .unwrap()
            .universe
            .len(),
        100
    );
    assert_eq!(
        plan(10_001)
            .with_resolved_universe(names.clone(), true)
            .unwrap_err(),
        "LIMIT_TOTAL_BARS:1000000"
    );
    let composition: CompositionRequest = serde_json::from_value(serde_json::json!({
        "version":COMPOSITION_VERSION,
        "steps":(0..9).map(|i|serde_json::json!({
            "id":format!("r{i}"),"op":"returns_series","input":"close"
        })).collect::<Vec<_>>(),
        "result_steps":["r0"]
    }))
    .unwrap();
    let checked = plan(10_000).with_composition(Some(composition)).unwrap();
    assert_eq!(
        checked.with_resolved_universe(names, true).unwrap_err(),
        "composition:CELLS_LIMIT"
    );
}
#[test]
fn k7_invalid_operator_bounds_or_parameter_fail_closed() {
    let (universe, range, ops) = fixture();
    let params = BTreeMap::from([("unrecognized_parameter".to_string(), 1.0)]);
    assert_eq!(
        QueryPlan::compile(
            universe.clone(),
            range,
            ops.clone(),
            params,
            Vec::new(),
            None
        )
        .unwrap_err(),
        "parameters.unrecognized_parameter:INVALID"
    );
    let filters = vec![Filter {
        operator: Operator::Rsi,
        min: None,
        max: Some(40.0),
    }];
    assert_eq!(
        QueryPlan::compile(
            universe.clone(),
            range,
            ops.clone(),
            BTreeMap::new(),
            filters,
            None
        )
        .unwrap_err(),
        "filters[0].operator:NOT_PROJECTED"
    );
    assert_eq!(
        QueryPlan::compile(
            universe,
            range,
            ops,
            BTreeMap::new(),
            Vec::new(),
            Some(Rank {
                operator: Operator::Atr,
                descending: false
            }),
        )
        .unwrap_err(),
        "ranking.operator:NOT_PROJECTED"
    );
}
