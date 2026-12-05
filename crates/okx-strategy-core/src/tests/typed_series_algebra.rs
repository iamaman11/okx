use super::*;
use crate::operators::EmaKernel;
use crate::stream::{CausalGraphStream, ClosedBar};
use okx_research_protocol::strategy_contract::EmaParameters;
use serde_json::json;

fn graph(steps: serde_json::Value, results: &[&str]) -> CheckedComposition {
    let request: CompositionRequest = serde_json::from_value(json!({
        "version": COMPOSITION_VERSION,
        "steps": steps,
        "result_steps": results,
    }))
    .unwrap();
    CheckedComposition::compile(request, 100).unwrap()
}

#[test]
fn rolling_sum_and_wilder_share_causal_batch_stream_semantics() {
    let plan = graph(
        json!([
            {"id":"sum","op":"rolling_sum","input":"close","period":2},
            {"id":"smooth","op":"wilder_series","input":"close","period":2}
        ]),
        &["sum", "smooth"],
    );
    let prices = [1.0, 3.0, 5.0, f64::NAN, 7.0, 9.0, 13.0];
    let sums = [
        None,
        Some(4.0),
        Some(8.0),
        None,
        None,
        Some(16.0),
        Some(22.0),
    ];
    let smoothed = [
        None,
        Some(2.0),
        Some(3.5),
        None,
        None,
        Some(8.0),
        Some(10.5),
    ];
    let mut streaming = CausalGraphStream::new(&plan).unwrap();
    for (index, price) in prices.into_iter().enumerate() {
        let batch = plan.evaluate_at(&prices, index);
        let streamed = streaming
            .on_closed_bar(ClosedBar {
                timestamp_ms: index as i64 * 60_000,
                close: price.is_finite().then_some(price),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(batch, streamed);
        assert_eq!(batch["sum"], (sums[index], Unit::Price));
        assert_eq!(batch["smooth"], (smoothed[index], Unit::Price));
    }
    let (_, causes) = plan.evaluate_with_diagnostics(&prices[..5]);
    assert_eq!(causes["sum"].reason, "SOURCE_OBSERVATION_MISSING");
    assert_eq!(causes["smooth"].origin_index, 3);
    let mut changed = prices;
    changed[6] = 100_000.0;
    assert_eq!(plan.evaluate_at(&prices, 5), plan.evaluate_at(&changed, 5));
    let (overflow, causes) = plan.evaluate_with_diagnostics(&[f64::MAX; 2]);
    assert_eq!(overflow["sum"].0, None);
    assert_eq!(causes["sum"].reason, "NON_FINITE_RESULT");
    assert_eq!(overflow["smooth"].0, Some(f64::MAX));
}

#[test]
fn pointwise_math_composes_dimensionless_weights_and_preserves_causality() {
    let plan = graph(
        json!([
            {"id":"ratio","op":"divide_series","input":"close","other":"open"},
            {"id":"weighted","op":"multiply_series","input":"close","other":"ratio"},
            {"id":"ln","op":"log_series","input":"ratio"},
            {"id":"roundtrip","op":"exp_series","input":"ln"},
            {"id":"root","op":"sqrt_series","input":"ratio"},
            {"id":"difference","op":"subtract_series","input":"close","other":"open"},
            {"id":"magnitude","op":"abs_series","input":"difference"},
            {"id":"direction","op":"sign_series","input":"difference"}
        ]),
        &[
            "weighted",
            "ln",
            "roundtrip",
            "root",
            "magnitude",
            "direction",
        ],
    );
    let prices = [8.0, 2.0, 4.0, 0.0, -4.0];
    let opens = [4.0; 5];
    let mut streaming = CausalGraphStream::new(&plan).unwrap();
    for (index, price) in prices.into_iter().enumerate() {
        let (batch, _) = plan
            .evaluate_at_with_candle_sources_diagnostics(
                &prices,
                CandlePriceInputs {
                    open: Some(&opens),
                    ..Default::default()
                },
                None,
                None,
                index,
            )
            .unwrap();
        let streamed = streaming
            .on_closed_bar(ClosedBar {
                timestamp_ms: index as i64 * 60_000,
                close: Some(price),
                open: Some(4.0),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(batch, streamed);
        assert_eq!(batch["weighted"], (Some(price * price / 4.0), Unit::Price));
        assert_eq!(batch["magnitude"], (Some((price - 4.0).abs()), Unit::Price));
        let direction = if price == 4.0 {
            0.0
        } else {
            (price - 4.0).signum()
        };
        assert_eq!(batch["direction"], (Some(direction), Unit::Coefficient));
        if price > 0.0 {
            assert!((batch["roundtrip"].0.unwrap() - price / 4.0).abs() < 1e-12);
            assert_eq!(batch["ln"].0, Some((price / 4.0).ln()));
        } else {
            assert_eq!(batch["roundtrip"].0, None);
        }
        assert_eq!(
            batch["root"].0,
            (price >= 0.0).then(|| (price / 4.0).sqrt())
        );
    }
    let evaluate = |close: &[f64]| {
        plan.evaluate_with_candle_sources_diagnostics(
            close,
            CandlePriceInputs {
                open: Some(&opens),
                ..Default::default()
            },
            None,
            None,
        )
        .unwrap()
    };
    let (_, causes) = evaluate(&prices);
    assert_eq!(causes["ln"].reason, "LOG_NON_POSITIVE_INPUT");
    assert_eq!(causes["root"].reason, "SQRT_NEGATIVE_INPUT");
    let mut changed = prices;
    changed[4] = f64::NAN;
    let (missing, causes) = evaluate(&changed);
    assert_eq!(missing["weighted"].0, None);
    assert_eq!(causes["weighted"].reason, "SOURCE_OBSERVATION_MISSING");
}

#[test]
fn pointwise_math_rejects_mixed_dimensions_and_nonfinite_results() {
    for step in [
        json!({"id":"probe","op":"multiply_series","input":"close","other":"volume"}),
        json!({"id":"probe","op":"log_series","input":"close"}),
        json!({"id":"probe","op":"sqrt_series","input":"volume"}),
        json!({"id":"probe","op":"exp_series","input":"open_interest"}),
    ] {
        let request = serde_json::from_value(json!({
            "version": COMPOSITION_VERSION,
            "steps": [step],
            "result_steps": ["probe"]
        }))
        .unwrap();
        assert!(
            CheckedComposition::compile(request, 100)
                .unwrap_err()
                .contains("UNIT_MISMATCH")
        );
    }
    let plan = graph(
        json!([
            {"id":"growth","op":"divide_series","input":"close","other":"open"},
            {"id":"overflow","op":"exp_series","input":"growth"},
            {"id":"product","op":"multiply_series","input":"close","other":"growth"}
        ]),
        &["overflow", "product"],
    );
    let (values, causes) = plan
        .evaluate_with_candle_sources_diagnostics(
            &[f64::MAX],
            CandlePriceInputs {
                open: Some(&[1.0]),
                ..Default::default()
            },
            None,
            None,
        )
        .unwrap();
    for id in ["overflow", "product"] {
        assert_eq!(values[id].0, None);
        assert_eq!(causes[id].reason, "NON_FINITE_RESULT");
    }
}

#[test]
fn rolling_beta_uses_the_right_predictor_and_matches_batch_and_stream() {
    let plan = graph(
        json!([
            {"id":"response","op":"divide_series","input":"close","other":"low"},
            {"id":"predictor","op":"divide_series","input":"open","other":"low"},
            {"id":"beta","op":"rolling_beta","input":"response","other":"predictor","period":30},
            {"id":"inverse","op":"rolling_beta","input":"predictor","other":"response","period":30},
            {"id":"pearson","op":"rolling_pearson","input":"response","other":"predictor","period":30}
        ]),
        &["beta", "inverse", "pearson"],
    );
    let predictor = (0..35).map(|i| 2.0 + f64::from(i)).collect::<Vec<_>>();
    let response = predictor.iter().map(|x| 3.0 + 2.0 * x).collect::<Vec<_>>();
    let low = [1.0; 35];
    let mut stream = CausalGraphStream::new(&plan).unwrap();
    for index in 0..predictor.len() {
        let (batch, _) = plan
            .evaluate_at_with_candle_sources_diagnostics(
                &response,
                CandlePriceInputs {
                    open: Some(&predictor),
                    low: Some(&low),
                    ..Default::default()
                },
                None,
                None,
                index,
            )
            .unwrap();
        let streamed = stream
            .on_closed_bar(ClosedBar {
                timestamp_ms: index as i64 * 60_000,
                open: Some(predictor[index]),
                close: Some(response[index]),
                low: Some(1.0),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(batch, streamed);
        for (id, expected) in [("beta", 2.0), ("inverse", 0.5), ("pearson", 1.0)] {
            assert_eq!(batch[id].1, Unit::Coefficient);
            if index < 29 {
                assert_eq!(batch[id].0, None);
            } else {
                assert!((batch[id].0.unwrap() - expected).abs() < 1e-12);
            }
        }
    }
    let evaluate = |predictor: &[f64], response: &[f64]| {
        plan.evaluate_with_candle_sources_diagnostics(
            response,
            CandlePriceInputs {
                open: Some(predictor),
                low: Some(&low),
                ..Default::default()
            },
            None,
            None,
        )
        .unwrap()
    };
    let (constant, causes) = evaluate(&[2.0; 35], &response);
    assert_eq!(constant["beta"].0, None);
    assert_eq!(causes["beta"].reason, "ZERO_VARIANCE");
    let (flat_response, _) = evaluate(&predictor, &[3.0; 35]);
    assert_eq!(flat_response["beta"].0, Some(0.0));
    let mut missing = predictor.clone();
    missing[20] = f64::NAN;
    let (gap, causes) = evaluate(&missing, &response);
    assert_eq!(gap["beta"].0, None);
    assert_eq!(causes["beta"].origin_step, "open");
    assert_eq!(causes["beta"].origin_index, 20);
}

#[test]
fn log_returns_compose_with_existing_windows_and_match_the_stream() {
    let plan = graph(
        json!([
            {"id":"log_return","op":"log_returns_series","input":"close"},
            {"id":"mean","op":"rolling_mean","input":"log_return","period":2},
            {"id":"two_bar_log_return","op":"scale_series","input":"mean","factor":2.0}
        ]),
        &["log_return", "two_bar_log_return"],
    );
    let prices = [100.0, 200.0, 50.0, 50.0];
    let expected = [None, Some(2.0_f64.ln()), Some(0.25_f64.ln()), Some(0.0)];
    let mut streaming = CausalGraphStream::new(&plan).unwrap();
    for (index, price) in prices.into_iter().enumerate() {
        let batch = plan.evaluate_at(&prices, index);
        let streamed = streaming
            .on_closed_bar(ClosedBar {
                timestamp_ms: index as i64 * 60_000,
                close: Some(price),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(batch, streamed);
        assert_eq!(batch["log_return"].1, Unit::Ratio);
        match expected[index] {
            Some(expected) => {
                assert!((batch["log_return"].0.unwrap() - expected).abs() < 1e-12);
            }
            None => assert_eq!(batch["log_return"].0, None),
        }
        if index >= 2 {
            let expected = (price / prices[index - 2]).ln();
            assert!((batch["two_bar_log_return"].0.unwrap() - expected).abs() < 1e-12);
        } else {
            assert_eq!(batch["two_bar_log_return"].0, None);
        }
    }
    let mut changed = prices;
    changed[3] = 100_000.0;
    assert_eq!(plan.evaluate_at(&prices, 2), plan.evaluate_at(&changed, 2));
}

#[test]
fn log_returns_preserve_domain_missingness_and_extreme_finite_values() {
    let plan = graph(
        json!([{"id":"log_return","op":"log_returns_series","input":"close"}]),
        &["log_return"],
    );
    for (prices, expected_reason) in [
        ([100.0, 0.0], "NON_POSITIVE_RETURN_INPUT"),
        ([100.0, -1.0], "NON_POSITIVE_RETURN_INPUT"),
        ([f64::NAN, 100.0], "SOURCE_OBSERVATION_MISSING"),
    ] {
        let (values, causes) = plan.evaluate_with_diagnostics(&prices);
        assert_eq!(values["log_return"].0, None);
        assert_eq!(causes["log_return"].reason, expected_reason);
    }
    let (values, causes) = plan.evaluate_with_diagnostics(&[100.0]);
    assert_eq!(values["log_return"].0, None);
    assert_eq!(causes["log_return"].reason, "WARMUP");
    let extreme = plan.evaluate(&[f64::MIN_POSITIVE, f64::MAX]);
    let expected = f64::MAX.ln() - f64::MIN_POSITIVE.ln();
    assert_eq!(extreme["log_return"].0, Some(expected));
    let tiny = plan.evaluate(&[1.0, 1.0 + f64::EPSILON]);
    assert_eq!(tiny["log_return"].0, Some(f64::EPSILON.ln_1p()));
    let gap = [100.0, f64::NAN, 200.0, 400.0];
    assert_eq!(plan.evaluate_at(&gap, 2)["log_return"].0, None);
    assert!((plan.evaluate_at(&gap, 3)["log_return"].0.unwrap() - 2.0_f64.ln()).abs() < 1e-12);
}

#[test]
fn bollinger_bands_are_composed_from_dimensional_price_series() {
    let plan = graph(
        json!([
            {"id":"mean","op":"rolling_mean","input":"close","period":3},
            {"id":"stddev","op":"rolling_stddev","input":"close","period":3},
            {"id":"positive","op":"scale_series","input":"stddev","factor":2.0},
            {"id":"negative","op":"scale_series","input":"stddev","factor":-2.0},
            {"id":"upper","op":"add_series","input":"mean","other":"positive"},
            {"id":"lower","op":"add_series","input":"mean","other":"negative"}
        ]),
        &["upper", "lower"],
    );
    let result = plan.evaluate(&[1.0, 2.0, 3.0]);
    let spread = 2.0 * (2.0_f64 / 3.0).sqrt();
    assert!((result["upper"].0.unwrap() - (2.0 + spread)).abs() < 1e-12);
    assert!((result["lower"].0.unwrap() - (2.0 - spread)).abs() < 1e-12);
    assert_eq!(result["upper"].1, Unit::Price);
    assert_eq!(result["lower"].1, Unit::Price);
    assert_eq!(series_operation_contract(SeriesOp::AddSeries).version, 2);
}

#[test]
fn dimensional_subtraction_and_division_match_batch_and_stream() {
    let plan = graph(
        json!([
            {"id":"previous","op":"lag","input":"close","period":1},
            {"id":"difference","op":"subtract_series","input":"close","other":"previous"},
            {"id":"relative","op":"divide_series","input":"close","other":"previous"},
            {"id":"zero","op":"scale_series","input":"close","factor":0.0},
            {"id":"undefined","op":"divide_series","input":"close","other":"zero"}
        ]),
        &["difference", "relative", "undefined"],
    );
    let prices = [10.0, 20.0, 5.0];
    let expected = [
        (None, None),
        (Some(10.0), Some(2.0)),
        (Some(-15.0), Some(0.25)),
    ];
    let mut streaming = CausalGraphStream::new(&plan).unwrap();
    for (index, price) in prices.into_iter().enumerate() {
        let batch = plan.evaluate_at(&prices, index);
        let streamed = streaming
            .on_closed_bar(ClosedBar {
                timestamp_ms: index as i64 * 60_000,
                close: Some(price),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(streamed, batch);
        assert_eq!(batch["difference"], (expected[index].0, Unit::Price));
        assert_eq!(batch["relative"], (expected[index].1, Unit::Ratio));
        assert_eq!(batch["undefined"], (None, Unit::Ratio));
    }
    let (_, causes) = plan.evaluate_with_diagnostics(&prices);
    assert_eq!(causes["undefined"].reason, "DIVISION_BY_ZERO");
    assert_eq!(causes["undefined"].origin_step, "undefined");
    let mut revised = prices;
    revised[2] = 100.0;
    assert_eq!(plan.evaluate_at(&prices, 1), plan.evaluate_at(&revised, 1));
    assert_eq!(
        series_operation_contract(SeriesOp::SubtractSeries).version,
        2
    );
    assert_eq!(series_operation_contract(SeriesOp::DivideSeries).version, 2);
}

#[test]
fn dimensional_arithmetic_admission_covers_every_pair_of_series_units() {
    let inputs = [
        ("close", Unit::Price, true),
        ("volume", Unit::NativeVolume, true),
        ("open_interest", Unit::Contracts, true),
        ("returns", Unit::Ratio, true),
        ("coefficient", Unit::Coefficient, true),
        ("condition", Unit::Boolean, false),
        ("event", Unit::Event, false),
        ("outcome", Unit::OutcomeRatio, false),
    ];
    for op in ["add_series", "subtract_series", "divide_series"] {
        for (input, unit, numeric) in inputs {
            for (other, other_unit, _) in inputs {
                let request = serde_json::from_value(json!({
                    "version": COMPOSITION_VERSION,
                    "steps": [
                        {"id":"returns","op":"returns_series","input":"close"},
                        {"id":"coefficient","op":"rolling_zscore","input":"close","period":2},
                        {"id":"condition","op":"greater_than","input":"close","threshold":10},
                        {"id":"event","op":"rising_edge","input":"condition"},
                        {"id":"outcome","op":"forward_return_label","input":"close","when":"event","period":1},
                        {"id":"probe","op":op,"input":input,"other":other}
                    ],
                    "result_steps": ["probe"]
                }))
                .unwrap();
                let checked = CheckedComposition::compile(request, 100);
                if numeric && unit == other_unit {
                    let plan = checked.unwrap();
                    assert_eq!(
                        plan.steps().last().unwrap().unit,
                        if op == "divide_series" {
                            Unit::Ratio
                        } else {
                            unit
                        }
                    );
                } else {
                    let failure = checked.unwrap_err();
                    let reason = if numeric {
                        "other:UNIT_MISMATCH"
                    } else {
                        "input:UNIT_MISMATCH"
                    };
                    assert!(failure.contains(reason), "{op}: {failure}");
                }
            }
        }
    }
}

#[test]
fn dimensional_arithmetic_values_preserve_native_source_units_and_missingness() {
    for (source, unit, value) in [
        ("close", Unit::Price, 8.0),
        ("volume", Unit::NativeVolume, 6.0),
        ("open_interest", Unit::Contracts, 20.0),
        ("funding_rate", Unit::Ratio, 0.25),
        ("coefficient", Unit::Coefficient, 1.0),
    ] {
        let plan = graph(
            json!([
                {"id":"coefficient","op":"rolling_zscore","input":"close","period":2},
                {"id":"twice","op":"scale_series","input":source,"factor":2.0},
                {"id":"sum","op":"add_series","input":"twice","other":source},
                {"id":"difference","op":"subtract_series","input":source,"other":"twice"},
                {"id":"quotient","op":"divide_series","input":"twice","other":source}
            ]),
            &["sum", "difference", "quotient"],
        );
        let (values, causes) = plan
            .evaluate_with_candle_sources_diagnostics(
                &[4.0, 8.0],
                CandlePriceInputs {
                    volume: Some(&[2.0, 6.0]),
                    ..Default::default()
                },
                Some(&[Some(10.0), Some(20.0)]),
                Some(&[Some(0.125), Some(0.25)]),
            )
            .unwrap();
        assert_eq!(values["sum"], (Some(3.0 * value), unit), "{source}");
        assert_eq!(values["difference"], (Some(-value), unit), "{source}");
        assert_eq!(values["quotient"], (Some(2.0), Unit::Ratio), "{source}");
        assert!(causes.is_empty());
    }
    let plan = graph(
        json!([
            {"id":"previous","op":"lag","input":"close","period":1},
            {"id":"difference","op":"subtract_series","input":"close","other":"previous"},
            {"id":"relative","op":"divide_series","input":"close","other":"previous"}
        ]),
        &["difference", "relative"],
    );
    let (missing, causes) = plan.evaluate_with_diagnostics(&[f64::NAN, 8.0]);
    for id in ["difference", "relative"] {
        assert_eq!(missing[id].0, None);
        assert_eq!(causes[id].origin_step, "close");
        assert_eq!(causes[id].origin_index, 0);
        assert_eq!(causes[id].reason, "SOURCE_OBSERVATION_MISSING");
    }
    let (overflow, causes) = plan.evaluate_with_diagnostics(&[-f64::MAX, f64::MAX]);
    assert_eq!(overflow["difference"], (None, Unit::Price));
    assert_eq!(causes["difference"].reason, "NON_FINITE_RESULT");
    assert_eq!(overflow["relative"], (Some(-1.0), Unit::Ratio));
}

#[test]
fn price_plus_ratio_and_invalid_factors_fail_before_source_reads() {
    let parse = |steps| {
        let request: CompositionRequest = serde_json::from_value(json!({
            "version": COMPOSITION_VERSION,
            "steps": steps,
            "result_steps": ["bad"]
        }))
        .unwrap();
        CheckedComposition::compile(request, 100).unwrap_err()
    };
    assert!(
        parse(json!([
            {"id":"returns","op":"returns_series","input":"close"},
            {"id":"bad","op":"add_series","input":"close","other":"returns"}
        ]))
        .contains("other:UNIT_MISMATCH:expected=price:actual=ratio")
    );
    assert!(
        parse(json!([
            {"id":"bad","op":"scale_series","input":"close"}
        ]))
        .contains("factor:FINITE_REQUIRED")
    );
    assert!(
        parse(json!([
            {"id":"bad","op":"rolling_mean","input":"close","period":3,"factor":2.0}
        ]))
        .contains("factor:UNEXPECTED")
    );
}

#[test]
fn independent_ema_nodes_match_registered_cross_and_stream_after_warmup() {
    let plan = graph(
        json!([
            {"id":"fast","op":"ema_series","input":"close","period":2},
            {"id":"slow","op":"ema_series","input":"close","period":3},
            {"id":"above","op":"greater_than_series","input":"fast","other":"slow"},
            {"id":"below","op":"less_than_series","input":"fast","other":"slow"}
        ]),
        &["fast", "slow", "above", "below"],
    );
    let prices = [100.0, 102.0, 101.0, 105.0, 103.0, 98.0, 99.0];
    let mut registered = EmaKernel::new(EmaParameters { fast: 2, slow: 3 }).unwrap();
    let mut streaming = CausalGraphStream::new(&plan).unwrap();
    for (index, price) in prices.into_iter().enumerate() {
        let signal = registered.push_closed(price).unwrap();
        let batch = plan.evaluate_at(&prices[..=index], index);
        let streamed = streaming
            .on_closed_bar(ClosedBar {
                timestamp_ms: index as i64 * 60_000,
                close: Some(price),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(batch, streamed);
        assert_eq!(
            batch["above"].0,
            signal.map(|value| if value == 1 { 1.0 } else { 0.0 })
        );
        assert_eq!(
            batch["below"].0,
            signal.map(|value| if value == -1 { 1.0 } else { 0.0 })
        );
    }
    let before = plan.evaluate_at(&prices, 3);
    let mut changed = prices;
    changed[4..].fill(1_000_000.0);
    assert_eq!(before, plan.evaluate_at(&changed, 3));
}

#[test]
fn ema_missing_value_resets_warmup_without_forward_fill() {
    let plan = graph(
        json!([{"id":"ema","op":"ema_series","input":"close","period":3}]),
        &["ema"],
    );
    let prices = [1.0, 2.0, 3.0, f64::NAN, 5.0, 6.0, 7.0];
    let (warmup, warmup_cause) = plan
        .evaluate_at_with_candle_sources_diagnostics(
            &prices,
            CandlePriceInputs::default(),
            None,
            None,
            5,
        )
        .unwrap();
    assert_eq!(warmup["ema"].0, None);
    assert_eq!(warmup_cause["ema"].origin_step, "close");
    assert_eq!(warmup_cause["ema"].origin_index, 3);
    assert!(plan.evaluate_at(&prices, 6)["ema"].0.is_some());
}

/// Optional throughput evidence for the two new streaming primitives. It
/// measures the real checked graph path, without an exchange or a second runner.
/// Timing is deliberately informational: shared CI machine speed is not a
/// stable correctness oracle. The exact operation count remains an assertion.
#[test]
#[ignore = "run explicitly for EMA/scale median ns/bar throughput evidence"]
fn ema_scale_microbenchmark_reports_median_ns_per_bar() {
    use std::hint::black_box;
    use std::time::Instant;

    fn bench_graph(steps: serde_json::Value, results: &[&str]) -> CheckedComposition {
        let request: CompositionRequest = serde_json::from_value(json!({
            "version": COMPOSITION_VERSION,
            "steps": steps,
            "result_steps": results,
        }))
        .unwrap();
        CheckedComposition::compile(request, 100_000).unwrap()
    }

    fn measure(plan: &CheckedComposition, result_step: &str, bars: usize) -> u128 {
        let mut samples = [0_u128; 5];
        for sample in &mut samples {
            let mut runner = CausalGraphStream::new(plan).unwrap();
            let mut checksum = 0.0;
            let started = Instant::now();
            for index in 0..bars {
                let close = black_box(100.0 + (index % 101) as f64 * 0.01);
                let values = runner
                    .on_closed_bar(ClosedBar {
                        timestamp_ms: index as i64 * 60_000,
                        close: Some(close),
                        ..Default::default()
                    })
                    .unwrap();
                checksum += black_box(values[result_step].0.unwrap_or(0.0));
            }
            *sample = started.elapsed().as_nanos() / bars as u128;
            assert_eq!(
                runner.operation_count(),
                bars as u64 * plan.steps().len() as u64
            );
            assert!(black_box(checksum).is_finite());
        }
        samples.sort_unstable();
        samples[samples.len() / 2]
    }

    let ema = bench_graph(
        json!([{"id":"ema","op":"ema_series","input":"close","period":21}]),
        &["ema"],
    );
    let ema_scaled = bench_graph(
        json!([
            {"id":"ema","op":"ema_series","input":"close","period":21},
            {"id":"scaled","op":"scale_series","input":"ema","factor":1.5}
        ]),
        &["scaled"],
    );
    for bars in [10_000, 100_000] {
        let ema_ns = measure(&ema, "ema", bars);
        let ema_scale_ns = measure(&ema_scaled, "scaled", bars);
        println!("bars={bars} ema_ns/bar={ema_ns} ema+scale_ns/bar={ema_scale_ns} median_of=5");
    }
}
