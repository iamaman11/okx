//! Immutable wire oracles for the typed Portfolio projection. These fixtures
//! deliberately describe the pre-DTO JSON contract, not the new Rust structs.
use super::*;
use serde_json::json;

fn empty_nav(scope: &str, coverage: &str) -> okx_trade_execution::NavWindow {
    okx_trade_execution::NavWindow {
        scope_id: scope.into(),
        currency: "USD".into(),
        opening_equity: None,
        current_equity: None,
        flows: None,
        pnl: None,
        opening_as_of: None,
        current_as_of: None,
        coverage: coverage.into(),
    }
}

#[test]
fn cursor_serialization_preserves_legacy_bytes_and_optional_snapshot() {
    let cursor = Cursor {
        query: "request-hash".into(),
        time: 42,
        account: "okx:real:a".into(),
        id: "receipt-b".into(),
        snapshot: None,
    };
    let legacy =
        b"{\"query\":\"request-hash\",\"time\":42,\"account\":\"okx:real:a\",\"id\":\"receipt-b\"}";
    assert_eq!(serde_json::to_vec(&cursor).unwrap(), legacy.to_vec());
    let token = URL_SAFE_NO_PAD.encode(legacy);
    assert_eq!(
        serde_json::from_slice::<Cursor>(&URL_SAFE_NO_PAD.decode(token).unwrap())
            .unwrap()
            .snapshot,
        None
    );

    let with_snapshot = Cursor {
        snapshot: Some("sha-256".into()),
        ..cursor
    };
    let legacy =
        b"{\"query\":\"request-hash\",\"time\":42,\"account\":\"okx:real:a\",\"id\":\"receipt-b\",\"snapshot\":\"sha-256\"}";
    assert_eq!(serde_json::to_vec(&with_snapshot).unwrap(), legacy.to_vec());
}

#[test]
fn manual_nav_wire_is_exact_with_null_ranges_and_no_capital_duplication() {
    let row = nav_projection(
        "okx:real:a",
        "Visible A",
        empty_nav("strategy:manual", "NOT_APPLICABLE"),
        2,
        10,
        1,
    );
    let wire = to_wire_value(&row).unwrap();
    let legacy = json!({
        "kind": "nav",
        "account": "okx:real:a",
        "account_name": "Visible A",
        "pnl_interpretation": "equity_change_less_external_flows_includes_valuation_fx_not_necessarily_realized_trade_pnl",
        "requested_range": {"start_ms": 2, "end_ms": 10},
        "covered_range": {"start_ms": null, "end_ms": null},
        "t0": 1,
        "coverage_reason": "MANUAL_USES_ACCOUNT_CAPITAL",
        "capital_scope": "account",
        "additive_with_account_nav": false,
        "as_of_ms": null,
        "window": {
            "scope_id": "strategy:manual",
            "currency": "USD",
            "opening_equity": null,
            "current_equity": null,
            "flows": null,
            "pnl": null,
            "opening_as_of": null,
            "current_as_of": null,
            "coverage": "NOT_APPLICABLE"
        }
    });
    assert_eq!(wire, legacy);
    // Hashes and bounded page-size accounting operate on the canonical Value
    // encoding; struct declaration order must not affect those bytes.
    assert_eq!(
        serde_json::to_vec(&wire).unwrap(),
        serde_json::to_vec(&legacy).unwrap()
    );
}

#[test]
fn strategy_nav_unknown_capital_remains_partial_not_zero() {
    let strategy = to_wire_value(&nav_projection(
        "okx:demo:b",
        "B",
        empty_nav("strategy:ema", "PARTIAL"),
        1,
        50,
        1,
    ))
    .unwrap();
    assert_eq!(strategy["capital_scope"], "strategy");
    assert_eq!(
        strategy["coverage_reason"],
        "STRATEGY_CAPITAL_PROVENANCE_MISSING"
    );
    assert!(strategy["window"]["opening_equity"].is_null());
    assert!(strategy["window"]["pnl"].is_null());
    let invalid = to_wire_value(&nav_projection(
        "okx:real:a",
        "A",
        empty_nav("account", "UNKNOWN"),
        1,
        50,
        1,
    ))
    .unwrap();
    assert_eq!(invalid["coverage_reason"], "NAV_COVERAGE_INVALID");
    assert_eq!(invalid["capital_scope"], "account");
}

#[test]
fn summary_snapshot_matches_typed_v2_sha256_and_null_sources() {
    // Independently computed from the v2 typed preimage:
    // [domain, query, rows in declaration order, nullable source tuples, budget_ok].
    // Changing row order, omitting a null or changing the domain invalidates
    // a live page cursor. No durable financial identity uses this hash.
    let rows = vec![SummaryRow::Component(ComponentRow {
        kind: "component",
        environment: "real".into(),
        currency: "USD".into(),
        component: "FEE".into(),
        amount: "-1".into(),
    })];
    let readiness = vec![
        ReadinessRow::Ready {
            account: "okx:real:a".into(),
            account_name: "A".into(),
            t0: 1,
            financial_risk: FinancialRisk {
                daily_loss_usd: Decimal::ZERO,
                drawdown_ratio: Decimal::ZERO,
                nav_complete: true,
                source_as_of: 1,
            },
        },
        ReadinessRow::Missing {
            account_requested: "missing".into(),
            quality: "unavailable",
            reason: "ACCOUNT_UNAVAILABLE",
            financial_risk: (),
        },
    ];
    let legacy_rows = json!([{
        "kind": "component", "environment": "real", "currency": "USD",
        "component": "FEE", "amount": "-1"
    }]);
    assert_eq!(to_wire_value(&rows).unwrap(), legacy_rows);
    assert_eq!(
        serde_json::to_vec(&to_wire_value(&rows[0]).unwrap())
            .unwrap()
            .len(),
        90
    );
    let snapshot = summary_snapshot("q", &rows, &readiness, true).unwrap();
    assert_eq!(
        snapshot,
        "bb592a6a74526569ab3edbd4a3afbf142fb1c76b59a4b03db95fa2eb7d7f6bd4"
    );
    let legacy_cursor = Cursor {
        query: "q".into(),
        time: 1,
        account: "summary".into(),
        id: "component|real|USD|FEE".into(),
        snapshot: Some(
            "f95ae506221f90d9f57cd9dfbc91a4b93fa68fa31faf185e394acec4b3e85ec4".into(),
        ),
    };
    assert_eq!(
        require_cursor_snapshot(Some(&legacy_cursor), &snapshot),
        Err("CURSOR_SNAPSHOT_CHANGED".into())
    );

    let missing_wire = to_wire_value(&readiness[1]).unwrap();
    assert_eq!(
        missing_wire,
        json!({
            "account_requested":"missing", "quality":"unavailable",
            "reason":"ACCOUNT_UNAVAILABLE", "financial_risk":null
        })
    );
    assert!(missing_wire.get("account").is_none());
    assert!(missing_wire.get("account_name").is_none());
    let ready_wire = to_wire_value(&readiness[0]).unwrap();
    assert!(ready_wire.get("reason").is_none());
    assert!(ready_wire.get("quality").is_none());
    assert_eq!(ready_wire["financial_risk"]["nav_complete"], true);
    assert_ne!(
        summary_snapshot("q", &rows, &readiness, false).unwrap(),
        summary_snapshot("q", &rows, &readiness, true).unwrap()
    );
}

#[test]
fn summary_keys_preserve_environment_and_unattributed_instance_boundaries() {
    let row = |environment: &str| {
        SummaryRow::Component(ComponentRow {
            kind: "component",
            environment: environment.into(),
            currency: "USD".into(),
            component: "FEE".into(),
            amount: "-1".into(),
        })
    };
    assert_eq!(row("real").cursor_key(), "component|real|USD|FEE");
    assert_eq!(row("demo").cursor_key(), "component|demo|USD|FEE");
    assert_ne!(row("real").cursor_key(), row("demo").cursor_key());
    let unattributed = SummaryRow::AccountComponent(AccountComponentRow {
        kind: "account_component",
        account_name: None,
        account: "okx:real:a".into(),
        environment: "real".into(),
        strategy_instance: None,
        currency: "USD".into(),
        component: "FEE".into(),
        amount: "-1".into(),
        view: "detail_of_environment_component",
        additive_with_rollup: false,
    });
    assert_eq!(
        unattributed.cursor_key(),
        "account_component|okx:real:a|real||USD|FEE"
    );
    let wire = to_wire_value(&unattributed).unwrap();
    assert_eq!(
        wire,
        json!({
            "kind":"account_component", "account_name":null,
            "account":"okx:real:a", "environment":"real",
            "strategy_instance":null, "currency":"USD", "component":"FEE",
            "amount":"-1", "view":"detail_of_environment_component",
            "additive_with_rollup":false
        })
    );
}

#[test]
fn history_nullable_instance_and_unicode_byte_budget_are_wire_stable() {
    let row = HistoryRow {
        time: 9,
        account: "okx:real:a".into(),
        account_name: "Тест".into(),
        component: "FEE".into(),
        amount: "-1".into(),
        currency: "USD".into(),
        strategy_instance: None,
        reference: "receipt".into(),
    };
    let wire = to_wire_value(&row).unwrap();
    assert_eq!(
        wire,
        json!({
            "time":9,"account":"okx:real:a","account_name":"Тест",
            "component":"FEE","amount":"-1","currency":"USD",
            "strategy_instance":null,"reference":"receipt"
        })
    );
    let encoded = serde_json::to_vec(&wire).unwrap();
    let decoded = String::from_utf8(encoded.clone()).unwrap();
    assert!(
        encoded.len() > decoded.chars().count(),
        "byte budget must count UTF-8 bytes"
    );
    assert_eq!(wire["strategy_instance"], Value::Null);
}

#[test]
fn diagnostics_cap_is_four_with_missing_accounts_before_nav_and_budget() {
    let readiness = (0..5)
        .map(|index| ReadinessRow::Missing {
            account_requested: format!("missing-{index}"),
            quality: "unavailable",
            reason: "ACCOUNT_UNAVAILABLE",
            financial_risk: (),
        })
        .collect::<Vec<_>>();
    let nav = vec![nav_projection(
        "okx:real:known",
        "Known",
        empty_nav("account", "PARTIAL"),
        1,
        50,
        1,
    )];
    let diagnostics = summary_diagnostics(&readiness, &nav, Some(&"BUDGET_TIMEOUT".into()));
    assert_eq!(diagnostics.len(), 4);
    for (index, row) in diagnostics.iter().enumerate() {
        let wire = to_wire_value(row).unwrap();
        assert_eq!(wire["account_requested"], format!("missing-{index}"));
        assert_eq!(wire["reason"], "ACCOUNT_UNAVAILABLE");
        assert!(wire["financial_risk"].is_null());
        assert!(wire.get("account").is_none());
    }
    assert!(!summary_is_complete(&readiness, &nav, true, true));
}

#[test]
fn budget_unavailability_is_one_explicit_diagnostic() {
    let diagnostics = summary_diagnostics(&[], &[], Some(&"BUDGET_TIMEOUT".into()));
    assert_eq!(
        to_wire_value(&diagnostics).unwrap(),
        json!([{"central_budget":"UNAVAILABLE"}])
    );
}
