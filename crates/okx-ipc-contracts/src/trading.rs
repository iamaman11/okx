//! Strict public trading, strategy and portfolio commands. Native owners classify risk.
use crate::numeric::{DecimalInputError, positive_decimal};
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TradeRequest {
    Capabilities {},
    Preflight {},
    Preview {
        operation: TradeOperation,
        strategy_instance: String,
        instrument: String,
        side: PositionSide,
        sizing: Sizing,
        order: OrderConstraints,
        protection: Option<Protection>,
    },
    Execute {
        idempotency_key: String,
        operation: TradeOperation,
        strategy_instance: String,
        instrument: String,
        side: PositionSide,
        sizing: Sizing,
        order: OrderConstraints,
        protection: Option<Protection>,
        expires_in_ms: u64,
    },
    Status {
        reference: String,
    },
    Cancel {
        idempotency_key: String,
        reference: String,
    },
    Close {
        idempotency_key: String,
        reference: String,
        expires_in_ms: u64,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(untagged)]
pub enum Sizing {
    Contracts { contracts: String },
    MaxLossUsd { max_loss_usd: String },
    EntryBudgetUsd { entry_budget_usd: String },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderConstraints {
    #[serde(rename = "type")]
    pub order_type: String,
    pub limit_price: Option<String>,
    pub reference: Option<String>,
    /// Optional independent fee-inclusive USD entry ceiling, NOT the modelled loss budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_entry_usd: Option<String>,
    pub max_slippage_bps: u32,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(untagged)]
pub enum Protection {
    Price { stop_price: String },
    Distance { stop_distance_bps: u32 },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TradeOperation {
    Open,
    Add,
    Reduce,
    Close,
    Replace,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PositionSide {
    Long,
    Short,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapitalDirection {
    Assign,
    Release,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum StrategyRequest {
    List {},
    CapitalAssign {
        idempotency_key: String,
        instance_id: String,
        direction: CapitalDirection,
        amount_usd: String,
        expected_authority_revision: u64,
    },
    Status {
        instance_id: String,
    },
    Create {
        idempotency_key: String,
        instance_id: String,
        definition_id: String,
        version: u32,
        parameters: serde_json::Value,
        instruments: Vec<String>,
        timeframe_ms: u64,
        budget_usd: String,
    },
    Update {
        idempotency_key: String,
        instance_id: String,
        expected_revision: u64,
        parameters: serde_json::Value,
        budget_usd: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        instruments: Option<Vec<String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        timeframe_ms: Option<u64>,
    },
    RestoreConfiguration {
        idempotency_key: String,
        instance_id: String,
        expected_revision: u64,
        source_revision: u64,
    },
    Start {
        idempotency_key: String,
        instance_id: String,
        expected_revision: u64,
        configuration_digest: String,
    },
    Stop {
        idempotency_key: String,
        instance_id: String,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortfolioRequest {
    pub action: PortfolioAction,
    pub accounts: Vec<String>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub strategies: Option<Vec<String>>,
    pub currencies: Option<Vec<String>>,
    pub cursor: Option<String>,
    pub limit: u16,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortfolioAction {
    Summary,
    History,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsRequest {
    pub reference: Option<String>,
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<DiagnosticsView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u8>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticsView {
    Finance,
    Operation,
    Research,
    Storage,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionClass {
    Read,
    IncreaseRisk,
    ReduceRisk,
    Maintenance,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandIdentity {
    pub account: String,
    pub idempotency_key: String,
    pub expires_in_ms: u64,
}
impl CommandIdentity {
    pub fn valid(&self) -> bool {
        !self.account.is_empty()
            && self.account.len() <= 128
            && (8..=128).contains(&self.idempotency_key.len())
            && self
                .idempotency_key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            && (1..=30000).contains(&self.expires_in_ms)
    }
}
fn id(v: &str) -> bool {
    (8..=128).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn name(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 128
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b':')
}
fn decimal(v: &str) -> bool {
    positive_decimal(v).is_ok()
}
fn stable_semantic_json(value: &serde_json::Value, output: &mut String) {
    match value {
        serde_json::Value::Null => output.push_str("null"),
        serde_json::Value::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
        serde_json::Value::Number(value) => output.push_str(&value.to_string()),
        serde_json::Value::String(value) => {
            output.push_str(&serde_json::to_string(value).expect("valid JSON string"));
        }
        serde_json::Value::Array(values) => {
            output.push('[');
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                stable_semantic_json(value, output);
            }
            output.push(']');
        }
        serde_json::Value::Object(values) => {
            output.push('{');
            let mut ordered = values.iter().collect::<Vec<_>>();
            ordered.sort_by_key(|(left, _)| *left);
            for (index, (key, value)) in ordered.iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                output.push_str(&serde_json::to_string(key).expect("valid JSON key"));
                output.push(':');
                stable_semantic_json(value, output);
            }
            output.push('}');
        }
    }
}

impl TradeRequest {
    /// The request's immutable semantic fields, independent of policy,
    /// freshness, request IDs and the current resolved strategy revision.
    /// Typed deserialization has already applied the declared optional defaults.
    pub fn canonical_semantic(&self) -> Result<Self, DecimalInputError> {
        let mut request = self.clone();
        if let Self::Execute {
            sizing,
            order,
            protection,
            ..
        } = &mut request
        {
            let size = match sizing {
                Sizing::Contracts { contracts } => contracts,
                Sizing::MaxLossUsd { max_loss_usd } => max_loss_usd,
                Sizing::EntryBudgetUsd { entry_budget_usd } => entry_budget_usd,
            };
            *size = positive_decimal(size)?;
            if let Some(limit) = &mut order.limit_price {
                *limit = positive_decimal(limit)?;
            }
            if let Some(upper) = &mut order.max_entry_usd {
                *upper = positive_decimal(upper)?;
            }
            if let Some(Protection::Price { stop_price }) = protection {
                *stop_price = positive_decimal(stop_price)?;
            }
        }
        Ok(request)
    }

    /// Canonical UTF-8 preimage for SHA256 of the semantic trade request.
    /// This deliberately excludes resolved policy and source revisions.
    pub fn canonical_semantic_json(&self, account_key: &str) -> Result<String, DecimalInputError> {
        let normalized = self.canonical_semantic()?;
        let envelope = serde_json::json!({
            "schema": "okx.trade.semantic/v1",
            "account_key": account_key,
            "request": normalized
        });
        let mut output = String::new();
        stable_semantic_json(&envelope, &mut output);
        Ok(output)
    }
}

impl Sizing {
    pub fn valid(&self) -> bool {
        match self {
            Self::Contracts { contracts } => decimal(contracts),
            Self::MaxLossUsd { max_loss_usd } => decimal(max_loss_usd),
            Self::EntryBudgetUsd { entry_budget_usd } => decimal(entry_budget_usd),
        }
    }
}
impl Protection {
    pub fn valid(&self) -> bool {
        match self {
            Self::Price { stop_price } => decimal(stop_price),
            Self::Distance { stop_distance_bps } => (1..=10000).contains(stop_distance_bps),
        }
    }
}
impl OrderConstraints {
    pub fn valid(&self) -> bool {
        matches!(
            self.order_type.as_str(),
            "limit" | "market" | "fok" | "ioc" | "post_only"
        ) && self.reference.as_ref().is_none_or(|v| name(v))
            && self.max_entry_usd.as_ref().is_none_or(|v| decimal(v))
            && self.max_slippage_bps <= 10000
            && self.limit_price.as_ref().is_none_or(|v| decimal(v))
            && (!matches!(self.order_type.as_str(), "limit" | "post_only")
                || self.limit_price.is_some())
    }
}
impl TradeRequest {
    pub fn valid(&self) -> bool {
        match self {
            Self::Capabilities {} | Self::Preflight {} => true,
            Self::Preview {
                operation,
                strategy_instance,
                instrument,
                sizing,
                order,
                protection,
                ..
            }
            | Self::Execute {
                operation,
                strategy_instance,
                instrument,
                sizing,
                order,
                protection,
                ..
            } => {
                let common = name(strategy_instance)
                    && name(instrument)
                    && instrument.len() >= 3
                    && sizing.valid()
                    && order.valid()
                    && protection.as_ref().is_none_or(Protection::valid)
                    && (!matches!(
                        operation,
                        TradeOperation::Open | TradeOperation::Add | TradeOperation::Replace
                    ) || protection.is_some());
                common
                    && match self {
                        Self::Execute {
                            idempotency_key,
                            expires_in_ms,
                            ..
                        } => id(idempotency_key) && (1..=30000).contains(expires_in_ms),
                        _ => true,
                    }
            }
            Self::Status { reference } => name(reference),
            Self::Cancel {
                idempotency_key,
                reference,
            } => id(idempotency_key) && name(reference),
            Self::Close {
                idempotency_key,
                reference,
                expires_in_ms,
            } => id(idempotency_key) && name(reference) && (1..=30000).contains(expires_in_ms),
        }
    }
}
/// Strict typed v1 live strategy settings. JSON is only an API/SQL wire format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyParametersV1 {
    #[serde(default = "default_fast")]
    pub fast: usize,
    #[serde(default = "default_slow")]
    pub slow: usize,
}
fn default_fast() -> usize {
    10
}
fn default_slow() -> usize {
    20
}
impl StrategyParametersV1 {
    pub fn valid(&self) -> bool {
        self.fast >= 1 && self.fast < self.slow && self.slow <= 1000
    }
    pub fn parse(value: &serde_json::Value) -> Option<Self> {
        let parsed: Self = serde_json::from_value(value.clone()).ok()?;
        parsed.valid().then_some(parsed)
    }
}
mod closed_price_plan;
pub use closed_price_plan::{
    CLOSED_PRICE_PLAN_ID, ClosedPriceDecision, ClosedPricePlanV1, ClosedPriceStep,
    ClosedPriceTarget,
};

/// Independent execution constraints, not inputs to the signal evaluator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StrategyEntryOrder {
    Fok,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StrategyExitOrder {
    Ioc,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyExecutionPolicy {
    pub entry_order: StrategyEntryOrder,
    pub exit_order: StrategyExitOrder,
    pub entry_slippage_bps: u32,
    pub exit_slippage_bps: u32,
    pub stop_distance_bps: u32,
    pub expires_in_ms: u64,
}

impl StrategyExecutionPolicy {
    /// The immutable semantics of previously persisted bare rules.
    pub const STANDARD: Self = Self {
        entry_order: StrategyEntryOrder::Fok,
        exit_order: StrategyExitOrder::Ioc,
        entry_slippage_bps: 5,
        exit_slippage_bps: 10,
        stop_distance_bps: 50,
        expires_in_ms: 10_000,
    };

    pub fn valid(self) -> bool {
        self.entry_slippage_bps <= 10_000
            && self.exit_slippage_bps <= 10_000
            && (1..=10_000).contains(&self.stop_distance_bps)
            && (1..=30_000).contains(&self.expires_in_ms)
    }

    pub fn entry_constraints(self) -> OrderConstraints {
        OrderConstraints {
            order_type: match self.entry_order {
                StrategyEntryOrder::Fok => "fok",
            }
            .into(),
            limit_price: None,
            reference: None,
            max_entry_usd: None,
            max_slippage_bps: self.entry_slippage_bps,
        }
    }

    pub fn exit_order_type(self) -> &'static str {
        match self.exit_order {
            StrategyExitOrder::Ioc => "ioc",
        }
    }

    pub fn protection(self) -> Protection {
        Protection::Distance {
            stop_distance_bps: self.stop_distance_bps,
        }
    }
}

/// Rule parameters contain mathematical inputs only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StrategyRuleParameters {
    Legacy(StrategyParametersV1),
    ClosedPrice(ClosedPricePlanV1),
}

impl StrategyRuleParameters {
    fn valid(&self) -> bool {
        match self {
            Self::Legacy(p) => p.valid(),
            Self::ClosedPrice(p) => p.required_history().is_ok(),
        }
    }

    fn valid_for(&self, definition_id: &str) -> bool {
        self.valid()
            && matches!(self, Self::ClosedPrice(_)) == (definition_id == CLOSED_PRICE_PLAN_ID)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyConfiguredParameters {
    pub rule: StrategyRuleParameters,
    pub execution_policy: StrategyExecutionPolicy,
}

/// Explicit policies are part of the existing immutable definition preimage.
/// Bare rules retain their exact historical meaning and serialized bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StrategyExecutionParameters {
    Configured(StrategyConfiguredParameters),
    Rule(StrategyRuleParameters),
}

impl StrategyExecutionParameters {
    pub fn parse(value: &serde_json::Value) -> Option<Self> {
        if value.to_string().len() > 4096 {
            return None;
        }
        let parsed: Self = serde_json::from_value(value.clone()).ok()?;
        (parsed.rule().valid() && parsed.policy().valid()).then_some(parsed)
    }

    pub fn rule(&self) -> &StrategyRuleParameters {
        match self {
            Self::Configured(config) => &config.rule,
            Self::Rule(rule) => rule,
        }
    }

    pub fn policy(&self) -> StrategyExecutionPolicy {
        match self {
            Self::Configured(config) => config.execution_policy,
            Self::Rule(_) => StrategyExecutionPolicy::STANDARD,
        }
    }

    pub fn explicit_policy(&self) -> bool {
        matches!(self, Self::Configured(_))
    }

    pub fn valid_for(&self, definition_id: &str) -> bool {
        self.rule().valid_for(definition_id) && self.policy().valid()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyConfigurationV1<P = StrategyParametersV1> {
    pub parameters: P,
    pub instruments: Vec<String>,
    pub timeframe_ms: u64,
}

pub type StrategyExecutionConfiguration = StrategyConfigurationV1<StrategyExecutionParameters>;

impl StrategyExecutionConfiguration {
    pub fn valid_for(&self, definition_id: &str) -> bool {
        self.parameters.valid_for(definition_id) && self.valid_scope()
    }
}
/// The live strategy candle intervals accepted by the native market source.
/// The wire stays a millisecond integer; only this enum admits supported values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrategyTimeframe {
    Minute1,
    Minute3,
    Minute5,
    Minute15,
    Minute30,
    Hour1,
    Hour4,
    Day1Utc,
}
impl StrategyTimeframe {
    pub const fn from_millis(value: u64) -> Option<Self> {
        match value {
            60_000 => Some(Self::Minute1),
            180_000 => Some(Self::Minute3),
            300_000 => Some(Self::Minute5),
            900_000 => Some(Self::Minute15),
            1_800_000 => Some(Self::Minute30),
            3_600_000 => Some(Self::Hour1),
            14_400_000 => Some(Self::Hour4),
            86_400_000 => Some(Self::Day1Utc),
            _ => None,
        }
    }
}
impl StrategyConfigurationV1 {
    pub fn valid(&self) -> bool {
        self.parameters.valid() && self.valid_scope()
    }
}
impl<P> StrategyConfigurationV1<P> {
    fn valid_scope(&self) -> bool {
        !self.instruments.is_empty()
            && self.instruments.len() <= 32
            && self.instruments.iter().all(|v| name(v))
            && StrategyTimeframe::from_millis(self.timeframe_ms).is_some()
    }
}
#[cfg(test)]
mod typed_strategy_parameters_tests {
    use super::*;
    #[test]
    fn live_strategy_timeframe_admission_matches_native_source() {
        let valid = [
            60_000, 180_000, 300_000, 900_000, 1_800_000, 3_600_000, 14_400_000, 86_400_000,
        ];
        let config = |timeframe_ms| StrategyConfigurationV1 {
            parameters: StrategyParametersV1 { fast: 10, slow: 20 },
            instruments: vec!["BTC-USDT-SWAP".into()],
            timeframe_ms,
        };
        for ms in valid {
            assert!(StrategyTimeframe::from_millis(ms).is_some(), "{ms}");
            assert!(config(ms).valid(), "{ms}");
        }
        for ms in [0, 1_000, 59_999, 60_001, 120_000, 86_400_001] {
            assert!(StrategyTimeframe::from_millis(ms).is_none(), "{ms}");
            assert!(!config(ms).valid(), "{ms}");
        }
    }
    #[test]
    fn s2_06_same_golden_preimage_and_sha256_for_reordered_semantics() {
        use sha2::{Digest, Sha256};
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../contracts/trade-semantic-golden.json"
        ))
        .unwrap();
        let account = fixture["trade"]["account_key"].as_str().unwrap();
        let expected_json = fixture["trade"]["canonical_utf8_json"].as_str().unwrap();
        let expected_hash = fixture["trade"]["sha256"].as_str().unwrap();
        for input in fixture["trade"]["variants"].as_array().unwrap() {
            let request: TradeRequest = serde_json::from_value(input.clone()).unwrap();
            let canonical = request.canonical_semantic_json(account).unwrap();
            assert_eq!(canonical, expected_json);
            let sha = format!("{:x}", Sha256::digest(canonical.as_bytes()));
            assert_eq!(sha, expected_hash);
        }
    }

    #[test]
    fn s2_01_execute_semantic_decimal_equivalence() {
        let raw = r#"{"action":"execute","idempotency_key":"numeric_semantic_01","operation":"open","strategy_instance":"manual","instrument":"BTC-USDT-SWAP","side":"long","sizing":{"max_loss_usd":"5.0"},"order":{"type":"market","limit_price":null,"reference":null,"max_slippage_bps":5},"protection":{"stop_price":"900.00"},"expires_in_ms":10000}"#;
        let first: TradeRequest = serde_json::from_str(raw).unwrap();
        let second: TradeRequest =
            serde_json::from_str(&raw.replace("5.0", "5.00").replace("900.00", "900")).unwrap();
        assert_eq!(
            first.canonical_semantic().unwrap(),
            second.canonical_semantic().unwrap()
        );
        let canonical = first.canonical_semantic().unwrap();
        match canonical {
            TradeRequest::Execute {
                sizing, protection, ..
            } => {
                assert_eq!(
                    sizing,
                    Sizing::MaxLossUsd {
                        max_loss_usd: "5".into()
                    }
                );
                assert_eq!(
                    protection,
                    Some(Protection::Price {
                        stop_price: "900".into()
                    })
                );
            }
            _ => panic!("expected execute"),
        }
    }

    #[test]
    fn executable_plan_parameters_are_disjoint_from_named_rules() {
        let value = serde_json::json!({
            "steps":[{"op":"close"},{"op":"lag","input":0,"bars":1},
                     {"op":"greater","left":0,"right":1}],
            "decision":{"condition":2,"when_true":"long","when_false":"hold"}
        });
        let plan = StrategyExecutionParameters::parse(&value).unwrap();
        assert!(plan.valid_for(CLOSED_PRICE_PLAN_ID));
        assert!(!plan.valid_for("ema_cross_v1"));
        assert_eq!(serde_json::to_value(&plan).unwrap(), value);
        let legacy =
            StrategyExecutionParameters::parse(&serde_json::json!({"fast":10,"slow":20})).unwrap();
        assert!(legacy.valid_for("ema_cross_v1"));
        assert!(!legacy.valid_for(CLOSED_PRICE_PLAN_ID));
        assert_eq!(
            serde_json::to_value(legacy).unwrap(),
            serde_json::json!({"fast":10,"slow":20})
        );
        let mut mixed = value;
        mixed["fast"] = serde_json::json!(10);
        assert!(StrategyExecutionParameters::parse(&mixed).is_none());
    }

    #[test]
    fn explicit_execution_policy_is_typed_bounded_and_roundtrips() {
        let rule = serde_json::json!({"fast":10,"slow":20});
        let policy = serde_json::json!({
            "entry_order":"fok","exit_order":"ioc","entry_slippage_bps":3,
            "exit_slippage_bps":7,"stop_distance_bps":60,"expires_in_ms":15000
        });
        let value = serde_json::json!({"rule":rule,"execution_policy":policy});
        let parsed = StrategyExecutionParameters::parse(&value).unwrap();
        assert!(parsed.explicit_policy());
        assert!(parsed.valid_for("ema_cross_v1"));
        assert!(!parsed.valid_for(CLOSED_PRICE_PLAN_ID));
        assert_eq!(parsed.policy().entry_constraints().max_slippage_bps, 3);
        assert_eq!(parsed.policy().exit_order_type(), "ioc");
        assert_eq!(
            parsed.policy().protection(),
            Protection::Distance {
                stop_distance_bps: 60
            }
        );
        assert_eq!(serde_json::to_value(parsed).unwrap(), value);
        let bare = StrategyExecutionParameters::parse(&value["rule"]).unwrap();
        assert!(!bare.explicit_policy());
        assert_eq!(bare.policy(), StrategyExecutionPolicy::STANDARD);
        for (field, invalid) in [
            ("entry_order", serde_json::json!("market")),
            ("exit_order", serde_json::json!("fok")),
            ("entry_slippage_bps", serde_json::json!(10001)),
            ("exit_slippage_bps", serde_json::json!(-1)),
            ("stop_distance_bps", serde_json::json!(0)),
            ("expires_in_ms", serde_json::json!(30001)),
            ("unknown", serde_json::json!(true)),
        ] {
            let mut bad = value.clone();
            bad["execution_policy"][field] = invalid;
            assert!(StrategyExecutionParameters::parse(&bad).is_none());
        }
        let mut missing = value;
        missing["execution_policy"]
            .as_object_mut()
            .unwrap()
            .remove("stop_distance_bps");
        assert!(StrategyExecutionParameters::parse(&missing).is_none());
    }

    #[test]
    fn live_parameters_v1_fail_closed_and_bound_default() {
        let valid = serde_json::json!({"fast":20,"slow":50});
        assert_eq!(StrategyParametersV1::parse(&valid).unwrap().fast, 20);
        assert!(StrategyParametersV1::parse(&serde_json::json!({})).is_some());
        for bad in [
            serde_json::json!({"fast":51,"slow":50}),
            serde_json::json!({"fast":0,"slow":50}),
            serde_json::json!({"fast":1,"slow":1001}),
            serde_json::json!({"fast":"20","slow":50}),
            serde_json::json!({"fast":20,"slow":50,"unsafe_override":true}),
        ] {
            assert!(StrategyParametersV1::parse(&bad).is_none());
        }
    }
}
impl StrategyRequest {
    pub fn valid(&self) -> bool {
        match self {
            Self::List {} => true,
            Self::Status { instance_id } => name(instance_id),
            Self::CapitalAssign {
                idempotency_key,
                instance_id,
                amount_usd,
                expected_authority_revision,
                ..
            } => {
                id(idempotency_key)
                    && name(instance_id)
                    && instance_id != "manual"
                    && decimal(amount_usd)
                    && *expected_authority_revision > 0
            }
            Self::Start {
                idempotency_key,
                instance_id,
                expected_revision,
                configuration_digest,
            } => {
                id(idempotency_key)
                    && name(instance_id)
                    && *expected_revision > 0
                    && configuration_digest.len() == 64
                    && configuration_digest
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }
            Self::Stop {
                idempotency_key,
                instance_id,
            } => id(idempotency_key) && name(instance_id),
            Self::RestoreConfiguration {
                idempotency_key,
                instance_id,
                expected_revision,
                source_revision,
            } => {
                id(idempotency_key)
                    && name(instance_id)
                    && instance_id != "manual"
                    && *source_revision > 0
                    && source_revision < expected_revision
            }
            Self::Create {
                idempotency_key,
                instance_id,
                definition_id,
                version,
                parameters,
                instruments,
                timeframe_ms,
                budget_usd,
            } => {
                id(idempotency_key)
                    && name(instance_id)
                    && name(definition_id)
                    && *version == 1
                    && StrategyExecutionParameters::parse(parameters)
                        .is_some_and(|p| p.valid_for(definition_id))
                    && !instruments.is_empty()
                    && instruments.len() <= 32
                    && instruments.iter().all(|v| name(v))
                    && StrategyTimeframe::from_millis(*timeframe_ms).is_some()
                    && decimal(budget_usd)
            }
            Self::Update {
                idempotency_key,
                instance_id,
                parameters,
                budget_usd,
                instruments,
                timeframe_ms,
                ..
            } => {
                id(idempotency_key)
                    && name(instance_id)
                    && StrategyExecutionParameters::parse(parameters).is_some()
                    && decimal(budget_usd)
                    && instruments.as_ref().is_none_or(|values| {
                        !values.is_empty() && values.len() <= 32 && values.iter().all(|v| name(v))
                    })
                    && timeframe_ms
                        .is_none_or(|value| StrategyTimeframe::from_millis(value).is_some())
            }
        }
    }
}
impl PortfolioRequest {
    pub fn valid(&self) -> bool {
        !self.accounts.is_empty()
            && self.accounts.len() <= 32
            && self.accounts.iter().all(|v| name(v))
            && self.end_ms > self.start_ms
            && (1..=50).contains(&self.limit)
            && self.cursor.as_ref().is_none_or(|v| v.len() <= 512)
            && self
                .strategies
                .as_ref()
                .is_none_or(|v| v.len() <= 32 && v.iter().all(|v| name(v)))
            && self
                .currencies
                .as_ref()
                .is_none_or(|v| v.len() <= 32 && v.iter().all(|v| name(v)))
    }
}
impl DiagnosticsRequest {
    pub fn valid(&self) -> bool {
        self.reference.as_ref().is_some_and(|v| name(v))
            || self.account.as_ref().is_some_and(|v| name(v))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trade_positive_negative_wire_fixtures() {
        let good = r#"{"action":"execute","operation":"open","strategy_instance":"manual","idempotency_key":"command_001","instrument":"BTC-USDT-SWAP","side":"long","sizing":{"max_loss_usd":"5.00"},"order":{"type":"fok","max_slippage_bps":5},"protection":{"stop_distance_bps":50},"expires_in_ms":10000}"#;
        let parsed: TradeRequest = serde_json::from_str(good).unwrap();
        assert!(parsed.valid());
        for bad in [
            good.replace("10000}", "30001}"),
            good.replace("\"5.00\"", "\"-5\""),
            good.replace("command_001", "x"),
        ] {
            assert!(!serde_json::from_str::<TradeRequest>(&bad).unwrap().valid());
        }
        let mut bad: serde_json::Value = serde_json::from_str(good).unwrap();
        bad["sizing"]["contracts"] = serde_json::json!("1");
        assert!(serde_json::from_value::<TradeRequest>(bad).is_err());
    }
}

#[cfg(test)]
mod capital_assignment_tests {
    use super::*;
    #[test]
    fn capital_assignment_is_strict_and_never_manual_nav() {
        let input = r#"{"action":"capital_assign","idempotency_key":"capital_assignment_01","instance_id":"ema","direction":"assign","amount_usd":"10.25","expected_authority_revision":1}"#;
        let request: StrategyRequest = serde_json::from_str(input).unwrap();
        assert!(request.valid());
        let release = input.replace("\"assign\"", "\"release\"");
        assert!(
            serde_json::from_str::<StrategyRequest>(&release)
                .unwrap()
                .valid()
        );
        for bad in [
            input.replace("\"10.25\"", "\"0\""),
            input.replace("\"10.25\"", "\"-1\""),
            input.replace("\"ema\"", "\"manual\""),
            input.replace("revision\":1", "revision\":0"),
        ] {
            assert!(
                !serde_json::from_str::<StrategyRequest>(&bad)
                    .unwrap()
                    .valid()
            );
        }
        assert!(
            serde_json::from_str::<StrategyRequest>(&input.replace("\"assign\"", "\"unverified\""))
                .is_err()
        );
    }
}

#[cfg(test)]
#[path = "trading_property_tests.rs"]
mod trading_property_tests;
