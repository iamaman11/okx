use super::*;
use crate::query_plan::{
    COMPOSITION_VERSION, CheckedComposition, CompositionRequest, SeriesOp, SeriesStep, Unit,
};
use crate::stream::{CausalGraphStream, ClosedBar};

fn key(name: &str, revision: u32) -> FunctionKey {
    FunctionKey {
        name: name.into(),
        revision,
    }
}

fn argument(name: &str, unit: Unit) -> FormalArgument {
    FormalArgument {
        name: name.into(),
        unit,
    }
}

fn step(id: &str, op: SeriesOp, input: &str) -> SeriesStep {
    SeriesStep {
        id: id.into(),
        op,
        input: input.into(),
        period: None,
        quantile_bps: None,
        threshold: None,
        factor: None,
        when: None,
        other: None,
    }
}

fn scale(id: &str, input: &str, factor: f64) -> SeriesNode {
    SeriesNode::Step(SeriesStep {
        factor: Some(factor),
        ..step(id, SeriesOp::ScaleSeries, input)
    })
}

fn call(id: &str, function: FunctionKey, arguments: &[&str]) -> SeriesNode {
    SeriesNode::Call(SeriesCall {
        id: id.into(),
        function,
        arguments: arguments.iter().map(|name| (*name).into()).collect(),
    })
}

fn definition(
    key: FunctionKey,
    arguments: Vec<FormalArgument>,
    body: Vec<SeriesNode>,
    output: &str,
    output_unit: Unit,
) -> FunctionDefinition {
    FunctionDefinition {
        key,
        arguments,
        body,
        output: output.into(),
        output_unit,
    }
}

fn request(nodes: Vec<SeriesNode>, result_steps: &[&str]) -> NamedComposition {
    NamedComposition {
        nodes,
        result_steps: result_steps.iter().map(|name| (*name).into()).collect(),
    }
}

fn reject<T>(result: Result<T, String>, code: &str) {
    let error = result.err().expect("expected rejection");
    assert!(error.contains(code), "expected {code}, got {error}");
}

#[test]
fn typed_snapshot_round_trips_in_key_order_and_revalidates_lexical_scope() {
    let alpha = definition(
        key("alpha", 1),
        vec![argument("value", Unit::Price)],
        vec![scale("scaled", "value", 2.0)],
        "scaled",
        Unit::Price,
    );
    let zeta = definition(
        key("zeta", 2),
        vec![argument("value", Unit::Price)],
        vec![call("nested", key("alpha", 1), &["value"])],
        "nested",
        Unit::Price,
    );
    let snapshot = FunctionSnapshot::new(vec![zeta.clone(), alpha.clone()]).unwrap();
    let mut wire = serde_json::to_value(snapshot).unwrap();
    assert_eq!(wire, serde_json::json!([alpha, zeta]));
    let one_definition = FunctionSnapshot::new(vec![alpha]).unwrap();
    assert_eq!(
        serde_json::to_string(&one_definition).unwrap(),
        concat!(
            r#"[{"key":{"name":"alpha","revision":1},"arguments":[{"name":"value","unit":"price"}],"#,
            r#""body":[{"type":"step","id":"scaled","op":"scale_series","input":"value","factor":2.0}],"#,
            r#""output":"scaled","output_unit":"price"}]"#,
        )
    );
    assert_eq!(wire[0]["body"][0]["type"], "step");
    assert_eq!(wire[1]["body"][0]["type"], "call");
    let reopened: FunctionSnapshot = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(reopened.get(&key("zeta", 2)), Some(&zeta));
    wire[1]["body"][0]["arguments"][0] = serde_json::json!("undeclared");
    assert!(serde_json::from_value::<FunctionSnapshot>(wire).is_err());
}

#[test]
fn nested_calls_match_flat_batch_and_stream_on_all_closed_candles() {
    let mean = SeriesStep {
        period: Some(3),
        ..step("mean", SeriesOp::RollingMean, "value")
    };
    let gate = SeriesStep {
        threshold: Some(11.0),
        ..step("gate", SeriesOp::GreaterThan, "mean")
    };
    let select = SeriesStep {
        other: Some("no".into()),
        when: Some("condition".into()),
        ..step("selected", SeriesOp::IfElse, "yes")
    };
    let choose = definition(
        key("choose", 1),
        vec![
            argument("yes", Unit::Price),
            argument("no", Unit::Price),
            argument("condition", Unit::Boolean),
        ],
        vec![SeriesNode::Step(select.clone())],
        "selected",
        Unit::Price,
    );
    let smooth = definition(
        key("smooth", 1),
        vec![argument("value", Unit::Price)],
        vec![
            SeriesNode::Step(mean.clone()),
            SeriesNode::Step(gate.clone()),
            call("selected", choose.key.clone(), &["mean", "value", "gate"]),
        ],
        "selected",
        Unit::Price,
    );
    let nested = || {
        request(
            vec![call("signal", smooth.key.clone(), &["close"])],
            &["signal"],
        )
    };
    let closes = [9.0, 12.0, 12.0, 15.0, f64::NAN, 9.0, 8.0, 7.0];
    let total = closes.len() as u64;
    let snapshot = FunctionSnapshot::new(vec![choose.clone(), smooth.clone()]).unwrap();
    let compiled = compile_named_composition(nested(), &snapshot, total).unwrap();
    let reordered = FunctionSnapshot::new(vec![smooth.clone(), choose]).unwrap();
    let repeated = compile_named_composition(nested(), &reordered, total).unwrap();
    assert_eq!(compiled.checked(), repeated.checked());
    assert_eq!(compiled.projections(), repeated.projections());
    assert_eq!(compiled.projections()["signal"], "signal");
    assert_eq!(compiled.checked().steps().len(), 3);

    let flat = CheckedComposition::compile(
        CompositionRequest {
            version: COMPOSITION_VERSION.into(),
            steps: vec![
                SeriesStep {
                    input: "close".into(),
                    ..mean
                },
                gate,
                SeriesStep {
                    id: "signal".into(),
                    input: "mean".into(),
                    other: Some("close".into()),
                    when: Some("gate".into()),
                    ..select
                },
            ],
            result_steps: vec!["signal".into()],
        },
        total,
    )
    .unwrap();
    let mut expanded_stream = CausalGraphStream::new(compiled.checked()).unwrap();
    let mut flat_stream = CausalGraphStream::new(&flat).unwrap();
    for (index, close) in closes.iter().copied().enumerate() {
        let bar = ClosedBar {
            timestamp_ms: (index as i64 + 1) * 60_000,
            close: Some(close),
            ..ClosedBar::default()
        };
        let expected = flat.evaluate_at(&closes, index);
        assert_eq!(compiled.checked().evaluate_at(&closes, index), expected);
        assert_eq!(expanded_stream.on_closed_bar(bar).unwrap(), expected);
        assert_eq!(flat_stream.on_closed_bar(bar).unwrap(), expected);
        if index < 2 {
            assert_eq!(expected["signal"], (None, Unit::Price));
        }
        if index == 3 {
            assert_eq!(expected["signal"], (Some(13.0), Unit::Price));
        }
    }
}

#[test]
fn immutable_snapshot_resolves_only_the_exact_revision() {
    let revision = |number, factor| {
        definition(
            key("scale", number),
            vec![argument("value", Unit::Price)],
            vec![scale("scaled", "value", factor)],
            "scaled",
            Unit::Price,
        )
    };
    let v1 = revision(1, 2.0);
    let wrapper = definition(
        key("wrapper", 1),
        vec![argument("value", Unit::Price)],
        vec![call("pinned", key("scale", 1), &["value"])],
        "pinned",
        Unit::Price,
    );
    let before = FunctionSnapshot::new(vec![v1.clone(), wrapper.clone()]).unwrap();
    let v2 = revision(2, 3.0);
    let after = FunctionSnapshot::new(vec![v2, wrapper, v1]).unwrap();
    let single = || request(vec![call("old", key("wrapper", 1), &["close"])], &["old"]);
    let first = compile_named_composition(single(), &before, 1).unwrap();
    let same_version = compile_named_composition(single(), &after, 1).unwrap();
    assert_eq!(first.checked(), same_version.checked());
    let both = compile_named_composition(
        request(
            vec![
                call("old", key("scale", 1), &["close"]),
                call("new", key("scale", 2), &["close"]),
            ],
            &["old", "new"],
        ),
        &after,
        1,
    )
    .unwrap();
    let values = both.checked().evaluate(&[10.0]);
    assert_eq!(values["old"], (Some(20.0), Unit::Price));
    assert_eq!(values["new"], (Some(30.0), Unit::Price));
    reject(
        compile_named_composition(
            request(
                vec![call("missing", key("scale", 3), &["close"])],
                &["missing"],
            ),
            &after,
            1,
        ),
        "MISSING_EXACT_VERSION",
    );
    reject(
        FunctionSnapshot::new(vec![revision(1, 2.0), revision(1, 9.0)]),
        "DUPLICATE_KEY",
    );
}

#[test]
fn every_formal_and_return_is_checked_including_unused_and_no_op_aliases() {
    let alias = |unit| {
        definition(
            key("alias", 1),
            vec![
                argument("value", Unit::Price),
                argument("unused", Unit::NativeVolume),
            ],
            vec![],
            "value",
            unit,
        )
    };
    let invoked = |second: &str| {
        request(
            vec![
                scale("seed", "close", 2.0),
                call("alias", key("alias", 1), &["seed", second]),
            ],
            &["seed", "alias"],
        )
    };
    let snapshot = FunctionSnapshot::new(vec![alias(Unit::Price)]).unwrap();
    let valid = compile_named_composition(invoked("volume"), &snapshot, 1).unwrap();
    assert_eq!(valid.checked().steps().len(), 1);
    assert_eq!(valid.projections()["alias"], "seed");
    assert_eq!(valid.projections()["seed"], "seed");
    let source_alias = compile_named_composition(
        request(
            vec![
                call("alias", key("alias", 1), &["close", "volume"]),
                scale("out", "alias", 2.0),
            ],
            &["out"],
        ),
        &snapshot,
        1,
    )
    .unwrap();
    assert_eq!(source_alias.checked().steps().len(), 1);
    assert_eq!(source_alias.checked().steps()[0].step.input, "close");
    assert_eq!(source_alias.checked().evaluate(&[3.0])["out"].0, Some(6.0));
    reject(
        compile_named_composition(invoked("close"), &snapshot, 1),
        "UNIT_MISMATCH",
    );
    reject(
        compile_named_composition(
            invoked("volume"),
            &FunctionSnapshot::new(vec![alias(Unit::Ratio)]).unwrap(),
            1,
        ),
        "UNIT_MISMATCH",
    );
    reject(
        compile_named_composition(
            request(
                vec![
                    call("alias", key("alias", 1), &["funding_rate", "volume"]),
                    scale("seed", "close", 1.0),
                ],
                &["seed"],
            ),
            &snapshot,
            1,
        ),
        "UNIT_MISMATCH",
    );

    let wrong = definition(
        key("wrong", 1),
        vec![argument("value", Unit::Price)],
        vec![scale("scaled", "value", 2.0)],
        "scaled",
        Unit::Ratio,
    );
    let wrong_snapshot = FunctionSnapshot::new(vec![wrong]).unwrap();
    reject(
        compile_named_composition(
            request(
                vec![
                    call("dead", key("wrong", 1), &["close"]),
                    scale("seed", "close", 1.0),
                ],
                &["seed"],
            ),
            &wrong_snapshot,
            1,
        ),
        "UNIT_MISMATCH",
    );
}

#[test]
fn identifier_hygiene_prevents_capture_and_generated_name_collisions() {
    let two_steps = |input: &str| {
        definition(
            key("twice", 1),
            vec![argument("value", Unit::Price)],
            vec![
                scale("internal", input, 2.0),
                scale("result", "internal", 2.0),
            ],
            "result",
            Unit::Price,
        )
    };
    for capture in ["close", "outer", "result"] {
        reject(
            FunctionSnapshot::new(vec![two_steps(capture)]),
            "INVALID_REFERENCE",
        );
    }
    for (other, when) in [
        (Some("close".into()), None),
        (None, Some("outer_gate".into())),
    ] {
        let captured = definition(
            key("captured", 1),
            vec![argument("value", Unit::Price)],
            vec![SeriesNode::Step(SeriesStep {
                other,
                when,
                ..step("result", SeriesOp::IfElse, "value")
            })],
            "result",
            Unit::Price,
        );
        reject(FunctionSnapshot::new(vec![captured]), "INVALID_REFERENCE");
    }
    let duplicate = definition(
        key("duplicate", 1),
        vec![argument("value", Unit::Price)],
        vec![scale("value", "value", 1.0)],
        "value",
        Unit::Price,
    );
    reject(FunctionSnapshot::new(vec![duplicate]), "DUPLICATE_NAME");

    let snapshot = FunctionSnapshot::new(vec![two_steps("value")]).unwrap();
    let base = compile_named_composition(
        request(vec![call("out", key("twice", 1), &["close"])], &["out"]),
        &snapshot,
        1,
    )
    .unwrap();
    let generated = base.checked().steps()[0].step.id.clone();
    let collide = compile_named_composition(
        request(
            vec![
                call("out", key("twice", 1), &["close"]),
                scale(&generated, "close", 7.0),
                call("again", key("twice", 1), &["out"]),
            ],
            &["out", &generated, "again"],
        ),
        &snapshot,
        1,
    )
    .unwrap();
    assert_ne!(collide.checked().steps()[0].step.id, generated);
    let values = collide.checked().evaluate(&[3.0]);
    assert_eq!(values["out"].0, Some(12.0));
    assert_eq!(values[&generated].0, Some(21.0));
    assert_eq!(values["again"].0, Some(48.0));
    reject(
        compile_named_composition(
            request(
                vec![
                    scale("duplicate", "close", 1.0),
                    call("duplicate", key("twice", 1), &["close"]),
                ],
                &["duplicate"],
            ),
            &snapshot,
            1,
        ),
        "DUPLICATE_NAME",
    );
    reject(
        compile_named_composition(
            request(
                vec![
                    call("first", key("twice", 1), &["later"]),
                    scale("later", "close", 1.0),
                ],
                &["first"],
            ),
            &snapshot,
            1,
        ),
        "UNKNOWN_OR_FORWARD_REFERENCE",
    );
}

#[test]
fn direct_and_indirect_cycles_are_rejected() {
    let invoking = |name, next| {
        definition(
            key(name, 1),
            vec![argument("value", Unit::Price)],
            vec![call("result", key(next, 1), &["value"])],
            "result",
            Unit::Price,
        )
    };
    for definitions in [
        vec![invoking("a", "a")],
        vec![invoking("a", "b"), invoking("b", "a")],
    ] {
        let result = FunctionSnapshot::new(definitions).and_then(|snapshot| {
            compile_named_composition(
                request(vec![call("out", key("a", 1), &["close"])], &["out"]),
                &snapshot,
                1,
            )
        });
        reject(result, "CYCLE");
    }
}

#[test]
fn definition_depth_call_and_expanded_step_limits_are_independent() {
    let alias_level = |level: usize, calls: usize| {
        let body = if level == 0 {
            vec![]
        } else {
            (0..calls)
                .map(|i| call(&format!("part_{i}"), key("alias", level as u32), &["value"]))
                .collect()
        };
        definition(
            key("alias", level as u32 + 1),
            vec![argument("value", Unit::Price)],
            body,
            if level == 0 { "value" } else { "part_0" },
            Unit::Price,
        )
    };
    reject(
        FunctionSnapshot::new((0..33).map(|i| alias_level(i, 1)).collect()),
        "DEFINITION_LIMIT",
    );
    for (levels, calls, error) in [(9, 1, "CALL_DEPTH_LIMIT"), (7, 2, "CALL_LIMIT")] {
        let snapshot =
            FunctionSnapshot::new((0..levels).map(|i| alias_level(i, calls)).collect()).unwrap();
        reject(
            compile_named_composition(
                request(
                    vec![
                        scale("seed", "close", 1.0),
                        call("out", key("alias", levels as u32), &["seed"]),
                    ],
                    &["out"],
                ),
                &snapshot,
                1,
            ),
            error,
        );
    }

    let wide = definition(
        key("wide", 1),
        vec![argument("value", Unit::Price)],
        (0..11)
            .map(|i| scale(&format!("part_{i}"), "value", 1.0))
            .collect(),
        "part_10",
        Unit::Price,
    );
    let snapshot = FunctionSnapshot::new(vec![wide]).unwrap();
    reject(
        compile_named_composition(
            request(
                vec![
                    call("a", key("wide", 1), &["close"]),
                    call("b", key("wide", 1), &["close"]),
                    call("c", key("wide", 1), &["close"]),
                ],
                &["c"],
            ),
            &snapshot,
            1,
        ),
        "EXPANDED_STEP_LIMIT",
    );
}

#[test]
fn compiler_work_and_outcome_causality_apply_after_expansion() {
    let quantile = definition(
        key("quantile", 1),
        vec![argument("value", Unit::Price)],
        vec![SeriesNode::Step(SeriesStep {
            period: Some(1000),
            quantile_bps: Some(5000),
            ..step("median", SeriesOp::RollingQuantile, "value")
        })],
        "median",
        Unit::Price,
    );
    let snapshot = FunctionSnapshot::new(vec![quantile]).unwrap();
    let expensive = || request(vec![call("out", key("quantile", 1), &["close"])], &["out"]);
    compile_named_composition(expensive(), &snapshot, 64_000).unwrap();
    reject(
        compile_named_composition(expensive(), &snapshot, 64_001),
        "WORK_LIMIT",
    );

    let snapshot = FunctionSnapshot::new(vec![definition(
        key("label", 1),
        vec![
            argument("price", Unit::Price),
            argument("event", Unit::Event),
        ],
        vec![SeriesNode::Step(SeriesStep {
            period: Some(1),
            when: Some("event".into()),
            ..step("label", SeriesOp::ForwardReturnLabel, "price")
        })],
        "label",
        Unit::OutcomeRatio,
    )])
    .unwrap();
    let outcome = vec![
        SeriesNode::Step(SeriesStep {
            threshold: Some(1.0),
            ..step("gate", SeriesOp::GreaterThan, "close")
        }),
        SeriesNode::Step(step("event", SeriesOp::RisingEdge, "gate")),
        call("outcome", key("label", 1), &["close", "event"]),
    ];
    let compiled =
        compile_named_composition(request(outcome.clone(), &["outcome"]), &snapshot, 4).unwrap();
    assert_eq!(
        compiled.checked().steps().last().unwrap().unit,
        Unit::OutcomeRatio
    );
    assert!(CausalGraphStream::new(compiled.checked()).is_err());
    let mut leaked = outcome;
    leaked.push(SeriesNode::Step(SeriesStep {
        period: Some(1),
        ..step("leaked", SeriesOp::Lag, "outcome")
    }));
    reject(
        compile_named_composition(request(leaked, &["leaked"]), &snapshot, 4),
        "UNIT_MISMATCH",
    );
}
