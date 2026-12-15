#[test]
fn e1_fee_source_must_be_current_exact_and_content_bound() {
    let stamp = "2026-10-30T00:00:00Z";
    let now_ms = jiff::Timestamp::from_str(stamp).unwrap().as_millisecond();
    let input = okx_observation::FeeScheduleInput {
        instrument_id: "BTC-USDT-SWAP".into(),
        reference_generation: "ref_generation".into(),
        source_received_at: stamp.into(),
        exchange_timestamp_ms: now_ms.to_string(),
        level: "Lv1".into(),
        maker_rate: "-0.0002".into(),
        taker_rate: "0.0005".into(),
        exact_for_instrument: true,
    };
    let fee = okx_observation::FeeScheduleSnapshot::from_input(input).unwrap();
    assert_eq!(
        verified_entry_fee_rate(&fee, "BTC-USDT-SWAP", "ref_generation", now_ms,),
        Ok(d("0.0005"))
    );
    assert_eq!(
        verified_entry_fee_rate(&fee, "ETH-USDT-SWAP", "ref_generation", now_ms,),
        Err("ENTRY_FEE_SOURCE_SCOPE_MISMATCH".into())
    );
    assert_eq!(
        verified_entry_fee_rate(&fee, "BTC-USDT-SWAP", "foreign_generation", now_ms,),
        Err("ENTRY_FEE_SOURCE_SCOPE_MISMATCH".into())
    );
    assert_eq!(
        verified_entry_fee_rate(
            &fee,
            "BTC-USDT-SWAP",
            "ref_generation",
            now_ms + crate::config::ACCOUNT_MAX_AGE_MS + 1,
        ),
        Err("ENTRY_FEE_SOURCE_STALE".into())
    );
    let mut changed = fee.clone();
    changed.taker_rate = "0.0001".into();
    assert_eq!(
        verified_entry_fee_rate(&changed, "BTC-USDT-SWAP", "ref_generation", now_ms,),
        Err("ENTRY_FEE_GENERATION_INVALID".into())
    );
    changed = fee.clone();
    changed.exchange_timestamp_ms = (now_ms + 1).to_string();
    assert_eq!(
        verified_entry_fee_rate(&changed, "BTC-USDT-SWAP", "ref_generation", now_ms,),
        Err("ENTRY_FEE_EXCHANGE_TIME_INVALID".into())
    );
    changed = fee.clone();
    changed.exchange_timestamp_ms =
        (now_ms - crate::config::ACCOUNT_MAX_AGE_MS - 1).to_string();
    assert_eq!(
        verified_entry_fee_rate(&changed, "BTC-USDT-SWAP", "ref_generation", now_ms,),
        Err("ENTRY_FEE_EXCHANGE_TIME_STALE".into())
    );
    changed = fee.clone();
    changed.source_received_at = "invalid".into();
    assert_eq!(
        verified_entry_fee_rate(&changed, "BTC-USDT-SWAP", "ref_generation", now_ms,),
        Err("ENTRY_FEE_SOURCE_TIME_INVALID".into())
    );
}

#[test]
fn e1_known_quote_rejects_bad_fx_identity_and_stale_fee_equally() {
    let spec = okx_observation::InstrumentSpec {
        instrument_id: "BTC-USDT-SWAP".into(),
        instrument_type: okx_observation::InstrumentType::Swap,
        instrument_family: None,
        underlying: None,
        state: "live".into(),
        rule_type: None,
        funding_requirement: okx_observation::FundingRequirement::Unknown,
        base_currency: Some("BTC".into()),
        quote_currency: Some("USDT".into()),
        settle_currency: Some("USDT".into()),
        tick_size: "0.1".into(),
        lot_size: "0.01".into(),
        min_size: "0.01".into(),
        max_limit_size: Some("10".into()),
        max_market_size: None,
        max_limit_amount: None,
        max_market_amount: None,
        max_stop_size: None,
        contract_type: Some("linear".into()),
        contract_value: Some("0.01".into()),
        contract_value_currency: Some("BTC".into()),
        fee_group_id: None,
        max_leverage: None,
        list_time_ms: None,
        expiry_time_ms: None,
        initial_price_limit_pct: None,
        floating_price_limit_pct: None,
        maximum_price_limit_pct: None,
        upcoming_rule_changes: Vec::new(),
    };
    let rules = okx_observation::InstrumentRulesSnapshot {
        reference_generation: "reference-1".into(),
        source_received_at: "2026-10-30T00:00:00Z".into(),
        instrument: spec,
    };
    let stamp = "2026-10-30T00:00:00Z";
    let t = jiff::Timestamp::from_str(stamp).unwrap().as_millisecond();
    let fees =
        okx_observation::FeeScheduleSnapshot::from_input(okx_observation::FeeScheduleInput {
            instrument_id: "BTC-USDT-SWAP".into(),
            reference_generation: "reference-1".into(),
            source_received_at: stamp.into(),
            exchange_timestamp_ms: t.to_string(),
            level: "Lv1".into(),
            maker_rate: "-0.0002".into(),
            taker_rate: "0.0005".into(),
            exact_for_instrument: true,
        })
        .unwrap();
    let plan = IntentPlan {
        contract_value: dec("0.01").unwrap(),
        quantity: dec("0.02").unwrap(),
        limit_price: dec("50000.1").unwrap(),
        ..Default::default()
    };
    let fx = UsdConversion {
        usd_per_usdt: "1".into(),
        source_digest: "a".repeat(64),
        observed_at_ms: t as u64,
    };
    let verified = || {
        verified_known_entry_quote(&plan, "BTC-USDT-SWAP", &rules, &fees, &fx, "uid", "uid", t)
    };
    let (known, fee) = verified().unwrap();
    assert_eq!(fee, dec("0.0005").unwrap());
    assert_eq!(known.fee_usdt, dec("0.005001").unwrap());
    assert_eq!(known.total_usdt, dec("10.005021").unwrap());
    // Exercise the same production source classifier as live preview/execute.
    // No public MCP-provided Verified evidence or test-only RiskBook grant.
    let at = jiff::Timestamp::now();
    let mut live_fees = fees.clone();
    live_fees.source_received_at = at.to_string();
    live_fees.exchange_timestamp_ms = at.as_millisecond().to_string();
    let config: okx_api::AccountConfig = serde_json::from_value(serde_json::json!({
        "acctLv":"2", "posMode":"long_short_mode", "uid":"real-fixture-uid",
        "type":"0", "autoLoan":false
    }))
    .unwrap();
    let snap: okx_observation::AccountSnapshot = serde_json::from_value(serde_json::json!({
        "schema":"okx.account-snapshot/v1",
        "source":"fixture-authenticated-account",
        "source_received_at":at.to_string(),
        "account_generation":"authenticated-generation",
        "quality_reason":"test-native-source",
        "private_ws_connected":true,
        "account_level":"2",
        "position_mode":"long_short_mode",
        "account_type":"0",
        "account_uid_fingerprint":okx_api::account_uid_fingerprint("real-fixture-uid"),
        "api_key_permissions":["trade"],
        "balance":{
            "total_equity_usd":"100",
            "details":[{
                "currency":"USDT","equity":"100","equity_usd":"100",
                "available_equity":"100","available_balance":"100",
                "liabilities":"0"
            }]
        },
        "positions":[],"pending_orders":[]
    }))
    .unwrap();
    let mut open_plan = plan.clone();
    open_plan.side = "buy".into();
    open_plan.position_side = "long".into();
    let source_fx = UsdConversion {
        usd_per_usdt: "1".into(),
        source_digest: "a".repeat(64),
        observed_at_ms: t as u64,
    };
    let applicant =
        EntryCostProof::source_valued_candidate(known.clone(), &source_fx, t + 1).unwrap();
    let assessed = applicant
        .clone()
        .attest_linear_usdt_sources(
            &open_plan,
            "limit",
            "BTC-USDT-SWAP",
            &rules,
            &live_fees,
            &config,
            &snap,
            dec("2").unwrap(),
        )
        .unwrap();
    assert_eq!(assessed.proven_upper_usd().unwrap(), Some(known.total_usd));
    assert_eq!(assessed.missing_reasons(), Vec::<&'static str>::new());
    let fok = applicant
        .clone()
        .attest_linear_usdt_sources(
            &open_plan,
            "fok",
            "BTC-USDT-SWAP",
            &rules,
            &live_fees,
            &config,
            &snap,
            dec("2").unwrap(),
        )
        .unwrap();
    assert_eq!(fok.proven_upper_usd().unwrap(), Some(known.total_usd));
    let short = IntentPlan {
        side: "sell".into(),
        position_side: "short".into(),
        ..open_plan.clone()
    };
    assert_eq!(
        applicant
            .clone()
            .attest_linear_usdt_sources(
                &short,
                "fok",
                "BTC-USDT-SWAP",
                &rules,
                &live_fees,
                &config,
                &snap,
                dec("2").unwrap(),
            )
            .unwrap_err(),
        "ENTRY_SELL_PRICE_UPPER_UNPROVEN"
    );
    let mut maker_rules = rules.clone();
    maker_rules.instrument.rule_type = Some("normal".into());
    maker_rules.instrument.instrument_family = Some("BTC-USDT".into());
    maker_rules.instrument.underlying = Some("BTC-USDT".into());
    let maker_short = applicant
        .clone()
        .attest_linear_usdt_sources(
            &short,
            "post_only",
            "BTC-USDT-SWAP",
            &maker_rules,
            &live_fees,
            &config,
            &snap,
            dec("2").unwrap(),
        )
        .unwrap();
    assert_eq!(
        maker_short.proven_upper_usd().unwrap(),
        Some(known.total_usd)
    );
    assert_ne!(maker_short, assessed);
    // Missing ordinary-contract evidence must not authorize the same sell.
    assert_eq!(
        applicant
            .clone()
            .attest_linear_usdt_sources(
                &short,
                "post_only",
                "BTC-USDT-SWAP",
                &rules,
                &live_fees,
                &config,
                &snap,
                dec("2").unwrap(),
            )
            .unwrap_err(),
        "ENTRY_SELL_PRICE_UPPER_UNPROVEN"
    );
    // r4 extension gate: the *production* source assessor, not a
    // ticker-specific quote helper, accepts two authenticated linear
    // models with different ctVal, lot, minimum and tick metadata.
    let mut first_rules = rules.clone();
    first_rules.source_received_at = at.to_string();
    let current_fx = UsdConversion {
        usd_per_usdt: "1".into(),
        source_digest: "a".repeat(64),
        observed_at_ms: at.as_millisecond() as u64,
    };
    let uid = snap.account_uid_fingerprint.clone();
    let (first_cost, _) = assess_order(
        &open_plan,
        EntryAssessmentSources {
            instrument: "BTC-USDT-SWAP",
            order_type: "limit",
            rules: &first_rules,
            fees: &live_fees,
            account: &config,
            snapshot: &snap,
            conversion: &current_fx,
            leverage: d("2"),
            verified_uid: &uid,
            observed_at_ms: at.as_millisecond(),
        },
    )
    .unwrap();
    assert_eq!(first_cost.proven_upper_usd().unwrap(), Some(d("10.005021")));
    // The same assessor, not a second entry budget, verifies a dated
    // contract using its own authenticated expiry, units and fee schedule.
    let expiry = (at.as_millisecond().div_euclid(86_400_000) + 2) * 86_400_000 + 28_800_000;
    let date = jiff::Timestamp::from_millisecond(expiry)
        .unwrap()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC);
    let dated_id = format!(
        "BTC-USDT-{:02}{:02}{:02}",
        date.year() % 100,
        date.month(),
        date.day()
    );
    let mut dated_rules = first_rules.clone();
    dated_rules.instrument.instrument_id = dated_id.clone();
    dated_rules.instrument.instrument_type = okx_observation::InstrumentType::Futures;
    dated_rules.instrument.instrument_family = Some("BTC-USDT".into());
    dated_rules.instrument.underlying = Some("BTC-USDT".into());
    dated_rules.instrument.rule_type = Some("normal".into());
    dated_rules.instrument.funding_requirement =
        okx_observation::FundingRequirement::NotApplicable;
    dated_rules.instrument.expiry_time_ms = Some(expiry.to_string());
    let dated_fees =
        okx_observation::FeeScheduleSnapshot::from_input(okx_observation::FeeScheduleInput {
            instrument_id: dated_id.clone(),
            reference_generation: "reference-1".into(),
            source_received_at: at.to_string(),
            exchange_timestamp_ms: at.as_millisecond().to_string(),
            level: "Lv1".into(),
            maker_rate: "-0.0002".into(),
            taker_rate: "0.0005".into(),
            exact_for_instrument: true,
        })
        .unwrap();
    let assess_dated = |rules: &okx_observation::InstrumentRulesSnapshot| {
        assess_order(
            &open_plan,
            EntryAssessmentSources {
                instrument: &dated_id,
                order_type: "limit",
                rules,
                fees: &dated_fees,
                account: &config,
                snapshot: &snap,
                conversion: &current_fx,
                leverage: d("2"),
                verified_uid: &uid,
                observed_at_ms: at.as_millisecond(),
            },
        )
    };
    let (dated, _) = assess_dated(&dated_rules).unwrap();
    assert_eq!(dated.proven_upper_usd().unwrap(), Some(d("10.005021")));
    let assess_dated_short = |rules: &okx_observation::InstrumentRulesSnapshot, kind| {
        assess_order(
            &short,
            EntryAssessmentSources {
                instrument: &dated_id,
                order_type: kind,
                rules,
                fees: &dated_fees,
                account: &config,
                snapshot: &snap,
                conversion: &current_fx,
                leverage: d("2"),
                verified_uid: &uid,
                observed_at_ms: at.as_millisecond(),
            },
        )
    };
    let (dated_short, _) = assess_dated_short(&dated_rules, "post_only").unwrap();
    assert_eq!(
        dated_short.proven_upper_usd().unwrap(),
        Some(d("10.005021"))
    );
    assert_ne!(dated_short, dated);
    assert_eq!(
        assess_dated_short(&dated_rules, "limit").unwrap_err(),
        "ENTRY_SELL_PRICE_UPPER_UNPROVEN"
    );
    let mut invalid = dated_rules.clone();
    invalid.instrument.expiry_time_ms = Some((expiry + 86_400_000).to_string());
    assert_eq!(
        assess_dated(&invalid).unwrap_err(),
        "ENTRY_FUTURES_EXPIRY_UNVERIFIED"
    );
    assert_eq!(
        assess_dated_short(&invalid, "post_only").unwrap_err(),
        "ENTRY_FUTURES_EXPIRY_UNVERIFIED"
    );
    invalid = dated_rules.clone();
    invalid.instrument.expiry_time_ms = None;
    assert_eq!(
        assess_dated(&invalid).unwrap_err(),
        "ENTRY_FUTURES_EXPIRY_UNVERIFIED"
    );
    invalid = dated_rules.clone();
    invalid.instrument.funding_requirement = okx_observation::FundingRequirement::Required;
    assert_eq!(
        assess_dated(&invalid).unwrap_err(),
        "ENTRY_FUTURES_LIFECYCLE_UNSUPPORTED"
    );
    invalid = dated_rules.clone();
    invalid.instrument.instrument_type = okx_observation::InstrumentType::Swap;
    assert_eq!(
        assess_dated(&invalid).unwrap_err(),
        "ENTRY_INSTRUMENT_SOURCE_CHANGED"
    );

    let mut alt_rules = first_rules.clone();
    alt_rules.instrument.instrument_id = "LTC-USDT-SWAP".into();
    alt_rules.instrument.base_currency = Some("LTC".into());
    alt_rules.instrument.contract_value_currency = Some("LTC".into());
    alt_rules.instrument.contract_value = Some("0.1".into());
    alt_rules.instrument.lot_size = "0.1".into();
    alt_rules.instrument.min_size = "0.1".into();
    alt_rules.instrument.tick_size = "0.01".into();
    let alt_fees =
        okx_observation::FeeScheduleSnapshot::from_input(okx_observation::FeeScheduleInput {
            instrument_id: "LTC-USDT-SWAP".into(),
            reference_generation: "reference-1".into(),
            source_received_at: at.to_string(),
            exchange_timestamp_ms: at.as_millisecond().to_string(),
            level: "Lv1".into(),
            maker_rate: "-0.0002".into(),
            taker_rate: "0.0005".into(),
            exact_for_instrument: true,
        })
        .unwrap();
    let alt_plan = IntentPlan {
        contract_value: d("0.1"),
        quantity: d("0.1"),
        limit_price: d("100"),
        ..open_plan.clone()
    };
    let (alt_cost, _) = assess_order(
        &alt_plan,
        EntryAssessmentSources {
            instrument: "LTC-USDT-SWAP",
            order_type: "limit",
            rules: &alt_rules,
            fees: &alt_fees,
            account: &config,
            snapshot: &snap,
            conversion: &current_fx,
            leverage: d("2"),
            verified_uid: &uid,
            observed_at_ms: at.as_millisecond(),
        },
    )
    .unwrap();
    assert_eq!(alt_cost.quote.notional_usdt, d("1"));
    assert_eq!(alt_cost.proven_upper_usd().unwrap(), Some(d("1.0005")));
    // The same ordinary maker proof must use the different contract
    // units and exact authenticated family rather than a ticker allowlist.
    let alt_short = IntentPlan {
        side: "sell".into(),
        position_side: "short".into(),
        ..alt_plan.clone()
    };
    let assess_short = |rules: &okx_observation::InstrumentRulesSnapshot| {
        assess_order(
            &alt_short,
            EntryAssessmentSources {
                instrument: "LTC-USDT-SWAP",
                order_type: "post_only",
                rules,
                fees: &alt_fees,
                account: &config,
                snapshot: &snap,
                conversion: &current_fx,
                leverage: d("2"),
                verified_uid: &uid,
                observed_at_ms: at.as_millisecond(),
            },
        )
    };
    let mut ordinary = alt_rules.clone();
    ordinary.instrument.rule_type = Some("normal".into());
    ordinary.instrument.instrument_family = Some("LTC-USDT".into());
    ordinary.instrument.underlying = Some("LTC-USDT".into());
    let (short_cost, _) = assess_short(&ordinary).unwrap();
    assert_eq!(short_cost.proven_upper_usd().unwrap(), Some(d("1.0005")));
    let mut foreign = ordinary.clone();
    foreign.instrument.instrument_family = Some("BTC-USDT".into());
    assert_eq!(
        assess_short(&foreign).unwrap_err(),
        "ENTRY_SELL_PRICE_UPPER_UNPROVEN"
    );
    foreign = ordinary.clone();
    foreign.instrument.underlying = None;
    assert_eq!(
        assess_short(&foreign).unwrap_err(),
        "ENTRY_SELL_PRICE_UPPER_UNPROVEN"
    );
    foreign = ordinary;
    foreign.instrument.rule_type = Some("pre_market".into());
    assert_eq!(
        assess_short(&foreign).unwrap_err(),
        "ENTRY_SELL_PRICE_UPPER_UNPROVEN"
    );
    assert_ne!(
        first_cost.quote.total_usdt, alt_cost.quote.total_usdt,
        "contract metadata must determine sizing and fees"
    );
    assert!(
        assess_order(
            &alt_plan,
            EntryAssessmentSources {
                instrument: "UNKNOWN-USDT-SWAP",
                order_type: "limit",
                rules: &alt_rules,
                fees: &alt_fees,
                account: &config,
                snapshot: &snap,
                conversion: &current_fx,
                leverage: d("2"),
                verified_uid: &uid,
                observed_at_ms: at.as_millisecond(),
            },
        )
        .is_err(),
        "suffix matching must never silently authorize an unknown instrument"
    );

    let mut auto = config.clone();
    auto.auto_loan = Some(true);
    assert_eq!(
        applicant
            .clone()
            .attest_linear_usdt_sources(
                &open_plan,
                "limit",
                "BTC-USDT-SWAP",
                &rules,
                &live_fees,
                &auto,
                &snap,
                dec("2").unwrap(),
            )
            .unwrap_err(),
        "ENTRY_AUTO_BORROW_UNVERIFIED_OR_ENABLED"
    );
    assert_eq!(
        applicant
            .clone()
            .attest_linear_usdt_sources(
                &open_plan,
                "market",
                "BTC-USDT-SWAP",
                &rules,
                &live_fees,
                &config,
                &snap,
                dec("2").unwrap(),
            )
            .unwrap_err(),
        "ENTRY_PRODUCT_OR_PRICE_CAP_UNSUPPORTED"
    );
    // Neither a missing field nor a net-mode account is silently
    // coerced to hedge mode or borrowing-disabled.
    auto.auto_loan = None;
    assert_eq!(
        applicant
            .clone()
            .attest_linear_usdt_sources(
                &open_plan,
                "limit",
                "BTC-USDT-SWAP",
                &rules,
                &live_fees,
                &auto,
                &snap,
                dec("2").unwrap(),
            )
            .unwrap_err(),
        "ENTRY_AUTO_BORROW_UNVERIFIED_OR_ENABLED"
    );
    let mut net = config.clone();
    net.position_mode = "net_mode".into();
    let mut net_snapshot = snap.clone();
    net_snapshot.position_mode = "net_mode".into();
    assert_eq!(
        applicant
            .clone()
            .attest_linear_usdt_sources(
                &open_plan,
                "limit",
                "BTC-USDT-SWAP",
                &rules,
                &live_fees,
                &net,
                &net_snapshot,
                dec("2").unwrap(),
            )
            .unwrap()
            .proven_upper_usd()
            .unwrap(),
        Some(known.total_usd)
    );
    let mut no_funds = snap.clone();
    no_funds.balance.details[0].available_balance = Some("1".into());
    assert_eq!(
        applicant
            .attest_linear_usdt_sources(
                &open_plan,
                "limit",
                "BTC-USDT-SWAP",
                &rules,
                &live_fees,
                &config,
                &no_funds,
                dec("2").unwrap(),
            )
            .unwrap()
            .proven_upper_usd()
            .unwrap_err(),
        "ENTRY_COLLATERAL_INSUFFICIENT"
    );
    assert_eq!(
        verified_known_entry_quote(
            &plan,
            "BTC-USDT-SWAP",
            &rules,
            &fees,
            &fx,
            "wrong",
            "uid",
            t,
        ),
        Err("ENTRY_QUOTE_ACCOUNT_IDENTITY_MISMATCH".into())
    );
    let stale = UsdConversion {
        observed_at_ms: (t - crate::config::ACCOUNT_MAX_AGE_MS - 1) as u64,
        ..fx.clone()
    };
    assert_eq!(
        verified_known_entry_quote(
            &plan,
            "BTC-USDT-SWAP",
            &rules,
            &fees,
            &stale,
            "uid",
            "uid",
            t
        ),
        Err("ENTRY_FX_SOURCE_STALE".into())
    );
    let mut stale_rules = rules.clone();
    stale_rules.source_received_at = "2026-10-29T23:00:00Z".into();
    assert_eq!(
        verified_known_entry_quote(
            &plan,
            "BTC-USDT-SWAP",
            &stale_rules,
            &fees,
            &fx,
            "uid",
            "uid",
            t
        ),
        Err("ENTRY_REFERENCE_SOURCE_STALE".into())
    );
    stale_rules.source_received_at = "not-a-date".into();
    assert_eq!(
        verified_known_entry_quote(
            &plan,
            "BTC-USDT-SWAP",
            &stale_rules,
            &fees,
            &fx,
            "uid",
            "uid",
            t
        ),
        Err("ENTRY_REFERENCE_SOURCE_TIME_INVALID".into())
    );
    let corrupted = UsdConversion {
        source_digest: "invalid".into(),
        ..fx.clone()
    };
    assert_eq!(
        verified_known_entry_quote(
            &plan,
            "BTC-USDT-SWAP",
            &rules,
            &fees,
            &corrupted,
            "uid",
            "uid",
            t
        ),
        Err("ENTRY_FX_SOURCE_DIGEST_INVALID".into())
    );
    let observed_late = t + crate::config::ACCOUNT_MAX_AGE_MS + 1;
    let mut current_rules = rules.clone();
    current_rules.source_received_at = jiff::Timestamp::from_millisecond(observed_late)
        .unwrap()
        .to_string();
    let current_fx = UsdConversion {
        observed_at_ms: observed_late as u64,
        ..fx.clone()
    };
    assert_eq!(
        verified_known_entry_quote(
            &plan,
            "BTC-USDT-SWAP",
            &current_rules,
            &fees,
            &current_fx,
            "uid",
            "uid",
            observed_late
        ),
        Err("ENTRY_FEE_SOURCE_STALE".into())
    );
}

#[test]
fn e1_cost_proof_never_equates_margin_or_unknown_fees_with_zero() {
    let quote = quote(d("0.09"), d("1"), d("101"), d("0.0005"), d("1")).unwrap();
    assert_eq!(quote.total_usd, d("9.094545"));
    let mut p = EntryCostProof::unproven_linear_quote(quote);
    assert_eq!(p.proven_upper_usd().unwrap(), None);
    assert_eq!(p.missing_reasons().len(), 5);
    // Explicit venue non-applicability is evidence, not a guessed zero.
    p.extra_immediate_fees = EntryCostEvidence::NotApplicable {
        basis: "venue:no-other-immediate-fees",
        source_digest: "a".repeat(64),
    };
    p.borrowing = EntryCostEvidence::NotApplicable {
        basis: "venue:no-borrow",
        source_digest: "b".repeat(64),
    };
    p.collateral_or_margin = EntryCostEvidence::NotApplicable {
        basis: "conservative-notional-cover",
        source_digest: "c".repeat(64),
    };
    p.available_collateral = EntryAvailableCollateral::Proven {
        available_lower_usd: d("20"),
        basis: "authenticated-available-own-collateral",
        source_digest: "c".repeat(64),
    };
    // Fresh candidate source is not yet an admission.
    assert_eq!(p.proven_upper_usd().unwrap(), None);
    p.valuation = BudgetValuation::AdmissionSnapshot {
        usd_per_usdt: d("1"),
        observed_at_ms: 1,
        source_digest: "a".repeat(64),
        basis: "frozen-admission-source",
    };
    assert_eq!(p.proven_upper_usd().unwrap(), Some(d("9.094545")));
    p.borrowing = EntryCostEvidence::NotApplicable {
        basis: "venue:no-borrow",
        source_digest: "missing-source".into(),
    };
    assert_eq!(
        p.proven_upper_usd().unwrap_err(),
        "ENTRY_COST_SOURCE_UNVERIFIED"
    );
    p.borrowing = EntryCostEvidence::NotApplicable {
        basis: "venue:no-borrow",
        source_digest: "b".repeat(64),
    };
    p.collateral_or_margin = EntryCostEvidence::Proven {
        upper_usd: Decimal::ZERO,
        basis: "",
        source_digest: "c".repeat(64),
    };
    assert_eq!(
        p.proven_upper_usd().unwrap_err(),
        "ENTRY_COST_SOURCE_UNVERIFIED"
    );
    p.collateral_or_margin = EntryCostEvidence::NotApplicable {
        basis: "conservative-notional-cover",
        source_digest: "c".repeat(64),
    };
    p.extra_immediate_fees = EntryCostEvidence::Proven {
        upper_usd: d("0.1"),
        basis: "verified-third-currency-fee",
        source_digest: "d".repeat(64),
    };
    assert_eq!(p.proven_upper_usd().unwrap(), Some(d("9.194545")));
    // A positive margin requirement cannot be charged a second time.
    p.collateral_or_margin = EntryCostEvidence::Proven {
        upper_usd: d("4"),
        basis: "authenticated-margin-upper",
        source_digest: "e".repeat(64),
    };
    assert_eq!(p.proven_upper_usd().unwrap(), Some(d("9.194545")));
    p.available_collateral = EntryAvailableCollateral::Proven {
        available_lower_usd: d("3.99"),
        basis: "authenticated-available-own-collateral",
        source_digest: "f".repeat(64),
    };
    assert_eq!(
        p.proven_upper_usd().unwrap_err(),
        "ENTRY_COLLATERAL_INSUFFICIENT"
    );
    p.available_collateral = EntryAvailableCollateral::Proven {
        available_lower_usd: d("20"),
        basis: "authenticated-available-own-collateral",
        source_digest: "c".repeat(64),
    };
    p.borrowing = EntryCostEvidence::Proven {
        upper_usd: d("0.01"),
        basis: "authenticated-borrow-charge",
        source_digest: "b".repeat(64),
    };
    assert_eq!(
        p.proven_upper_usd().unwrap_err(),
        "ENTRY_BORROWING_UNSUPPORTED"
    );
    p.borrowing = EntryCostEvidence::NotApplicable {
        basis: "venue:no-borrow",
        source_digest: "b".repeat(64),
    };
    p.extra_immediate_fees = EntryCostEvidence::Proven {
        upper_usd: d("-0.01"),
        basis: "invalid-rebate",
        source_digest: "e".repeat(64),
    };
    assert_eq!(p.proven_upper_usd().unwrap_err(), "ENTRY_COST_NEGATIVE");
    p.extra_immediate_fees = EntryCostEvidence::NotApplicable {
        basis: "verified-no-additional-fee",
        source_digest: "f".repeat(64),
    };
    p.valuation = BudgetValuation::AdmissionSnapshot {
        usd_per_usdt: d("0.99"),
        observed_at_ms: 1,
        source_digest: "a".repeat(64),
        basis: "different-rate",
    };
    assert_eq!(
        p.proven_upper_usd().unwrap_err(),
        "ENTRY_VALUATION_RATE_MISMATCH"
    );
    p.valuation = BudgetValuation::AdmissionSnapshot {
        usd_per_usdt: d("1"),
        observed_at_ms: 1,
        source_digest: "bad".into(),
        basis: "invalid-source",
    };
    assert_eq!(
        p.proven_upper_usd().unwrap_err(),
        "ENTRY_VALUATION_SOURCE_INVALID"
    );
    p.valuation = BudgetValuation::Pending {
        reason: "ADMISSION_FX_SNAPSHOT_UNPROVEN",
    };
    assert_eq!(p.proven_upper_usd().unwrap(), None);
}

#[test]
fn r4_frozen_admission_fx_valuates_turnover_not_margin_twice() {
    let quote = quote(d("8"), Decimal::ONE, Decimal::ONE, d("0.0005"), d("1.01")).unwrap();
    assert_eq!(quote.notional_usdt, d("8"));
    assert_eq!(quote.fee_usdt, d("0.004"));
    assert_eq!(quote.total_usdt, d("8.004"));
    assert_eq!(quote.total_usd, d("8.08404"));
    let mut proof = EntryCostProof::unproven_linear_quote(quote);
    proof.extra_immediate_fees = EntryCostEvidence::NotApplicable {
        basis: "no-extra-fee",
        source_digest: "a".repeat(64),
    };
    proof.borrowing = EntryCostEvidence::NotApplicable {
        basis: "no-borrow",
        source_digest: "b".repeat(64),
    };
    proof.collateral_or_margin = EntryCostEvidence::Proven {
        upper_usd: d("4.04"),
        basis: "margin-requirement",
        source_digest: "c".repeat(64),
    };
    proof.available_collateral = EntryAvailableCollateral::Proven {
        available_lower_usd: d("20"),
        basis: "own-collateral",
        source_digest: "d".repeat(64),
    };
    proof.valuation = BudgetValuation::AdmissionSnapshot {
        usd_per_usdt: d("1.01"),
        observed_at_ms: 1_000,
        source_digest: "e".repeat(64),
        basis: "frozen-admission",
    };
    assert_eq!(proof.proven_upper_usd().unwrap(), Some(d("8.08404")));
    // Later rates belong to current FX PnL, not historical budget charge.
    assert_eq!(proof.proven_upper_usd().unwrap(), Some(d("8.08404")));
    assert_ne!(
        proof.quote.total_usdt * d("0.97"),
        proof.proven_upper_usd().unwrap().unwrap()
    );
    assert_ne!(
        proof.quote.total_usdt * d("1.05"),
        proof.proven_upper_usd().unwrap().unwrap()
    );
}

#[test]
fn r4_candidate_valuation_is_fresh_and_still_no_post_permission() {
    let cost = quote(d("8"), Decimal::ONE, Decimal::ONE, d("0.0005"), d("1.01")).unwrap();
    let fx = UsdConversion {
        usd_per_usdt: "1.01".into(),
        source_digest: "a".repeat(64),
        observed_at_ms: 1_000,
    };
    let candidate = EntryCostProof::source_valued_candidate(cost.clone(), &fx, 1_100).unwrap();
    assert_eq!(candidate.proven_upper_usd().unwrap(), None);
    assert_eq!(candidate.missing_reasons().len(), 4);
    assert_eq!(
        EntryCostProof::source_valued_candidate(cost.clone(), &fx, 6_001).unwrap_err(),
        "ENTRY_VALUATION_SOURCE_STALE"
    );
    let different = UsdConversion {
        usd_per_usdt: "1.02".into(),
        ..fx
    };
    assert_eq!(
        EntryCostProof::source_valued_candidate(cost, &different, 1_100).unwrap_err(),
        "ENTRY_VALUATION_RATE_MISMATCH"
    );
}

#[test]
fn unknown_entry_cost_headroom_is_not_a_cost_proof() {
    let d = |s: &str| Decimal::from_str(s).unwrap();
    assert_eq!(
        unproven_entry_cost_headroom(d("8.2"), Some(d("10"))).unwrap(),
        Some(d("1.8"))
    );
    assert_eq!(unproven_entry_cost_headroom(d("8.2"), None).unwrap(), None);
    assert_eq!(
        unproven_entry_cost_headroom(d("10.01"), Some(d("10"))).unwrap_err(),
        "ENTRY_BUDGET_EXCEEDED"
    );
    assert_eq!(
        unproven_entry_cost_headroom(Decimal::ZERO, Some(d("10"))).unwrap_err(),
        "ENTRY_SOURCE_INVALID"
    );
}

use super::*;
fn d(s: &str) -> Decimal {
    dec(s).unwrap()
}
#[test]
fn policy_ceiling_is_mandatory_for_real_and_always_stricter() {
    assert_eq!(
        enforced_entry_ceiling(true, true, None, Some(d("10"))).unwrap_err(),
        "ACCOUNT_ENTRY_CAP_UNCONFIGURED"
    );
    assert_eq!(
        enforced_entry_ceiling(true, true, Some(d("10")), None).unwrap(),
        Some(d("10"))
    );
    assert_eq!(
        enforced_entry_ceiling(true, true, Some(d("10")), Some(d("8"))).unwrap(),
        Some(d("8"))
    );
    assert_eq!(
        enforced_entry_ceiling(true, true, Some(d("8")), Some(d("10"))).unwrap(),
        Some(d("8"))
    );
    assert_eq!(
        enforced_entry_ceiling(false, true, None, None).unwrap(),
        None
    );
    assert_eq!(
        enforced_entry_ceiling(true, false, None, Some(d("10"))).unwrap(),
        Some(d("10"))
    );
}
#[test]
fn k6_v01_fee_inclusive_max_entry_and_minimum() {
    let size = Sizing::EntryBudgetUsd {
        entry_budget_usd: "10".into(),
    };
    let v = size_order(
        &size,
        true,
        d("0.01"),
        d("0.01"),
        d("1"),
        d("101"),
        d("1"),
        d("1"),
        d("0.0005"),
        Some(d("10")),
    )
    .unwrap();
    assert_eq!(v.quantity, d("0.09"));
    assert_eq!(v.notional_usdt, d("9.09"));
    assert_eq!(v.fee_usdt, d("0.004545"));
    assert_eq!(v.total_usd, d("9.094545"));
    assert_eq!(
        quote(d("0.10"), d("1"), d("101"), d("0.0005"), d("1"))
            .unwrap()
            .total_usd,
        d("10.10505")
    );
    assert_eq!(
        size_order(
            &size,
            true,
            d("0.01"),
            d("0.10"),
            d("1"),
            d("101"),
            d("1"),
            d("1"),
            d("0.0005"),
            Some(d("10"))
        )
        .unwrap_err(),
        "ENTRY_BUDGET_BELOW_VENUE_MINIMUM"
    );
}
#[test]
fn cap_is_independent_of_modeled_loss_and_exact_qty_rejects_resize() {
    let loss = Sizing::MaxLossUsd {
        max_loss_usd: "1".into(),
    };
    let capped = size_order(
        &loss,
        true,
        d("0.01"),
        d("0.01"),
        d("0.01"),
        d("80000"),
        d("10"),
        d("1"),
        d("0.0005"),
        Some(d("10")),
    )
    .unwrap();
    assert_eq!(capped.quantity, d("0.01"));
    assert!(capped.total_usd <= d("10"));
    assert!(
        size_order(
            &Sizing::Contracts {
                contracts: "0.02".into()
            },
            true,
            d("0.01"),
            d("0.01"),
            d("0.01"),
            d("80000"),
            d("10"),
            d("1"),
            d("0.0005"),
            Some(d("10"))
        )
        .is_err()
    );
    assert_eq!(
        size_order(
            &Sizing::Contracts {
                contracts: "0.011".into()
            },
            true,
            d("0.01"),
            d("0.01"),
            d("0.01"),
            d("80000"),
            d("10"),
            d("1"),
            d("0.0005"),
            None
        )
        .unwrap_err(),
        "QUANTITY_NOT_ON_VENUE_LOT"
    );
}
