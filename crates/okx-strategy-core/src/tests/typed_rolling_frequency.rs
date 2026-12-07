use super::*;
use crate::stream::{CausalGraphStream, ClosedBar, RollingFrequency};
use serde_json::json;

fn request(input: &str, period: u16) -> CompositionRequest {
    serde_json::from_value(json!({
        "version": COMPOSITION_VERSION,
        "steps": [
            {"id":"up","op":"greater_than","input":"close","threshold":10.0},
            {"id":"entry","op":"rising_edge","input":"up"},
            {"id":"frequency","op":"rolling_frequency","input":input,"period":period},
            {"id":"often","op":"greater_than","input":"frequency","threshold":0.5}
        ],
        "result_steps":["frequency","often"]
    }))
    .unwrap()
}

#[test]
fn frequency_uses_exact_denominator_and_recovers_after_unknown() {
    let prices = [9.0, 11.0, 12.0, 9.0, f64::NAN, 11.0, 12.0, 9.0];
    let plan = CheckedComposition::compile(request("up", 3), prices.len() as u64).unwrap();
    let mut stream = CausalGraphStream::new(&plan).unwrap();
    let expected = [
        None,
        None,
        Some(2.0 / 3.0),
        Some(2.0 / 3.0),
        None,
        None,
        None,
        Some(2.0 / 3.0),
    ];
    for (index, price) in prices.into_iter().enumerate() {
        let live = stream
            .on_closed_bar(ClosedBar {
                timestamp_ms: index as i64 * 60_000,
                close: Some(price),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(live, plan.evaluate_at(&prices, index));
        assert_eq!(live["frequency"], (expected[index], Unit::Ratio));
        assert_eq!(
            live["often"].0,
            expected[index].map(|value| f64::from(value > 0.5))
        );
    }
    let before = plan.evaluate_at(&prices, 3);
    let mut changed = prices;
    changed[4..].fill(1_000.0);
    assert_eq!(before, plan.evaluate_at(&changed, 3));
    let (_, causes) = plan
        .evaluate_at_with_candle_sources_diagnostics(
            &prices,
            CandlePriceInputs::default(),
            None,
            None,
            6,
        )
        .unwrap();
    assert_eq!(causes["frequency"].origin_step, "close");
    assert_eq!(causes["frequency"].origin_index, 4);
}

#[test]
fn event_frequency_is_distinct_from_condition_occupancy() {
    let prices = [9.0, 11.0, 12.0, 9.0, 11.0];
    let event = CheckedComposition::compile(request("entry", 3), 5).unwrap();
    let occupancy = CheckedComposition::compile(request("up", 3), 5).unwrap();
    assert_eq!(event.evaluate_at(&prices, 2)["frequency"].0, None);
    assert_eq!(event.evaluate(&prices)["frequency"].0, Some(1.0 / 3.0));
    assert_eq!(occupancy.evaluate(&prices)["frequency"].0, Some(2.0 / 3.0));
    assert!(CheckedComposition::compile(request("close", 3), 5).is_err());
    assert!(CheckedComposition::compile(request("up", 0), 5).is_err());
    assert!(CheckedComposition::compile(request("up", 1001), 5).is_err());
    let contract = series_operation_contract(SeriesOp::RollingFrequency);
    assert_eq!(contract.input_unit, SeriesUnitRule::BooleanOrEvent);
    assert_eq!(contract.output_unit, SeriesUnitRule::Ratio);
    assert_eq!(contract.version, 1);
    assert!(contract.causal && contract.graph_backtest_supported);
}

#[test]
fn frequency_window_never_coerces_non_boolean_values_and_has_no_drift() {
    let mut window = RollingFrequency::new(3);
    assert_eq!(window.push(Some(1.0)), None);
    assert_eq!(window.push(Some(2.0)), None);
    assert_eq!(window.push(Some(0.0)), None);
    assert_eq!(window.push(Some(1.0)), None);
    assert_eq!(window.push(Some(1.0)), Some(2.0 / 3.0));
    for _ in 0..10_000 {
        assert_eq!(window.push(Some(0.0)), Some(2.0 / 3.0));
        assert_eq!(window.push(Some(1.0)), Some(2.0 / 3.0));
        assert_eq!(window.push(Some(1.0)), Some(2.0 / 3.0));
    }
}
