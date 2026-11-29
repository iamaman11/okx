use super::*;
use crate::stream::{CausalGraphStream, ClosedBar};
use serde_json::{Value, json};

fn compile(steps: Value, results: &[&str], bars: u64) -> Result<CheckedComposition, String> {
    let request = serde_json::from_value(json!({
        "version": COMPOSITION_VERSION,
        "steps": steps,
        "result_steps": results,
    }))
    .unwrap();
    CheckedComposition::compile(request, bars)
}

fn quantile(bps: u16, period: u16) -> CheckedComposition {
    compile(
        json!([{"id":"q","op":"rolling_quantile","input":"close",
                "period":period,"quantile_bps":bps}]),
        &["q"],
        100,
    )
    .unwrap()
}

#[test]
fn interpolated_quantiles_are_deterministic_at_all_basis_point_boundaries() {
    let prices = [4.0, 1.0, 9.0, 2.0];
    for (bps, expected) in [
        (0, 1.0),
        (2_500, 1.75),
        (5_000, 3.0),
        (7_500, 5.25),
        (10_000, 9.0),
    ] {
        let plan = quantile(bps, 4);
        assert_eq!(plan.evaluate(&prices)["q"], (Some(expected), Unit::Price));
        assert_eq!(plan.evaluate_at(&prices, 2)["q"], (None, Unit::Price));
        assert_eq!(plan.estimated_work_units(100).unwrap(), 400);
        assert_eq!(plan.estimated_cells(), 100);
    }
    assert_eq!(
        quantile(5_000, 4).evaluate(&[-9.0, -2.0, -4.0, -1.0])["q"].0,
        Some(-3.0)
    );
    assert_eq!(
        quantile(7_500, 4).evaluate(&[2.0, 2.0, 2.0, 2.0])["q"].0,
        Some(2.0)
    );
}

#[test]
fn batch_and_stream_share_strict_null_recovery_and_are_causal() {
    let plan = quantile(5_000, 3);
    let prices = [10.0, 3.0, 5.0, f64::NAN, -2.0, 0.0, 8.0, 11.0];
    let mut stream = CausalGraphStream::new(&plan).unwrap();
    for (index, price) in prices.into_iter().enumerate() {
        let live = stream
            .on_closed_bar(ClosedBar {
                timestamp_ms: index as i64 * 60_000,
                close: Some(price),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(live, plan.evaluate_at(&prices, index), "bar {index}");
    }
    for (index, expected) in [
        None,
        None,
        Some(5.0),
        None,
        None,
        None,
        Some(0.0),
        Some(8.0),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(plan.evaluate_at(&prices, index)["q"].0, expected);
    }
    let before = plan.evaluate_at(&prices, 4);
    let mut changed = prices;
    changed[5..].fill(100_000.0);
    assert_eq!(before, plan.evaluate_at(&changed, 4));
    let (values, causes) = plan
        .evaluate_at_with_candle_sources_diagnostics(
            &prices,
            CandlePriceInputs::default(),
            None,
            None,
            5,
        )
        .unwrap();
    assert_eq!(values["q"].0, None);
    assert_eq!(causes["q"].origin_step, "close");
    assert_eq!(causes["q"].origin_index, 3);
}

#[test]
fn typed_quantile_preserves_numeric_units_and_rejects_nonnumeric() {
    for (source, unit) in [
        ("close", Unit::Price),
        ("open_interest", Unit::Contracts),
        ("volume", Unit::NativeVolume),
        ("funding_rate", Unit::Ratio),
    ] {
        let plan = compile(
            json!([{"id":"q","op":"rolling_quantile","input":source,
                    "period":2,"quantile_bps":5000}]),
            &["q"],
            2,
        )
        .unwrap();
        assert_eq!(plan.steps()[0].unit, unit);
    }
    for (source_op, source_unit) in [("greater_than", "boolean"), ("rising_edge", "event")] {
        let steps = if source_op == "greater_than" {
            json!([
                {"id":"predicate","op":source_op,"input":"close","threshold":0.0},
                {"id":"q","op":"rolling_quantile","input":"predicate","period":2,"quantile_bps":5000}
            ])
        } else {
            json!([
                {"id":"predicate","op":"greater_than","input":"close","threshold":0.0},
                {"id":"event","op":source_op,"input":"predicate"},
                {"id":"q","op":"rolling_quantile","input":"event","period":2,"quantile_bps":5000}
            ])
        };
        assert!(compile(steps, &["q"], 10).unwrap_err().contains(&format!(
            "UNIT_MISMATCH:expected=numeric_series:actual={source_unit}"
        )));
    }
}

#[test]
fn invalid_quantile_configuration_fails_in_preflight() {
    let bad = |fields: Value| compile(json!([fields]), &["q"], 2).unwrap_err();
    let base =
        json!({"id":"q","op":"rolling_quantile","input":"close","period":2,"quantile_bps":5000});
    for (field, replacement, expected) in [
        ("period", Value::Null, ".period:INVALID:2..1000"),
        ("period", json!(1), ".period:INVALID:2..1000"),
        ("period", json!(1001), ".period:INVALID:2..1000"),
        (
            "quantile_bps",
            Value::Null,
            ".quantile_bps:REQUIRED_0..10000",
        ),
        (
            "quantile_bps",
            json!(10001),
            ".quantile_bps:REQUIRED_0..10000",
        ),
    ] {
        let mut step = base.clone();
        step[field] = replacement;
        assert!(bad(step).ends_with(expected));
    }
    assert!(
        bad(json!({"id":"q","op":"rolling_mean","input":"close",
                       "period":2,"quantile_bps":5000}))
        .ends_with(".quantile_bps:UNEXPECTED")
    );
    let mut step = base.clone();
    step["unknown_quantile_parameter"] = json!(1);
    assert!(serde_json::from_value::<SeriesStep>(step).is_err());

    let quantile_contract = series_operation_contract(SeriesOp::RollingQuantile);
    assert_eq!(
        quantile_contract.requires,
        Some(ParameterRequirement::QuantileBasisPoints)
    );
    assert_eq!(quantile_contract.period_min, Some(2));
    assert_eq!(quantile_contract.period_max, Some(1000));
    assert_eq!(
        quantile_contract.input_unit,
        SeriesUnitRule::PriceOrRatioOrContractsOrNativeVolumeOrCoefficient
    );
    assert_eq!(quantile_contract.output_unit, SeriesUnitRule::SameAsInput);
    assert_eq!(
        quantile_contract.compute_cost,
        ComputeCostModel::LinearInSeriesLengthTimesPeriod
    );
    assert_eq!(
        quantile_contract.null_policy,
        NullPolicy::StrictCompleteWindowNoForwardFill
    );
    assert!(quantile_contract.causal && quantile_contract.graph_backtest_supported);
    let plain: SeriesStep = serde_json::from_value(json!({
        "id":"mean","op":"rolling_mean","input":"close","period":2
    }))
    .unwrap();
    assert_eq!(plain.quantile_bps, None);
    assert!(
        serde_json::to_value(plain)
            .unwrap()
            .get("quantile_bps")
            .is_none()
    );
}

#[test]
fn cpu_work_budget_accounts_for_period_without_changing_cell_accounting() {
    let accepted = compile(
        json!([{"id":"q","op":"rolling_quantile","input":"close",
                "period":1000,"quantile_bps":10000}]),
        &["q"],
        64_000,
    )
    .unwrap();
    assert_eq!(accepted.estimated_cells(), 64_000);
    assert_eq!(
        accepted.estimated_work_units(64_000),
        Ok(MAX_COMPOSITION_WORK_UNITS)
    );
    assert_eq!(
        accepted.estimated_work_units(64_001),
        Err("composition:WORK_LIMIT".into())
    );
    assert_eq!(
        accepted.validate_global_budget(64_001),
        Err("composition:WORK_LIMIT".into())
    );
    assert_eq!(
        compile(
            json!([{"id":"q","op":"rolling_quantile","input":"close",
                    "period":1000,"quantile_bps":10000}]),
            &["q"],
            64_001
        ),
        Err("composition:WORK_LIMIT".into())
    );
    assert_eq!(
        accepted.estimated_work_units(u64::MAX),
        Err("composition:WORK_OVERFLOW".into())
    );
}
