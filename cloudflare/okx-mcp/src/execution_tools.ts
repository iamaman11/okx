import {isObject,type Json} from './shared.js';
import {normalizeDecimal} from './decimal.js';
type Schema=Record<string,any>;
const text=(max=128):Schema=>({type:'string',minLength:1,maxLength:max});
const artifactId={type:'string',pattern:'^sha256:[0-9a-f]{64}$'};
const decisionJob={type:'string',pattern:'^[0-9a-f]{64}$'};
const annotationText=(max:number):Schema=>({...text(max),pattern:'\\S'});
const token={...text(),minLength:8,pattern:'^[-\\w]+$'};
// Count all wire digits without binary floats or implicit rounding.
const money={type:'string',pattern:'^(?!\\d{29})(?!0(?:\\.0+)?$)(?:0|[1-9]\\d*)(?:\\.\\d+)?$',maxLength:29};
const integer=(min=0,max=Number.MAX_SAFE_INTEGER):Schema=>({type:'integer',minimum:min,maximum:max});
// The public MCP contract must accept exactly the eight Native closed-bar periods.
export const SUPPORTED_CANDLE_TIMEFRAMES_MS=[60000,180000,300000,900000,1800000,3600000,14400000,86400000] as const;
const timeframe:Schema={enum:[...SUPPORTED_CANDLE_TIMEFRAMES_MS]};
// Enum values already constrain JSON types; omit redundant type to keep tools/list bounded.
const choice=(...values:string[]):Schema=>({enum:values});
const array=(items:Schema,max=32):Schema=>({type:'array',items,maxItems:max,uniqueItems:true});
const object=(properties:Schema,required=Object.keys(properties)):Schema=>({type:'object',properties,required,additionalProperties:false});
// Every multi-action tool is a oneOf of >=2 branches and every branch requires
// its action discriminator. Omitting a redundant branch-level `type:object`
// preserves the union's accepted values (including rejection of non-objects)
// while keeping required and additionalProperties strict. Standalone trade
// tools restore the explicit object type below.
const action=(name:string,props:Schema={},required=Object.keys(props)):Schema=>{
 const {type:_type,...strict}=object({action:{const:name},...props},['action',...required]);
 return strict;
};
const account=text();const mutation={idempotency_key:token};
const limits=object({max_modelled_loss_usdt:money,max_order_loss_usdt:money,max_notional_usdt:{anyOf:[money,{type:'null'}]},max_leverage:{anyOf:[money,{type:'null'}]},max_daily_realized_loss_usdt:{anyOf:[money,{type:'null'}]},max_drawdown_ratio:{anyOf:[{type:'string',pattern:'^(?:0(?:\\.[0-9]{1,27})?|1(?:\\.0{1,27})?)$',maxLength:29},{type:'null'}]},allowed_instruments:array(text(64))});
const limitsWithEntry=object({...limits.properties,max_entry_usd:money},limits.required);
const sizing={oneOf:[object({contracts:money}),object({max_loss_usd:money}),object({entry_budget_usd:money})]};
const constraints=object({type:choice('limit','market','post_only','ioc','fok'),limit_price:money,reference:text(),max_entry_usd:money,max_slippage_bps:integer(0,10000)},['type','max_slippage_bps']);
const protection={oneOf:[object({stop_price:money}),object({stop_distance_bps:integer(1,10000)})]};
const trade={operation:choice('open','add','reduce','close','replace'),strategy_instance:text(64),instrument:text(64),side:choice('long','short'),sizing,order:constraints,protection};
// The live Engine supports only StrategyParametersV1 and definition version 1.
// Research shares the same supported EMA period bounds.
const liveStrategyParams=object({fast:integer(1,999),slow:integer(2,1000)});
const ema=liveStrategyParams;
const researchParameters={oneOf:[ema,object({lookback:integer(2,1000)})]};
const costs=object({maker_fee_bps:{type:'number',minimum:0,maximum:1000},taker_fee_bps:{type:'number',minimum:0,maximum:1000},slippage_bps:{type:'number',minimum:0,maximum:1000},funding_mode:choice('observed','zero_assumption')});
const range={instruments:array(text(64),100),timeframe_ms:timeframe,start_ms:integer(0),end_ms:integer(1)};
const researchStrategies=choice('ema_cross_v1','ema_momentum_confirm_v1','close_breakout_v1');
const research={...mutation,...range,instruments:{...array(text(64),8),minItems:1},strategy_id:researchStrategies,costs,data_mode:choice('counterfactual','historical_observed'),seed:integer()};
const instance={instance_id:text(64)};
const number=(minimum=0,maximum=Number.MAX_SAFE_INTEGER)=>({type:'number',minimum,maximum});
export const MARKET_OPERATORS=["returns","log_returns","realized_volatility","downside_volatility","max_drawdown","pearson_correlation","ema","rolling_mean","atr","rsi","spread_bps","volume_change","oi_change","funding_sum","position_size","cost_estimate"] as const;
// The evolving operator catalog is exposed on demand by market.capabilities.
const MARKET_OPERATOR_SET:ReadonlySet<string>=new Set(MARKET_OPERATORS);
const knownMarketOperator=(value:unknown):boolean=>
 typeof value==='string'&&MARKET_OPERATOR_SET.has(value);
const marketParameters=object({ema_period:integer(1,1000),atr_period:integer(1,1000),rsi_period:integer(1,1000),budget:number(0.000000001),price:number(0.000000001),stop_distance:number(0.000000001,0.999999999),notional:number(),fee_bps:number(0,10000),slippage_bps:number(0,10000)},[]);
const stepId={type:'string',pattern:'^[a-z0-9_]{1,32}$'};
const compositionStep=object({id:stepId,op:choice('returns_series','log_returns_series','rolling_mean','rolling_sum','rolling_max','rolling_min','rolling_range','rolling_quantile','rolling_frequency','rolling_pearson','rolling_beta','rolling_zscore','rolling_stddev','ema_series','wilder_series','scale_series','add_series','subtract_series','divide_series','multiply_series','abs_series','sign_series','log_series','exp_series','sqrt_series','and','or','not','if_else','lag','greater_than','greater_than_series','less_than','less_than_series','rising_edge','falling_edge','cooldown','forward_return_label'),input:stepId,other:stepId,period:integer(1,1000),quantile_bps:integer(0,10000),threshold:{type:'number'},factor:{type:'number'},when:stepId},['id','op','input']);
const composition=object({version:choice('okx.market.composition/v1'),steps:{type:'array',items:compositionStep,minItems:1,maxItems:32},result_steps:{type:'array',items:stepId,minItems:1,maxItems:14}});
// The same checked causal graph as market.screen, interpreted as a Research
// target position. It never becomes a live strategy or a financial command.
// The graph target domain is exactly short / flat / long, not an arbitrary number.
const graphTarget:Schema={enum:[-1,0,1]};
const graphSignal=object({version:choice('okx.graph-signal/v1'),graph:composition,
 signal_step:stepId,target_if_true:graphTarget,target_if_false:graphTarget,
 missing:choice('hold','flat')});
const publicLegacyGraphSpec={type:'object',properties:{...graphSignal.properties,graph:{type:'object'}},
 required:graphSignal.required};
// Edge exposes a smaller bounded slice of the Research local IPC contract.
// All six OHLCV values are optionally observed; null means missing, never 0.
// This operation computes Research evidence only and has no financial identity.
const graphIdentity={type:'string',minLength:1,maxLength:128,pattern:'^[A-Za-z0-9_.:-]+$'};
const positiveGraphValue={type:'number',minimum:Number.MIN_VALUE};
const graphBar=object({time_ms:integer(1),open:{anyOf:[positiveGraphValue,{type:'null'}]},
 high:{anyOf:[positiveGraphValue,{type:'null'}]},low:{anyOf:[positiveGraphValue,{type:'null'}]},
 close:{anyOf:[positiveGraphValue,{type:'null'}]},volume:{anyOf:[{type:'number',minimum:0},{type:'null'}]}});
const evaluateGraphSignal=action('evaluate_graph_signal',{
 schema:choice('okx.research.graph-signal-input/v1'),strategy_id:graphIdentity,
 strategy_version:graphIdentity,instrument:graphIdentity,
 timeframe_ms:integer(1000,2678400000),available_at_ms:integer(),
 spec:graphSignal,bars:{type:'array',items:graphBar,minItems:1,maxItems:256},
});
export const EVALUATE_CAPTURED_GRAPH_SIGNAL='evaluate_captured_graph_signal';
const capturedGraphSignalRequest=object({
 schema:choice('okx.research.captured-graph-signal-request/v1'),strategy_id:graphIdentity,
 strategy_version:graphIdentity,instrument:{type:'string',pattern:'^[A-Z0-9-]{1,64}$'},
 timeframe_ms:timeframe,limit:integer(1,1000),spec:graphSignal,
});
const evaluateCapturedGraphSignal=action(EVALUATE_CAPTURED_GRAPH_SIGNAL,capturedGraphSignalRequest.properties);
// A native-grid predicate cannot silently turn an unavailable higher-timeframe
// observation into false or into a target position. Its exact output is 0/1/null.
const causalStep=object({...compositionStep.properties,
 op:choice(...compositionStep.properties.op.enum.filter((op:string)=>op!=='forward_return_label'))},
 compositionStep.required);
const causalComposition={...composition,properties:{...composition.properties,
 steps:{...composition.properties.steps,items:causalStep}}};
export const EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL='evaluate_captured_named_graph_signal';
export const REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL='replay_captured_named_graph_signal';
const functionKey=object({name:stepId,revision:integer(0,4294967295)});
const seriesUnit=choice('price','contracts','native_volume','ratio','boolean','event','outcome_ratio',
 'annualized_ratio','coefficient','index','bps','quantity','quote_currency');
const namedNode={oneOf:[
 object({type:{const:'step'},...causalStep.properties},['type',...causalStep.required]),
 object({type:{const:'call'},id:stepId,function:functionKey,
  arguments:{type:'array',items:stepId,maxItems:16}}),
]};
const namedNodes={type:'array',items:namedNode,maxItems:32};
const namedDefinition=object({key:functionKey,
 arguments:{type:'array',items:object({name:stepId,unit:seriesUnit}),maxItems:16},
 body:namedNodes,output:stepId,output_unit:seriesUnit});
const namedSnapshot=object({definitions:{type:'array',items:namedDefinition,maxItems:32},
 content_sha256:artifactId});
const namedGraph=object({nodes:{...namedNodes,minItems:1},
 result_steps:{...composition.properties.result_steps,uniqueItems:true}});
const namedSpec=object({graph:namedGraph,signal_step:stepId,target_if_true:graphTarget,
 target_if_false:graphTarget,missing:choice('hold','flat')});
const capturedNamedGraphSignalRequest=object({...capturedGraphSignalRequest.properties,
 schema:{const:'okx.research.captured-named-graph-signal-request/v1'},spec:namedSpec,snapshot:namedSnapshot});
const capturedNamedGraphSignalReplayRequest=object({
 schema:{const:'okx.research.captured-named-graph-signal-replay-request/v1'},artifact_id:artifactId,
});
const evaluateCapturedNamedGraphSignal=action(EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL,
 capturedNamedGraphSignalRequest.properties);
const replayCapturedNamedGraphSignal=action(REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL,
 capturedNamedGraphSignalReplayRequest.properties);
const jointPredicate=object({...graphSignal.properties,graph:causalComposition,target_if_true:{const:1},
 target_if_false:{const:0},missing:{const:'hold'}});
const universe=object({instrument_type:choice('SPOT','SWAP','FUTURES'),settle_currency:text(16),after_instrument:text(64),reference_generation:text(128),limit:integer(1,100),rank_globally:{type:'boolean'}},['instrument_type']);
const screenCompare=action('screen',{...range,universe,fields:{...array(text(64),14),minItems:1},composition,parameters:marketParameters,filters:array(object({field:text(64),min:number(-Number.MAX_SAFE_INTEGER),max:number(-Number.MAX_SAFE_INTEGER)},['field']),16),sort:object({field:text(64),descending:{type:'boolean'}},['field']),limit:integer(1,50),cursor:text(512)},['fields','timeframe_ms','start_ms','end_ms','limit']);
screenCompare.properties.action=choice('screen','compare');
screenCompare.allOf=[{oneOf:[{required:['instruments']},{required:['universe']}]},
 {if:{properties:{action:{const:'compare'}}},then:{required:['instruments']}}];
const portfolioHistory=action('summary',{accounts:array(account),start_ms:integer(0),end_ms:integer(1),strategies:array(text()),currencies:array(text(16)),cursor:text(512),limit:integer(1,50)},['accounts','start_ms','end_ms','limit']);portfolioHistory.properties.action=choice('summary','history');
// These pairs differ only by action; share strict schemas, not public semantics.
const pauseResume=action('pause',{account,...mutation,expected_revision:integer()});pauseResume.properties.action=choice('pause','resume');
const researchRun=action('backtest',{...research,parameters:researchParameters,variants:array(researchParameters,64)},Object.keys(research).filter(k=>k!=='seed'));
researchRun.properties.action=choice('backtest','grid');
researchRun.allOf=[{oneOf:[{required:['parameters']},{required:['variants']}]},
 {if:{properties:{action:{const:'backtest'}}},then:{required:['parameters']}},
 {if:{properties:{action:{const:'grid'}}},then:{required:['variants']}}];
const {strategy_id:_unusedGraphStrategy,...graphResearch}=research;
const graphInput={oneOf:[object({kind:{const:'live_closed_candles'}}),
 object({kind:{const:'pinned_dataset'},artifact_id:artifactId})]};
const graphBacktest=action('graph_backtest',{...graphResearch,graph_signal:graphSignal,input:graphInput},
 Object.keys(graphResearch).filter(key=>key!=='seed').concat('graph_signal'));
// Research-only pinned graph grid: vary declared scalar parameters, never
// source bindings, operation IDs, dependencies, or live Engine rules.
const graphParameterValue={oneOf:[
 object({kind:{const:'period'},value:integer(1,1000)}),
 object({kind:{const:'quantile_bps'},value:integer(0,10000)}),
 object({kind:choice('threshold','factor'),value:{type:'number'}}),
]};
const graphOverride=object({step_id:stepId,parameter:graphParameterValue});
const graphVariant=object({id:stepId,overrides:{type:'array',items:graphOverride,minItems:1,maxItems:8}});
const graphFragment=object({version:choice('okx.graph-fragment/v1'),content_sha256:artifactId,
 steps:{type:'array',items:causalStep,minItems:1,maxItems:32}});
const pinnedGraphInput=object({kind:{const:'pinned_dataset'},artifact_id:artifactId});
const graphGrid=action('graph_grid',{...graphResearch,input:pinnedGraphInput,
 graph_signal:graphSignal,fragment:graphFragment,
 variants:{type:'array',items:graphVariant,minItems:1,maxItems:100},
 costs,data_mode:choice('counterfactual')},
 Object.keys(graphResearch).filter(key=>key!=='seed').concat('input','graph_signal','variants'));
// New asynchronous Research-only stress projection over one verified immutable
// GraphGrid v2 export. Deltas are additive, adverse and bounded; no source
// graph, variant override, costs baseline or Engine instruction is writable.
const graphGridCostScenario=object({id:stepId,
 taker_fee_delta_bps:integer(0,1000),slippage_delta_bps:integer(0,1000)});
const graphGridCostStress=action('graph_grid_cost_stress',{
 idempotency_key:token,source:object({job_id:decisionJob,result_id:artifactId}),
 scenarios:{type:'array',items:graphGridCostScenario,minItems:1,maxItems:4}});
// Derived OOS diagnostics inherit the complete immutable train cost-stress
// scenario set; no OOS-targeted cost choice, graph override or winner mutation.
const graphGridOosCostStress=action('graph_grid_oos_cost_stress',{
 idempotency_key:token,source:object({job_id:decisionJob,result_id:artifactId})});
// Chronological attribution of the same original frozen-winner OOS ledgers.
// Exactly three fixed windows are native-owned; no editable OOS partition,
// winner, graph, cost scenario, trading instruction or data source.
const graphGridOosTemporalAttribution=action('graph_grid_oos_temporal_attribution',{
 idempotency_key:token,source:object({job_id:decisionJob,result_id:artifactId})});
// Aggregate only completed immutable temporal OOS jobs. Native owns
// chronology, economic compatibility and non-overlap; callers have no choice
// of graph, winner, costs, OOS windows or post-hoc period weights.
const graphGridOosMultiPeriodRobustness=action('graph_grid_oos_multi_period_robustness',{
 idempotency_key:token,sources:{type:'array',minItems:2,maxItems:8,
  items:object({job_id:decisionJob,result_id:artifactId})}});
// Carry one SHA-bound train-selected Grid anchor onto 1–8 independent pinned
// target datasets. Only immutable refs cross the Edge; Native freezes the
// graph, winner and economics and enforces chronology/source compatibility.
const graphGridAnchorTransfer=action('graph_grid_anchor_transfer',{
 idempotency_key:token,anchor:object({job_id:decisionJob,result_id:artifactId}),
 targets:{type:'array',minItems:1,maxItems:8,
  items:object({job_id:decisionJob,result_id:artifactId})}});
const compareResults=action('compare_results',{results:{type:'array',
 items:object({job_id:decisionJob,result_id:artifactId}),minItems:2,maxItems:8}});
// Research-only descriptive two-port study. Pinned OHLCV has an immutable
// checksum but does NOT prove historical venue publication time.
const spotInstrument:Schema={type:'string',pattern:'^[A-Z0-9]{1,32}-[A-Z0-9]{1,32}$',maxLength:65};
// P1-C3 creates SHA-verified immutable Research source evidence from OKX's
// public confirmed-closed SPOT and Linear SWAP candle port. No caller-supplied OHLCV arrays,
// provenance override, account identity, or financial execution instructions.
const pinInstrument:Schema={type:'string',pattern:'^[A-Z0-9]{1,32}-[A-Z0-9]{1,32}(?:-SWAP)?
// P1-E1: native Research exclusively owns the durable catalogue lease and
// reachability-checked retention. The Edge exposes no filesystem path, raw
// artifact deletion, time override or account/order operations.
const retentionOperation={oneOf:[
 object({type:choice('inspect','pin','unpin'),job_id:decisionJob}),
 object({type:{const:'collect'},dry_run:{type:'boolean'},limit:integer(1,128)},['type','limit']),
]};
const retention=action('retention',{operation:retentionOperation});
// The legacy full manifest is still available with omitted `section`, while
// a compact overview and individually typed descriptors avoid a near-limit
// capabilities response when new Research actions are added.
const researchCapabilitySections=choice('overview','pin_dataset','dated_source','named_historical','retention','strategy_ids',
 'graph_backtest','graph_grid','graph_grid_cost_stress','graph_grid_oos_cost_stress',
 'graph_grid_oos_temporal_attribution','graph_grid_oos_multi_period_robustness',
 'graph_grid_anchor_transfer','compare_results','event_study','multivariate_study','hypothesis_study','hypothesis_family','basket_backtest','linear_backtest','mixed_backtest','dated_backtest','joint_analysis','joint_graph_study',
 'portfolio_backtest','joint_gate_portfolio_backtest','portfolio_anchor_transfer','pair_residual_study',
 'strategy_compositions','strategy_definitions','supported_data_modes',
 'unavailable_data_modes','timeframes_ms','limits','resource_proof',
 'ipc_isolation','result_views','decisions','oos','economics','source_evidence');
const jointPort=object({instrument:spotInstrument,timeframe_ms:timeframe,
 start_ms:integer(0),end_ms:integer(1),artifact_id:artifactId});
const jointJoin={oneOf:[object({kind:{const:'exact_closed'}}),
 object({kind:{const:'last_completed'},max_age_ms:integer(1,604800000)})]};
const eventStudySpec=object({version:choice('okx.research.event-study/v1'),
 graph:{...causalComposition,properties:{...causalComposition.properties,
  result_steps:{...causalComposition.properties.result_steps,maxItems:1}}},
 horizon_bars:integer(1,1000)});
export const MULTIVARIATE_STUDY_ACTION='multivariate_study';
const analyticalInstrument={type:'string',pattern:'^[A-Z0-9]{1,32}-(?:[A-Z0-9]{1,32}(?:-SWAP|-[0-9]{6})?|USD_UM-[0-9]{6})$',maxLength:70};
const analyticalPort=object({...jointPort.properties,instrument:analyticalInstrument});
const eventStudy=action('event_study',{idempotency_key:token,dataset:analyticalPort,
 study:eventStudySpec,data_mode:choice('counterfactual')});
function validAnalyticalInstrument(value:unknown):boolean {
 if(typeof value!=='string'||!matches(analyticalInstrument,value))return false;
 const parts=value.split('-');
 if(parts.length===2||parts[2]==='SWAP')return parts[0]!==parts[1];
 return datedQuote(value)!==undefined;
}
const multivariatePort=object({name:stepId,dataset:analyticalPort,
 graph:eventStudySpec.properties.graph,join:jointJoin,
 aggregation:object({version:choice('okx.research.closed-ohlcv/v1'),timeframe_ms:timeframe})
},['name','dataset','graph','join']);
const multivariateSpec=object({
 version:choice('okx.research.multivariate/v1'),
 decision_timeframe_ms:timeframe,decision_start_ms:integer(0),decision_end_ms:integer(1),
 ports:{type:'array',items:multivariatePort,minItems:1,maxItems:8},graph:causalComposition,
});
const multivariateStudy=action(MULTIVARIATE_STUDY_ACTION,{
 idempotency_key:token,study:multivariateSpec,data_mode:choice('counterfactual')});
export const HYPOTHESIS_STUDY_ACTION='hypothesis_study';
export const HYPOTHESIS_FAMILY_ACTION='hypothesis_family';
const hypothesisCondition={oneOf:[
 object({kind:{const:'native'},dataset:analyticalPort,graph:eventStudySpec.properties.graph}),
 object({kind:{const:'multivariate'},study:object({...multivariateSpec.properties,
  graph:eventStudySpec.properties.graph})}),
]};
const futureOutcome={oneOf:[
 object({kind:choice('terminal_return','maximum_upward_excursion','maximum_downward_excursion','close_path_drawdown')}),
 object({kind:{const:'first_level_crossing'},direction:{const:'up'},threshold_bps:integer(1,4294967295)}),
 object({kind:{const:'first_level_crossing'},direction:{const:'down'},threshold_bps:integer(1,9999)}),
]};
const hypothesisOutcome=object({version:choice('okx.research.hypothesis-outcome/v1'),
 horizon_bars:integer(1,1000),train_end_closed_ms:integer(1),outcome:futureOutcome});
const hypothesisStudy=action(HYPOTHESIS_STUDY_ACTION,{
 idempotency_key:token,study:object({version:choice('okx.research.hypothesis/v1'),
  condition:hypothesisCondition,outcome_dataset:analyticalPort,outcome:hypothesisOutcome}),
 data_mode:choice('counterfactual')});
const hypothesisFamily=action(HYPOTHESIS_FAMILY_ACTION,{
 idempotency_key:token,study:object({version:choice('okx.research.hypothesis-family/v1'),
  members:{type:'array',minItems:2,maxItems:8,items:object({
   id:{type:'string',pattern:'^[A-Za-z0-9_-]{1,32}$'},condition:hypothesisCondition})},
  outcome_dataset:analyticalPort,outcome:hypothesisOutcome}),
 data_mode:choice('counterfactual')});
const jointAnalysis=action('joint_analysis',{idempotency_key:token,
 primary:jointPort,secondary:jointPort,join:jointJoin,
 data_mode:choice('counterfactual')});
const jointGraphStudy=action('joint_graph_study',{idempotency_key:token,
 primary:jointPort,secondary:jointPort,join:jointJoin,
 primary_graph:jointPredicate,secondary_graph:jointPredicate,
 gate:choice('and','or'),data_mode:choice('counterfactual')});
// One quote balance, two SHA-pinned SPOT sources; not a trading operation.
const portfolioSignalWeights=object({on_true_bps:integer(0,10000),on_false_bps:integer(0,10000)});
const portfolioExecutionRules=object({primary_lot_size:money,secondary_lot_size:money,
 min_notional_quote:money});
const portfolioCosts=object({maker_fee_bps:{const:0},taker_fee_bps:number(0,10000),
 slippage_bps:number(0,9999),funding_mode:{const:'zero_assumption'}});
export const BASKET_BACKTEST_ACTION='basket_backtest';
const basketAsset=object({dataset:jointPort,graph:eventStudySpec.properties.graph,
 weights:portfolioSignalWeights,lot_size:money,min_notional_quote:money});
const basketStudy=action(BASKET_BACKTEST_ACTION,{idempotency_key:token,
 study:object({version:choice('okx.research.basket/v1'),
  capital:object({currency:text(32),amount:money}),
  assets:{type:'array',items:basketAsset,minItems:1,maxItems:8},
  costs:portfolioCosts,train_end_closed_ms:integer(1)}),
 data_mode:choice('counterfactual')});
export const LINEAR_BACKTEST_ACTION='linear_backtest';
const signedContracts={type:'string',pattern:"^(?:0|-?(?!0(?:\\.0+)?$)(?:0|[1-9]\\d*)(?:\\.\\d+)?)$",maxLength:30};
const linearLeg=object({instrument:{type:'string',pattern:'^[A-Z0-9]{1,32}-[A-Z0-9]{1,32}-SWAP$',maxLength:70},
 experiment_artifact:artifactId,graph:eventStudySpec.properties.graph,
 on_true_contracts:signedContracts,on_false_contracts:signedContracts,contract_lot:money,
 initial_margin_bps:integer(1,10000),maintenance_margin_bps:integer(1,10000)});
const linearStudy=action(LINEAR_BACKTEST_ACTION,{idempotency_key:token,
 study:object({version:choice('okx.research.linear-study/v1'),
  capital:object({currency:text(32),amount:money}),start_ms:integer(),end_ms:integer(1),
  timeframe_ms:timeframe,train_end_closed_ms:integer(1),
  legs:{type:'array',items:linearLeg,minItems:1,maxItems:8},
  costs:object({...portfolioCosts.properties,funding_mode:{const:'observed'}})}),
 data_mode:choice('counterfactual')});
export const MIXED_BACKTEST_ACTION='mixed_backtest';
const spotTarget={type:'string',pattern:"^(?:0|(?!0(?:\\.0+)?$)(?:0|[1-9]\\d*)(?:\\.\\d+)?)$",maxLength:29};
const mixedSpotLeg=object({dataset:jointPort,graph:eventStudySpec.properties.graph,
 on_true_base:spotTarget,on_false_base:spotTarget,base_lot:money,min_notional_quote:money});
const mixedStudy=action(MIXED_BACKTEST_ACTION,{idempotency_key:token,
 study:object({version:choice('okx.research.mixed-study/v1'),
  linear:linearStudy.properties.study,spot_legs:{type:'array',items:mixedSpotLeg,minItems:1,maxItems:7}}),
 data_mode:choice('counterfactual')});
export const DATED_SOURCE_ACTION='dated_source';
export const DATED_BACKTEST_ACTION='dated_backtest';
const datedInstrument={type:'string',pattern:'^[A-Z0-9]+-(?:[A-Z0-9]+|USD_UM)-[0-9]{6}$',maxLength:64};
function datedQuote(instrument:unknown):string|undefined {
 if(typeof instrument!=='string'||!matches(datedInstrument,instrument))return undefined;
 const [base,familyQuote]=instrument.split('-');
 const quote=familyQuote==='USD_UM'?'USD':familyQuote;
 return base!==quote?quote:undefined;
}
const datedSource=action(DATED_SOURCE_ACTION,{idempotency_key:token,
 operation:{oneOf:[
  object({kind:{const:'reference'},instrument:datedInstrument}),
  object({kind:{const:'delivery'},reference_capture_artifact:artifactId}),
  object({kind:{const:'dataset'},reference_capture_artifact:artifactId,
   delivery_capture_artifact:{anyOf:[artifactId,{type:'null'}]},timeframe_ms:timeframe,
   start_ms:integer(1),end_ms:integer(1)},['kind','reference_capture_artifact','timeframe_ms','start_ms','end_ms'])
 ]}});
const datedLeg=object({instrument:datedInstrument,dataset_artifact:artifactId,
 start_ms:integer(),end_ms:integer(1),graph:eventStudySpec.properties.graph,
 on_true_contracts:signedContracts,on_false_contracts:signedContracts,
 initial_margin_bps:integer(1,10000),maintenance_margin_bps:integer(1,10000),
 settlement_fee_bps:integer(0,10000)});
const datedStudy=action(DATED_BACKTEST_ACTION,{idempotency_key:token,
 study:object({version:choice('okx.research.dated-study/v1'),
  capital:object({currency:text(32),amount:money}),start_ms:integer(),end_ms:integer(1),
  timeframe_ms:timeframe,train_end_closed_ms:integer(1),
  dated_legs:{type:'array',items:datedLeg,minItems:1,maxItems:8},
  swap_legs:{type:'array',items:linearLeg,maxItems:7},
  spot_legs:{type:'array',items:mixedSpotLeg,maxItems:7},
  costs:object({...portfolioCosts.properties,funding_mode:choice('observed','zero_assumption')})}),
 data_mode:choice('counterfactual')});
// P1-C1 is opt-in: the original P1-B1 wire is byte-for-byte unchanged when
// `validation` is omitted. Existing weights are the implicit `base` candidate.
const portfolioCandidateId:Schema={type:'string',pattern:'^[a-z0-9_-]{1,32}$',minLength:1,maxLength:32};
const portfolioWeightCandidate=object({id:portfolioCandidateId,
 primary_weights:portfolioSignalWeights,secondary_weights:portfolioSignalWeights});
const portfolioValidation=object({kind:{const:'expanding_walk_forward'},
 train_fraction_bps:integer(5000,9000),folds:integer(2,4),
 candidates:{type:'array',minItems:1,maxItems:7,items:portfolioWeightCandidate}});
const namedHistoricalCosts=object({maker_fee_bps:number(0,10000),
 taker_fee_bps:number(0,10000),slippage_bps:number(0,10000),observed_funding:{const:false}});
const namedBacktestRecipe=object({dataset_artifact_id:artifactId,instrument:spotInstrument,
 timeframe_ms:timeframe,start_ms:integer(0),end_ms:integer(1),graph:namedSpec,
 snapshot:namedSnapshot,costs:namedHistoricalCosts,seed:integer()});
const namedGridRecipe=object({template:namedBacktestRecipe,
 variants:{type:'array',items:graphVariant,minItems:1,maxItems:100}});
const namedPortfolioPredicate=object({...namedSpec.properties,target_if_true:{const:1},
 target_if_false:{const:0},missing:{const:'hold'}});
const namedPortfolioRecipe=object({primary:jointPort,secondary:jointPort,
 primary_graph:namedPortfolioPredicate,secondary_graph:namedPortfolioPredicate,
 snapshot:namedSnapshot,primary_weights:portfolioSignalWeights,secondary_weights:portfolioSignalWeights,
 rules:portfolioExecutionRules,costs:portfolioCosts});
const namedGraphBacktest=action('named_graph_backtest',{idempotency_key:token,recipe:namedBacktestRecipe});
const namedGraphGrid=action('named_graph_grid',{idempotency_key:token,recipe:namedGridRecipe});
const namedPortfolioBacktest=action('named_portfolio_backtest',{idempotency_key:token,recipe:namedPortfolioRecipe});
const portfolioBacktest=action('portfolio_backtest',{idempotency_key:token,
 primary:jointPort,secondary:jointPort,
 primary_graph:jointPredicate,secondary_graph:jointPredicate,
 primary_weights:portfolioSignalWeights,secondary_weights:portfolioSignalWeights,
 rules:portfolioExecutionRules,costs:portfolioCosts,data_mode:choice('counterfactual'),
 validation:portfolioValidation},
 ['idempotency_key','primary','secondary','primary_graph','secondary_graph',
  'primary_weights','secondary_weights','rules','costs','data_mode']);
// P1-D1: both causal predicates feed one AND/OR gate. The resulting Boolean
// controls two joint target allocations within a single cash-only SPOT ledger;
// a missing predicate preserves the native UNKNOWN/no-trade distinction.
const portfolioPairBps=object({primary_bps:integer(0,10000),secondary_bps:integer(0,10000)});
const portfolioGateTargets=object({on_true:portfolioPairBps,on_false:portfolioPairBps});
const jointGatePortfolioBacktest=action('joint_gate_portfolio_backtest',{
 idempotency_key:token,primary:jointPort,secondary:jointPort,
 primary_graph:jointPredicate,secondary_graph:jointPredicate,
 gate:choice('and','or'),targets:portfolioGateTargets,
 rules:portfolioExecutionRules,costs:portfolioCosts,data_mode:choice('counterfactual')});
// P1-C2: freeze the last train-selected P1-C1 candidate, native causal graphs,
// ledger constraints and costs, then replay on independent later paired SPOT
// periods. Only exact SHA-pinned target datasets may vary across periods.
const portfolioTransferTarget=object({primary:jointPort,secondary:jointPort});
const portfolioAnchorTransfer=action('portfolio_anchor_transfer',{
 idempotency_key:token,anchor:object({job_id:decisionJob,result_id:artifactId}),
 targets:{type:'array',minItems:2,maxItems:4,items:portfolioTransferTarget}});
// Dimensionless return-only models. The fitted variant trains on a bounded
// historical prefix and freezes its coefficients for the untouched suffix;
// the diagnostic variant adds OOS evidence, not a trading/cointegration proof.
const fixedReturnBeta=object({kind:{const:'fixed_return_beta'},beta:number(-1000,1000)});
const trainPrefixReturnOls=object({kind:choice('train_prefix_return_ols_v1',
 'train_prefix_return_ols_diagnostics_v1','lagged_return_ols_v1'),
 train_fraction_bps:integer(5000,9000)});
// Expanding train prefixes, disjoint chronological holdouts, ex-post returns.
// This is NOT a pre-close price forecast or a trading signal.
const expandingWalkForwardReturnOlsV1=object({kind:{const:'expanding_walk_forward_return_ols_v1'},
 train_fraction_bps:integer(5000,9000),folds:integer(2,4)});
// P1-A3c3: bounded deterministic fraction-major/fold-minor grid. Native
// validation remains authoritative for resource, source and time admission.
const sensitivityWalkForwardV1=object({kind:{const:'sensitivity_walk_forward_v1'},
 fraction_start_bps:integer(5000,9000),fraction_step_bps:integer(0,4000),
 fraction_count:integer(1,8),folds_start:integer(2,4),folds_count:integer(1,3)});
// The secondary return predictor is from the previous *closed* bar, not the
// concurrent target close. Publication-time proof and trading are unavailable.
 const pairResidualStudy=action('pair_residual_study',{idempotency_key:token,
 primary:jointPort,secondary:jointPort,model:{oneOf:[fixedReturnBeta,trainPrefixReturnOls,expandingWalkForwardReturnOlsV1,sensitivityWalkForwardV1]},
 data_mode:choice('counterfactual')});
const exactSigned={type:'string',pattern:'^-?(?:0|[1-9]\\d*)(?:\\.\\d+)?$',maxLength:29};
const economicAmount=object({currency:text(16),amount:exactSigned});
const economicCase=object({instrument:text(64),product:choice('spot','linear_swap','inverse_swap','option'),
 side:choice('long','short'),quantity:money,entry_price:money,exit_price:money,
 contract_type:choice('linear','inverse'),contract_value:money,
 contract_value_currency:text(16),settle_currency:text(16),
 fees:economicAmount,funding:economicAmount},
 ['instrument','product','side','quantity','entry_price','exit_price','fees','funding']);
export const ACTION_SCHEMAS:Record<string,Schema[]>={
 accounts:[action('list'),action('status',{account}),action('connect',{...mutation,credential_ref:text(),alias:text(64),label:text(128),limits,enabled:{type:'boolean'}},['idempotency_key','credential_ref','alias','limits','enabled']),pauseResume,action('set_limits',{account,...mutation,expected_revision:integer(),limits:limitsWithEntry})],
 strategies:[
  action('list',{account}),
  action('status',{account,...instance}),
  action('create',{account,...mutation,...instance,definition_id:text(64),version:integer(1,1),parameters:liveStrategyParams,instruments:array(text(64)),timeframe_ms:timeframe,budget_usd:money}),
  action('update',{account,...mutation,...instance,expected_revision:integer(),parameters:liveStrategyParams,budget_usd:money,instruments:{...array(text(64),32),minItems:1},timeframe_ms:timeframe},['account','idempotency_key','instance_id','expected_revision','parameters','budget_usd']),
  action('restore_configuration',{account,...mutation,...instance,expected_revision:integer(2),source_revision:integer(1)}),
  action('start',{account,...mutation,...instance,expected_revision:integer(1),configuration_digest:{type:'string',pattern:'^[0-9a-f]{64}$'}}),
  action('stop',{account,...mutation,...instance}),
  action('capital_assign',{account,...mutation,...instance,direction:choice('assign','release'),amount_usd:money,expected_authority_revision:integer(1)},['account','idempotency_key','instance_id','direction','amount_usd','expected_authority_revision']),
 ],
 market:[screenCompare,action('instruments',{asset:text(16),settle_currency:text(16)},['asset']),action('snapshot',{instrument:text(64)}),action('microstructure',{instrument:text(64),size_contracts:money},['instrument']),action('capabilities')],
 research:[action('record_decision',{job_id:decisionJob,result_id:artifactId,expected_decision_id:artifactId,selection_artifact:artifactId,name:annotationText(128),hypothesis:annotationText(4096),status:choice('accepted','rejected','deferred'),reason:annotationText(2048)},['job_id','result_id','name','hypothesis','status','reason']),action('decision',{job_id:decisionJob,decision_id:artifactId},['job_id']),action('list',{limit:integer(1,50),cursor:decisionJob},['limit']),pinDataset,retention,researchRun,graphBacktest,graphGrid,namedGraphBacktest,namedGraphGrid,namedPortfolioBacktest,graphGridCostStress,graphGridOosCostStress,graphGridOosTemporalAttribution,graphGridOosMultiPeriodRobustness,graphGridAnchorTransfer,portfolioAnchorTransfer,compareResults,eventStudy,multivariateStudy,hypothesisStudy,hypothesisFamily,basketStudy,linearStudy,mixedStudy,datedSource,datedStudy,jointAnalysis,jointGraphStudy,portfolioBacktest,jointGatePortfolioBacktest,pairResidualStudy,evaluateGraphSignal,evaluateCapturedGraphSignal,evaluateCapturedNamedGraphSignal,replayCapturedNamedGraphSignal,action('benchmark',{idempotency_key:token}),action('status',{job_id:text()}),action('cancel',{job_id:text(),...mutation}),action('result',{job_id:text(),cursor:text(512),limit:integer(1,50),view:choice('summary','trades','equity','variants','export')},['job_id','limit']),action('capabilities',{section:researchCapabilitySections},[]),action('economics',{cases:{type:'array',items:economicCase,minItems:1,maxItems:8},data_mode:choice('counterfactual','historical_observed')}),action('validate',{...range,range_mode:choice('strict','normalize'),instruments:{...array(text(64),8),minItems:1},strategy_id:researchStrategies,parameters:researchParameters,costs,data_mode:choice('counterfactual','historical_observed')},['instruments','timeframe_ms','start_ms','end_ms','strategy_id','parameters','costs','data_mode'])],
 trade:[action('preview',{account,...trade},['account','operation','strategy_instance','instrument','side','sizing','order']),action('execute',{account,...mutation,...trade,expires_in_ms:integer(1,30000)},['account','idempotency_key','operation','strategy_instance','instrument','side','sizing','order','expires_in_ms']),action('status',{account,reference:text()}),action('cancel',{account,...mutation,reference:text()}),action('close',{account,...mutation,reference:text(),expires_in_ms:integer(1,30000)}),action('capabilities',{account}),action('preflight',{account})],
 portfolio:[portfolioHistory,action('scenario',{equity_usd:money,positions:array(object({instrument:text(64),side:choice('long','short'),notional_usd:money,margin_usd:money,price_shock_bps:integer(-10000,10000),volatility_bps:integer(0,10000),liquidity_cost_bps:integer(0,10000)}),8),correlations:array(object({left:integer(0,7),right:integer(0,7),rho:number(-1,1)}),28)},['equity_usd','positions','correlations'])],
 diagnostics:[action('explain',{reference:text(),account,view:choice('finance','operation','research','storage'),cycle_id:integer(1),limit:integer(1,4)},[]),action('runtime')],
};
for(const schema of ACTION_SCHEMAS.trade){if(['preview','execute'].includes(schema.properties.action.const))schema.allOf=[{if:{properties:{operation:{enum:['open','add','replace']}}},then:{required:['protection']}}];}
ACTION_SCHEMAS.diagnostics[0].allOf=[{anyOf:[{required:['account']},{required:['reference']}]}];
// The MCP tool is the permission/approval boundary. Do not mix preview
// with real order submission under a single model-callable descriptor.
const TOOL_NOTES:Record<string,{description:string;readOnlyHint:boolean;destructiveHint:boolean}>={
 accounts:{description:'Accounts',readOnlyHint:false,destructiveHint:true},
 strategies:{description:'Trade',readOnlyHint:false,destructiveHint:true},
 // `screen` can persist a Research job. A multi-action descriptor must not
 // claim that every action is read-only; it still has no destructive effect.
 market:{description:'composition; screen may create job',readOnlyHint:false,destructiveHint:false},
 // Mixed Research actions: job creation and retention mutation share the
 // descriptor with harmless catalog/result reads. Never mark all as read-only.
 research:{description:'Jobs; verified Research capture',readOnlyHint:false,destructiveHint:true},
 portfolio:{description:'Portfolio',readOnlyHint:true,destructiveHint:false},
 diagnostics:{description:'Trace',readOnlyHint:true,destructiveHint:false},
};
const TRADE_NOTES:Record<string,{description:string;readOnlyHint:boolean;destructiveHint:boolean}>={
 preview:{description:'Preview',readOnlyHint:true,destructiveHint:false},
 execute:{description:'Real order; loss; approval/limits/STOP',readOnlyHint:false,destructiveHint:true},
 status:{description:'State',readOnlyHint:true,destructiveHint:false},
 cancel:{description:'Cancel',readOnlyHint:false,destructiveHint:true},
 close:{description:'Close',readOnlyHint:false,destructiveHint:true},
 capabilities:{description:'Caps',readOnlyHint:true,destructiveHint:false},
 preflight:{description:'Gate',readOnlyHint:true,destructiveHint:false},
};
const annotation=(meta:{readOnlyHint:boolean;destructiveHint:boolean})=>({
 readOnlyHint:meta.readOnlyHint,destructiveHint:meta.destructiveHint,openWorldHint:false
});
// Every public tool states all three risk hints, including the multi-action
// tools. Financial hosts must not infer a permissive open-world default.
// Factor identical bounded schemas; internal validation keeps every expanded
// constraint. Standard JSON Schema references preserve tools/list bounds.
function publicSchema(schema:Schema):Schema {
// g = signed finite filter bound; m = positive source budget/price;
// o = nonnegative cost bps; P = pinned joint port; W/C = portfolio weights/costs.
// Short local keys keep every strict schema page inside the 24 KiB bound.
const definitions:Record<string,Schema>={d:money,t:text(),s:text(64),b:text(16),a:artifactId,j:decisionJob,k:token,i:integer(),n:integer(1),f:timeframe,p:integer(1,50),y:integer(1,1000),r:researchStrategies,q:researchParameters,x:stepId,c:costs,e:economicAmount,h:liveStrategyParams,u:{...array(text(64),8),minItems:1},v:choice('counterfactual','historical_observed'),w:array(account),l:{type:'string',pattern:'^link_[a-f0-9]{32}$'},z:{anyOf:[money,{type:'null'}]},g:number(-Number.MAX_SAFE_INTEGER),m:number(0.000000001),o:number(0,1000),P:jointPort,AP:analyticalPort,G:jointPredicate,F:integer(5000,9000),W:portfolioSignalWeights,C:portfolioCosts,I:graphIdentity,L:publicLegacyGraphSpec,N:namedNode,U:seriesUnit,K:functionKey,O:causalStep.properties.op,S:namedSpec,H:namedSnapshot,B:namedBacktestRecipe,J:namedPortfolioPredicate,A:namedGraph,D:portfolioExecutionRules,Z:number(0,10000),Q:integer(0,10000),T:portfolioPairBps,M:spotInstrument,R:object({job_id:decisionJob,result_id:artifactId}),V:causalComposition};
 const counts:Record<string,number>={};
 const key=(node:any):string|undefined=>Object.keys(definitions).find(k=>JSON.stringify(node)===JSON.stringify(definitions[k]));
 const count=(node:any):void=>{
  if(Array.isArray(node)){node.forEach(count);return;}
  if(node&&typeof node==='object'){const k=key(node);if(k){counts[k]=(counts[k]??0)+1;return;}Object.values(node).forEach(count);}
 };
 count(schema);
 const used=Object.fromEntries(Object.entries(definitions).filter(([k])=>(counts[k]??0)>=2));
 // Large shared predicates/ports are counted as one node above. Factor their
 // repeated strict scalar children too, instead of emitting the same schema
 // strings six times inside a $defs member. This changes no accepted values.
 if('G'in used){
  // Reuse exact scalar and result-reference constraints already present in
  // the Research catalogue, including nested $defs. No admission changes.
  Object.assign(definitions,{E:graphTarget,Y:integer(2,4),
   X:{type:'array',minItems:2,maxItems:8,items:{type:'object'}}});
  for(const name of ['x','V','Q','E','o','Y','X'])used[name]=definitions[name];
 }
 if('P'in used||'AP'in used){used.a=definitions.a;used.f=definitions.f;used.i=definitions.i;used.n=definitions.n;used.s=definitions.s;}
 if('P'in used&&'B'in used)used.M=definitions.M;
 if('B'in used){used.S=definitions.S;used.H=definitions.H;used.Z=definitions.Z;used.M=definitions.M;}
 if('S'in used||'J'in used){used.A=definitions.A;used.x=definitions.x;}
 if('H'in used||'A'in used){used.N=definitions.N;used.K=definitions.K;used.U=definitions.U;used.x=definitions.x;used.a=definitions.a;}
 if('N'in used){used.K=definitions.K;if('G'in used)used.O=definitions.O;}
 const factor=(node:any):any=>{
  if(Array.isArray(node))return node.map(factor);
  if(node&&typeof node==='object'){const k=key(node);if(k&&k in used)return {$ref:'#/$defs/'+k};return Object.fromEntries(Object.entries(node).map(([k,v])=>[k,factor(v)]));}
  return node;
 };
 // Definitions can reuse other definitions too (e.g. the nullable amount
 // contains the same bounded decimal as the non-null amount). Preserve the
 // exact constraints without duplicating wire bytes inside $defs.
 const nested=(node:any):any=>Array.isArray(node)?node.map(factor):
   node&&typeof node==='object'?Object.fromEntries(Object.entries(node).map(([k,v])=>[k,factor(v)])):node;
 const shared=Object.fromEntries(Object.entries(used).map(([k,v])=>[k,nested(v)]));
 return Object.keys(used).length?{...factor(schema),$defs:shared}:schema;
}

// A linked MCP account selector is consumed by the host, outside the wire DTO.
function publicAccountsSchema():Schema {
 const variants=ACTION_SCHEMAS.accounts;
 const linkSelector={type:'string',pattern:'^link_[a-f0-9]{32}$'};
 const properties=Object.assign({},...variants.map(s=>s.properties));
 // The exact discriminator is already checked by the closed oneOf branches.
 properties.action={};
 properties.link_id=linkSelector;
 return publicSchema({
   type:'object',properties,required:['action'],additionalProperties:false,
   oneOf:variants.map(s=>({
     properties:{
       ...Object.fromEntries(Object.keys(s.properties)
         .map(key=>[key,key==='action'?s.properties.action:{}])),
       // Root validates the selector once; each branch only grants membership.
       link_id:{},
     },
     required:s.required,additionalProperties:false
   }))
 });
}
// Every strategy action requires the same account. Close additional fields
// after the selected branch has evaluated its own action-specific properties.
function publicStrategiesSchema():Schema {
 const branches=ACTION_SCHEMAS.strategies.map(({properties,required})=>{
   const {account:_account,...actionProperties}=properties;
   return {properties:actionProperties,required:required.filter((key:string)=>key!=='account')};
 });
 const reads=branches.filter(branch=>!('idempotency_key' in branch.properties));
 const writes=branches.filter(branch=>'idempotency_key' in branch.properties)
   .map(({properties,required})=>{
     const {idempotency_key:_key,instance_id:_instance,...actionProperties}=properties;
     return {properties:actionProperties,required:required.filter((key:string)=>key!=='idempotency_key'&&key!=='instance_id')};
   });
 return publicSchema({
   type:'object',properties:{account},required:['account'],unevaluatedProperties:false,
   oneOf:[...reads,{properties:{...mutation,...instance},required:['idempotency_key','instance_id'],oneOf:writes}],
 });
}
// One shared field type table, with an independently closed action-specific
// membership/required set. This is equivalent to the expanded strict union,
// but avoids repeating long nested Research schemas in the 24 KiB tool list.
// For a closed object whose every declared property is mandatory,
// minProperties=property count is exactly equivalent to the required list.
// This is a standard JSON Schema transformation, not a relaxed validator.
function compactResearchSchema(schema:Schema):Schema {
 const visit=(node:Schema,branch=false):Schema=>{
  if(!node||typeof node!=='object'||Array.isArray(node))return node;
  const result={...node};
  if(Array.isArray(node.enum)&&node.enum.length===1){delete result.enum;result.const=node.enum[0];}
  const fields=Object.keys(node.properties??{});
  if(node.additionalProperties===false&&Array.isArray(node.required)&&
     fields.length===node.required.length+(branch?1:0)&&
     fields.every(field=>node.required.includes(field)||(branch&&field==='action'))){
   delete result.required;result.minProperties=fields.length;
  }
  for(const key of ['properties','$defs'])
   if(node[key])result[key]=Object.fromEntries(Object.entries(node[key]).map(([field,value])=>[field,visit(value as Schema)]));
  for(const key of ['oneOf','anyOf','allOf'])
   if(node[key])result[key]=node[key].map((child:Schema)=>visit(child,node===schema));
  for(const key of ['items','if','then','else'])
   if(node[key])result[key]=visit(node[key]);
  return result;
 };
 return visit(schema);
}
// Large studies have explicit public tool names, but retain the same native
// action registry, validators, job owner and result lifecycle.
const SCOPED_RESEARCH_ACTIONS:ReadonlySet<string>=new Set(['event_study',MULTIVARIATE_STUDY_ACTION,HYPOTHESIS_STUDY_ACTION,HYPOTHESIS_FAMILY_ACTION,BASKET_BACKTEST_ACTION,LINEAR_BACKTEST_ACTION,MIXED_BACKTEST_ACTION,DATED_SOURCE_ACTION,DATED_BACKTEST_ACTION]);
export function isScopedResearchAction(action:unknown):boolean {
 return typeof action==='string'&&SCOPED_RESEARCH_ACTIONS.has(action);
}
function publicResearchSchema():Schema {
 const actions=ACTION_SCHEMAS.research.filter(schema=>!isScopedResearchAction(schema.properties.action.const));
 // Share the common action-agnostic values at the root while every branch
 // remains a closed, independently typed list of permitted member names.
 const common:Schema={job_id:text()};
 const differing=new Set<string>();
 const counts=new Map<string,number>();
 for(const schema of actions)for(const [field,value]of Object.entries(schema.properties)){
   if(field==='action'||field==='job_id')continue;
   counts.set(field,(counts.get(field)??0)+1);
   if(!(field in common))common[field]=field==='graph_signal'?{type:'object'}:value;
   else if(JSON.stringify(common[field])!==JSON.stringify(value))differing.add(field);
 }
 // One-off types live in their action branch. Only repeated, identical types
 // are shared to avoid a second field declaration in the public schema.
 for(const field of Object.keys(common))
  if(field!=='job_id'&&((counts.get(field)??0)<2||differing.has(field)))delete common[field];
 // The native validators check every nested graph member. Factor the legacy
 // graph envelope across both actions within the catalog page budget.
 const branches=actions.map(schema=>{
   const properties=Object.fromEntries(Object.entries(schema.properties).map(([field,value])=>
     [field,field==='action'||(field==='job_id'&&['record_decision','decision'].includes(schema.properties.action.const))
       ||!(field in common)||differing.has(field)?value:{}]));
   // Existing graph composition is opaque only in the published catalog.
   // The local validator still verifies every nested member against Native.
   if(['graph_backtest','graph_grid'].includes(schema.properties.action.const))properties.graph_signal={type:'object'};
   if(['evaluate_graph_signal',EVALUATE_CAPTURED_GRAPH_SIGNAL].includes(schema.properties.action.const))
    properties.spec=publicLegacyGraphSpec;
  if(schema.properties.action.const==='evaluate_graph_signal'){
    // Publish closed-bar names within the catalog page budget. Local admission
    // checks positive/null OHLCV and exact member sets.
    properties.bars={type:'array',minItems:1,maxItems:256,items:{type:'object',
      properties:{time_ms:integer(1),open:{},high:{},low:{},close:{},volume:{}},
      required:['time_ms','open','high','low','close','volume']}};
  }
   if(schema.properties.action.const==='graph_grid'){
    properties.input={type:'object'};
    properties.fragment={type:'object'};
    // The per-step parameter union remains fully enforced locally and by the
    // Native compiler; this compact public form retains the finite envelope.
    properties.variants={type:'array',minItems:1,maxItems:100,items:{type:'object'}};
   }
   if(schema.properties.action.const==='compare_results')
    properties.results={type:'array',minItems:2,maxItems:8,items:{type:'object'}};
   if(schema.properties.action.const==='graph_grid_oos_multi_period_robustness')
    properties.sources={type:'array',minItems:2,maxItems:8,items:{type:'object'}};
   if(schema.properties.action.const==='graph_grid_anchor_transfer'){
    properties.anchor={type:'object'};
    properties.targets={type:'array',minItems:1,maxItems:8,items:{type:'object'}};
   }
   const {properties:_properties,required:_nativeRequired,...rest}=schema;
   // Every action discriminator is required exactly once at the root. The
   // branch retains its exact const/enum and independent requirements.
   const required=(schema.required as string[]).filter(field=>field!=='action');
   // `action` is mandatory at the public root. The capabilities branch has
   // no other required fields; omit its redundant array without weakening
   // the closed discriminator or any accepted JSON value.
   return required.length?{properties,required,...rest}:{properties,...rest};
 });
 const published=compactResearchSchema(publicSchema({type:'object',properties:common,required:['action'],oneOf:branches}));
 // Coalesce only byte-identical closed argument contracts whose sole
 // difference is the action discriminator. Distinct actions remain native
 // variants and keep their original validators and evidence.
 const groups=new Map<string,Schema>();
 const unique:Schema[]=[];
 for(const branch of published.oneOf){
  const {action,...properties}=branch.properties;
  if(typeof action.const!=='string'){unique.push(branch);continue;}
  const key=JSON.stringify({...branch,properties});
  const first=groups.get(key);
  if(!first){groups.set(key,branch);unique.push(branch);continue;}
  const prior=first.properties.action;
  first.properties.action={enum:[...(prior.enum??[prior.const]),action.const]};
 }
 return {...published,oneOf:unique};
}
function scopedResearchTools():Json[] {
 return ACTION_SCHEMAS.research.filter(schema=>isScopedResearchAction(schema.properties.action.const))
  .map(schema=>{
   const actionName=String(schema.properties.action.const);
   const {action:_action,...properties}=schema.properties;
   const inputSchema={...schema,type:'object',properties,
     required:(schema.required as string[]).filter(key=>key!=='action')};
   return {name:'research.'+actionName,
     description:actionName==='event_study'
       ?'Pinned causal event study and future return distribution. Creates a Research job; use research status, result or cancel.'
       :actionName===HYPOTHESIS_STUDY_ACTION
       ?'Pinned causal hypothesis, future outcome and purged holdout. Creates a Research job; use research status, result or cancel.'
       :actionName===HYPOTHESIS_FAMILY_ACTION
       ?'Frozen causal hypothesis family on one outcome grid. Creates a Research job; use research status, result or cancel.'
       :actionName===BASKET_BACKTEST_ACTION
       ?'Pinned same-quote SPOT basket with shared capital, causal weights and chronological holdout. Creates a Research job; use research status, result or cancel.'
       :actionName===LINEAR_BACKTEST_ACTION
       ?'Pinned same-quote Linear contracts, shared capital and funding. Creates a counterfactual Research job; use research status, result or cancel.'
       :actionName===MIXED_BACKTEST_ACTION
       ?'Pinned SPOT and Linear SWAP, one quote cash pool and causal targets. Creates a Research job; use research status, result or cancel.'
       :actionName===DATED_SOURCE_ACTION
       ?'Capture immutable FUTURES reference, delivery or closed OHLCV. Research job.'
       :actionName===DATED_BACKTEST_ACTION
       ?'Dated FUTURES, SWAP and SPOT portfolio with explicit expiry and causal targets. Research job.'
       :'Pinned multi-source causal Research study. Creates a Research job; use research status, result or cancel.',
     inputSchema:publicSchema(inputSchema),
     annotations:annotation({readOnlyHint:false,destructiveHint:false})};
  });
}
export const PUBLIC_TOOLS:Json[]=[
 ...Object.entries(ACTION_SCHEMAS).filter(([name])=>name!=='trade')
   .flatMap(([name,schemas])=>{
     const tool={name,description:TOOL_NOTES[name].description,
       inputSchema:name==='accounts'?publicAccountsSchema():name==='strategies'?publicStrategiesSchema():name==='research'?publicResearchSchema():publicSchema({oneOf:schemas}),
       annotations:annotation(TOOL_NOTES[name])};
     return name==='research'?[tool,...scopedResearchTools()]:[tool];
   }),
 ...ACTION_SCHEMAS.trade.map(schema=>{
   const scopedAction=String(schema.properties.action.const);
   const {action:_action,...properties}=schema.properties;
   // The explicit name already determines the action. Never let the model
   // override it through a second caller-controlled action field.
   const inputSchema={...schema,type:'object',properties,
     required:(schema.required as string[]).filter(k=>k!=='action')};
   return {name:'trade.'+scopedAction,description:TRADE_NOTES[scopedAction].description,
     inputSchema:publicSchema(inputSchema),annotations:annotation(TRADE_NOTES[scopedAction])};
 })
];
export function matches(s:Schema,v:unknown):boolean {
 if(s.allOf&&!s.allOf.every((x:Schema)=>matches(x,v)))return false;
 if(s.if&&matches(s.if,v)&&s.then&&!matches(s.then,v))return false;
 if(s.required&&(!isObject(v)||!s.required.every((k:string)=>Object.hasOwn(v,k))))return false;
 // `in` treats inherited JS prototype names as declared schema fields.
 // JSON objects may own "constructor", "toString" and "__proto__"; only
 // exact own members of the schema grant admission to native dispatch.
 if(!s.type&&s.properties&&isObject(v)&&((s.additionalProperties===false&&Object.keys(v).some(k=>!Object.hasOwn(s.properties,k)))||!Object.entries(s.properties).every(([k,x])=>!Object.hasOwn(v,k)||matches(x as Schema,v[k]))))return false;
 if(s.oneOf)return s.oneOf.filter((x:Schema)=>matches(x,v)).length===1;
 if(s.anyOf)return s.anyOf.some((x:Schema)=>matches(x,v));
 if('const'in s&&v!==s.const)return false;
 if(s.enum&&!s.enum.includes(v))return false;
 if(s.type==='null')return v===null;
 if(s.type==='object')return isObject(v)&&Object.keys(v).every(k=>Object.hasOwn(s.properties,k))&&s.required.every((k:string)=>Object.hasOwn(v,k))&&Object.entries(v).every(([k,x])=>matches(s.properties[k],x));
 if(s.type==='array')return Array.isArray(v)&&v.length>=(s.minItems??0)&&v.length<=(s.maxItems??100)&&(!s.uniqueItems||new Set(v.map(x=>JSON.stringify(x))).size===v.length)&&v.every(x=>matches(s.items,x));
 if(s.type==='string')return typeof v==='string'&&v.length>=(s.minLength??0)&&v.length<=(s.maxLength??Infinity)&&(!s.pattern||new RegExp(s.pattern).test(v));
 if(s.type==='integer'||s.type==='number')return typeof v==='number'&&Number.isFinite(v)&&(s.type!=='integer'||Number.isSafeInteger(v))&&v>=(s.minimum??-Infinity)&&v<=(s.maximum??Infinity);
 if(s.type==='boolean')return typeof v==='boolean';return true;
}
// A small, bounded, schema-derived diagnostic for an already rejected MCP
// invocation. Keep the authoritative validation in validTool/matches: this
// helper explains a failure, but can never broaden accepted native arguments.
// Paths consist only of schema-owned names and bounded array indices. Neither
// values nor unknown caller-provided keys enter any diagnostic string.
export type InvalidToolDiagnostic={
 reason_code:'UNSUPPORTED_ACTION'|'MISSING_REQUIRED_FIELD'|'UNRECOGNIZED_FIELD'|
  'INVALID_FIELD_TYPE'|'INVALID_FIELD_VALUE'|'INCOMPATIBLE_FIELDS';
 field_path:string;
 expected:string;
 allowed?:string[];
 next_action:'use_declared_action'|'supply_required_field'|'remove_unrecognized_field'|
  'correct_field_type'|'choose_allowed_value'|'respect_field_constraints'|
  'review_action_requirements';
};
function diagnostic(reason_code:InvalidToolDiagnostic['reason_code'],field_path:string,
 expected:string,schema?:Schema):InvalidToolDiagnostic {
 const choices:unknown[]|undefined=schema?.enum??('const'in (schema??{})?[schema?.const]:undefined);
 // Only schema-owned, short public constants may be suggested. Never include
 // caller values, unknown field names or raw schema regexes in the reply.
 const allowed=choices&&choices.length<=6&&choices.every(v=>
   (typeof v==='string'||typeof v==='number')&&String(v).length<=32&&
   /^[A-Za-z0-9._/-]+$/.test(String(v)))?choices.map(String):undefined;
 const next_action:InvalidToolDiagnostic['next_action']=
   reason_code==='UNSUPPORTED_ACTION'?'use_declared_action':
   reason_code==='MISSING_REQUIRED_FIELD'?'supply_required_field':
   reason_code==='UNRECOGNIZED_FIELD'?'remove_unrecognized_field':
   reason_code==='INVALID_FIELD_TYPE'?'correct_field_type':
   reason_code==='INCOMPATIBLE_FIELDS'?'review_action_requirements':
   allowed?'choose_allowed_value':'respect_field_constraints';
 const result:InvalidToolDiagnostic={reason_code,field_path:field_path.slice(0,96)||'$',
   expected:expected.slice(0,64),next_action};
 if(allowed&&JSON.stringify({...result,allowed}).length<=320)result.allowed=allowed;
 return result;
}
function schemaExpectation(schema:Schema):string {
 if(schema.type==='integer'||schema.type==='number'){
  const type=schema.type;
  if(Number.isFinite(schema.minimum)&&Number.isFinite(schema.maximum))
   return `${type} in [${schema.minimum}, ${schema.maximum}]`;
  return type;
 }
 if(schema.type==='string'){
  if(schema.pattern==='^sha256:[0-9a-f]{64}$')return 'sha256:<64 lowercase hex chars>';
  if(schema.pattern==='^[0-9a-f]{64}$')return '64 lowercase hex chars';
  if(schema.pattern==='^[a-z0-9_]{1,32}$')return 'lowercase step ID (1..32 chars)';
  return schema.pattern?'string matching declared format':'string';
 }
 if(schema.type==='array')return 'array matching declared item constraints';
 if(schema.type==='object'||schema.properties)return 'object with declared fields';
 if(schema.enum)return 'one declared enum value';
 if('const'in schema)return 'declared fixed value';
 return schema.type||'declared schema constraints';
}
function schemaTypeMatches(schema:Schema,value:unknown):boolean {
 if(schema.type==='object')return isObject(value);
 if(schema.type==='array')return Array.isArray(value);
 if(schema.type==='null')return value===null;
 if(schema.type==='string')return typeof value==='string';
 if(schema.type==='integer')return typeof value==='number'&&Number.isSafeInteger(value);
 if(schema.type==='number')return typeof value==='number'&&Number.isFinite(value);
 if(schema.type==='boolean')return typeof value==='boolean';
 return true;
}
function firstSchemaIssue(schema:Schema,value:unknown,path:string,depth:number):InvalidToolDiagnostic|null {
 // Only inspect a short path and at most the first eight items per array.
 // Other malformed shapes receive a safe generic fallback from the caller.
 if(depth>=9)return diagnostic('INVALID_FIELD_VALUE',path,'declared nested shape');
 if(!schemaTypeMatches(schema,value))
  return diagnostic('INVALID_FIELD_TYPE',path,schemaExpectation(schema),schema);
 if(schema.enum&&!schema.enum.includes(value))
  return diagnostic('INVALID_FIELD_VALUE',path,'one declared enum value',schema);
 if('const'in schema&&value!==schema.const)
  return diagnostic('INVALID_FIELD_VALUE',path,'declared fixed value',schema);
 if(schema.oneOf||schema.anyOf){
  const branches:Schema[]=schema.oneOf||schema.anyOf;
  const matched=branches.filter(branch=>matches(branch,value));
  if((schema.oneOf&&matched.length===1)||(schema.anyOf&&matched.length>0))return null;
  // Only drill into a unique structural branch. Picking an arbitrary union
  // alternative would incorrectly recommend irrelevant fields.
  if(isObject(value)){
   const candidates=branches.filter(branch=>branch.properties&&
    (!branch.required||branch.required.every((key:string)=>Object.hasOwn(value,key)))&&
    (!('kind'in branch.properties)||branch.properties.kind.const===value.kind));
   if(candidates.length===1)
    return firstSchemaIssue(candidates[0],value,path,depth+1)||
     diagnostic('INVALID_FIELD_VALUE',path,'one supported object shape');
  }
  return diagnostic('INVALID_FIELD_VALUE',path,'one supported shape');
 }
 if(schema.required&&(!isObject(value)||schema.required.some((key:string)=>!Object.hasOwn(value,key)))){
  if(!isObject(value))return diagnostic('INVALID_FIELD_TYPE',path,'object with declared fields');
  const missing=(schema.required as string[]).find(key=>!Object.hasOwn(value,key))!;
  return diagnostic('MISSING_REQUIRED_FIELD',path?`${path}.${missing}`:missing,
   schemaExpectation(schema.properties?.[missing]||{}),schema.properties?.[missing]);
 }
 if(schema.properties){
  if(!isObject(value))return diagnostic('INVALID_FIELD_TYPE',path,'object with declared fields');
  if(schema.additionalProperties===false&&Object.keys(value).some(key=>!Object.hasOwn(schema.properties,key)))
   return diagnostic('UNRECOGNIZED_FIELD',path,'declared fields only');
  for(const [key,child]of Object.entries(schema.properties)){
   if(Object.hasOwn(value,key)){
    const issue=firstSchemaIssue(child as Schema,value[key],path?`${path}.${key}`:key,depth+1);
    if(issue)return issue;
   }
  }
 }
 if(schema.type==='array'&&Array.isArray(value)){
  if(value.length<(schema.minItems??0)||value.length>(schema.maxItems??100))
   return diagnostic('INVALID_FIELD_VALUE',path,
    `array length ${schema.minItems??0}..${schema.maxItems??100}`);
  if(schema.uniqueItems&&new Set(value.map(item=>JSON.stringify(item))).size!==value.length)
   return diagnostic('INVALID_FIELD_VALUE',path,'array of unique items');
  for(let i=0;schema.items&&i<Math.min(value.length,8);i++){
   const issue=firstSchemaIssue(schema.items,value[i],`${path}[${i}]`,depth+1);
   if(issue)return issue;
  }
 }
 if(schema.allOf&&!schema.allOf.every((branch:Schema)=>matches(branch,value)))
  return diagnostic('INCOMPATIBLE_FIELDS',path,'action-specific field combination');
 if(!matches(schema,value))return diagnostic('INVALID_FIELD_VALUE',path,schemaExpectation(schema));
 return null;
}
export function invalidToolDiagnostic(name:string,args:unknown):InvalidToolDiagnostic|null {
 if(validTool(name,args))return null;
 if(!Object.hasOwn(ACTION_SCHEMAS,name))return null;
 const branches=ACTION_SCHEMAS[name];
 if(!branches)return null;
 if(!isObject(args))return diagnostic('INVALID_FIELD_TYPE','$','object with action');
 if(!Object.hasOwn(args,'action'))return diagnostic('MISSING_REQUIRED_FIELD','action','declared tool action');
 const branch=branches.find(schema=>schema.properties?.action&&matches(schema.properties.action,args.action));
 if(!branch)return diagnostic('UNSUPPORTED_ACTION','action','declared tool action',
  {enum:branches.flatMap(schema=>schema.properties.action.enum??[schema.properties.action.const])});
 return firstSchemaIssue(branch,args,'',0)||
  diagnostic('INCOMPATIBLE_FIELDS','$','action-specific constraints');
}
function validMarketOperatorRefs(args:Record<string,unknown>):boolean {
 if(args.action!=='screen'&&args.action!=='compare')return true;
 if(!Array.isArray(args.fields)||!args.fields.every(knownMarketOperator))return false;
 if(Array.isArray(args.filters)&&args.filters.some((filter:unknown)=>
    !isObject(filter)||!knownMarketOperator(filter.field)))return false;
 if(isObject(args.sort)&&!knownMarketOperator(args.sort.field))return false;
 if(isObject(args.composition)&&Array.isArray(args.composition.steps)
   &&args.composition.steps.some((step:unknown)=>isObject(step)&&
     (['open_interest','funding_rate'].includes(String(step.input))||step.other==='funding_rate'))){
   if(Array.isArray(args.instruments)&&args.instruments.some((id:unknown)=>
     typeof id!=='string'||!id.endsWith('-SWAP')))return false;
   if(isObject(args.universe)&&args.universe.instrument_type!=='SWAP')return false;
 }
 return true;
}
function validCompositionStep(s:unknown):boolean {
 if(!isObject(s))return false;
 if(['add_series','subtract_series','divide_series','multiply_series','rolling_pearson','rolling_beta','greater_than_series','less_than_series','and','or','if_else'].includes(String(s.op))){
  if(typeof s.other!=='string')return false;
 }else if('other'in s)return false;
 const hasPeriod=['rolling_mean','rolling_sum','rolling_max','rolling_min','rolling_range','rolling_quantile','rolling_frequency','rolling_pearson','rolling_beta','rolling_zscore','rolling_stddev','ema_series','wilder_series','lag','cooldown','forward_return_label'].includes(String(s.op));
 if(hasPeriod?!Number.isInteger(s.period)||Number(s.period)<1||Number(s.period)>1000:'period'in s)return false;
 if(s.op==='rolling_quantile'&&Number(s.period)<2)return false;
 if(s.op==='rolling_quantile'){
  if(!Number.isSafeInteger(s.quantile_bps)||Number(s.quantile_bps)<0||Number(s.quantile_bps)>10000)return false;
 }else if('quantile_bps'in s)return false;
 if(['rolling_pearson','rolling_beta'].includes(String(s.op))&&Number(s.period)<30)return false;
 if(['rolling_zscore','rolling_stddev','rolling_range'].includes(String(s.op))&&Number(s.period)<2)return false;
 if(['greater_than','less_than'].includes(String(s.op))){
  if(typeof s.threshold!=='number'||!Number.isFinite(s.threshold))return false;
 }else if('threshold'in s)return false;
 if(s.op==='scale_series'){
  if(typeof s.factor!=='number'||!Number.isFinite(s.factor))return false;
 }else if('factor'in s)return false;
 if(s.op==='forward_return_label'||s.op==='if_else'){
  if(typeof s.when!=='string')return false;
 }else if('when'in s)return false;
 return true;
}
function validResearchStrategy(args:Record<string,unknown>):boolean {
 if(!['validate','backtest','grid'].includes(String(args.action)))return true;
 const breakout=args.strategy_id==='close_breakout_v1';
 const parameters=args.action==='grid'?args.variants:[args.parameters];
 return Array.isArray(parameters)&&parameters.every(p=>isObject(p)&&
   (breakout?'lookback'in p:'fast'in p&&'slow'in p));
}
function validCausalSignal(spec:unknown):boolean {
 if(!isObject(spec)||!isObject(spec.graph)||!Array.isArray(spec.graph.steps)||
    !Array.isArray(spec.graph.result_steps)||!spec.graph.result_steps.includes(spec.signal_step))return false;
 // Match native pre-admission constraints. The Rust checked compiler owns
 // reference, unit and work-budget checks; this never dispatches a future label.
 return spec.graph.steps.every((step:unknown)=>isObject(step)&&
   step.op!=='forward_return_label'&&validCompositionStep(step));
}
export function validCapturedGraphSignalRequest(request:unknown):boolean{
 return isObject(request)&&matches(capturedGraphSignalRequest,request)&&validCausalSignal(request.spec);
}
export function validCapturedNamedGraphSignalRequest(type:unknown,request:unknown):boolean{
 if(type===REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL)return matches(capturedNamedGraphSignalReplayRequest,request);
 if(type!==EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL||!isObject(request)||
    new TextEncoder().encode(JSON.stringify(request)).byteLength>60*1024||
    !matches(capturedNamedGraphSignalRequest,request))return false;
 return validNamedGraphRecipe(request.spec,request.snapshot);
}
function validNamedGraphRecipe(spec:unknown,snapshot:unknown):boolean{
 if(!isObject(spec)||!isObject(spec.graph)||!Array.isArray(spec.graph.result_steps)||
    !spec.graph.result_steps.includes(spec.signal_step)||!isObject(snapshot)||
    !Array.isArray(snapshot.definitions))return false;
 const validNodes=(nodes:unknown):boolean=>Array.isArray(nodes)&&
  nodes.every(node=>isObject(node)&&(node.type==='call'||validCompositionStep(node)));
 return validNodes(spec.graph.nodes)&&
  snapshot.definitions.every(definition=>isObject(definition)&&validNodes(definition.body));
}
function validGraphSignalObservation(args:Record<string,unknown>):boolean {
 if(args.action!=='evaluate_graph_signal')return true;
 if(!validCausalSignal(args.spec)||!Array.isArray(args.bars)||
    args.bars.length<1||args.bars.length>256)return false;
 let previous=0;
 for(const raw of args.bars){
  if(!isObject(raw)||typeof raw.time_ms!=='number'||
     !Number.isSafeInteger(raw.time_ms)||raw.time_ms<=previous)return false;
  previous=raw.time_ms;
  const o=raw.open,h=raw.high,l=raw.low,c=raw.close,v=raw.volume;
  if([o,h,l,c].some(n=>n!==null&&(typeof n!=='number'||!Number.isFinite(n)||n<=0))||
     (v!==null&&(typeof v!=='number'||!Number.isFinite(v)||v<0)))return false;
  if(typeof h==='number'&&([o,l,c].some(n=>typeof n==='number'&&h<n))||
     typeof l==='number'&&([o,h,c].some(n=>typeof n==='number'&&l>n)))return false;
 }
 return typeof args.available_at_ms==='number'&&
   previous<args.available_at_ms&&args.available_at_ms<=Date.now();
}
function validResearchGraph(args:Record<string,unknown>):boolean {
 if(args.action==='graph_grid_oos_multi_period_robustness'){
  if(!Array.isArray(args.sources)||args.sources.length<2||args.sources.length>8)return false;
  const ids=args.sources.map((ref:unknown)=>isObject(ref)?ref.job_id:'');
  const artifacts=args.sources.map((ref:unknown)=>isObject(ref)?ref.result_id:'');
  return new Set(ids).size===ids.length&&new Set(artifacts).size===artifacts.length;
 }
 if(args.action==='graph_grid_anchor_transfer'){
  if(!isObject(args.anchor)||!Array.isArray(args.targets)||
     args.targets.length<1||args.targets.length>8)return false;
  const sources=[args.anchor,...args.targets];
  const jobs=sources.map((ref:unknown)=>isObject(ref)?ref.job_id:'');
  const artifacts=sources.map((ref:unknown)=>isObject(ref)?ref.result_id:'');
  return new Set(jobs).size===jobs.length&&new Set(artifacts).size===artifacts.length;
 }
 if(args.action==='compare_results'){
  if(!Array.isArray(args.results)||args.results.length<2||args.results.length>8)return false;
  const ids=args.results.map((ref:unknown)=>isObject(ref)?`${ref.job_id}:${ref.result_id}`:'');
  return new Set(ids).size===ids.length;
 }
 if(args.action!=='graph_backtest'&&args.action!=='graph_grid')return true;
 if(args.action==='graph_grid'&&(!isObject(args.input)||args.input.kind!=='pinned_dataset'))return false;
 if(isObject(args.input)&&args.input.kind==='pinned_dataset'){
  if(!Array.isArray(args.instruments)||args.instruments.length!==1||
     args.data_mode!=='counterfactual'||!isObject(args.costs)||
     args.costs.funding_mode!=='zero_assumption')return false;
 }
 if(!validCausalSignal(args.graph_signal))return false;
 if(args.action!=='graph_grid')return true;
 const spec=args.graph_signal;
 if(!isObject(spec)||!isObject(spec.graph)||!Array.isArray(spec.graph.steps)||
    !Array.isArray(args.variants)||args.variants.length<1||args.variants.length>100)return false;
 const steps=spec.graph.steps;
 const sourceById=new Map<string,Record<string,unknown>>();
 for(const step of steps){if(!isObject(step)||typeof step.id!=='string'||sourceById.has(step.id))return false;
  sourceById.set(step.id,step);
 }
 // The fragment is an immutable subset of this exact template. Rust verifies
 // its content SHA-256 at admission; a synchronous Edge validator cannot claim
 // to have performed that cryptographic proof.
 if(args.fragment!==undefined){
  if(!isObject(args.fragment)||!Array.isArray(args.fragment.steps))return false;
  const fragmentIds=new Set<string>();
  for(const part of args.fragment.steps){
   if(!isObject(part)||typeof part.id!=='string'||fragmentIds.has(part.id))return false;
   const original=sourceById.get(part.id);
   if(!original||Object.keys(original).length!==Object.keys(part).length||
      !Object.entries(part).every(([key,value])=>original[key]===value))return false;
   fragmentIds.add(part.id);
  }
 }
 const timeframe=Number(args.timeframe_ms),start=Number(args.start_ms),end=Number(args.end_ms);
 const bars=(end-start)/timeframe;
 if(!Number.isSafeInteger(bars)||bars<1||bars*steps.length*args.variants.length>8_000_000)return false;
 const variants=new Set<string>();
 const concrete=new Set<string>();
 for(const candidate of args.variants){
  if(!isObject(candidate)||typeof candidate.id!=='string'||variants.has(candidate.id)||
     !Array.isArray(candidate.overrides)||candidate.overrides.length<1||candidate.overrides.length>8)return false;
  variants.add(candidate.id);
  const changed=new Map<string,number>();
  for(const override of candidate.overrides){
   if(!isObject(override)||!isObject(override.parameter)||typeof override.step_id!=='string')return false;
   const step=sourceById.get(override.step_id),kind=override.parameter.kind;
   if(!step||!['period','quantile_bps','threshold','factor'].includes(String(kind))||
      !(String(kind) in step)||
      typeof override.parameter.value!=='number'||!Number.isFinite(override.parameter.value))return false;
   if(step.op==='rolling_quantile'&&kind==='period'&&override.parameter.value<2)return false;
   const key=`${override.step_id}:${String(kind)}`;
   if(changed.has(key))return false;
   changed.set(key,override.parameter.value);
  }
  // Equivalent graph parameters must not appear under different IDs and
  // silently consume more of the same train/OOS sample.
  const semantic=steps.map(step=>[step.id,...['period','quantile_bps','threshold','factor'].map(kind=>
    changed.get(`${String(step.id)}:${kind}`)??step[kind])]);
  const fingerprint=JSON.stringify(semantic);
  if(concrete.has(fingerprint))return false;
  concrete.add(fingerprint);
 }
 return true;
}
function validJointPinnedPorts(args:Record<string,unknown>):boolean {
 if(!['joint_analysis','joint_graph_study','pair_residual_study','portfolio_backtest','joint_gate_portfolio_backtest'].includes(String(args.action)))return true;
 if(!isObject(args.primary)||!isObject(args.secondary)||
    (!['pair_residual_study','portfolio_backtest','joint_gate_portfolio_backtest'].includes(String(args.action))&&!isObject(args.join))||
    args.data_mode!=='counterfactual')return false;
 const primary=args.primary,secondary=args.secondary;
 const spot=(port:Record<string,unknown>):[string,string]|null=>{
  if(typeof port.instrument!=='string'||!port.instrument.includes('-'))return null;
  const tokens=port.instrument.split('-');
  if(tokens.length!==2||tokens[0]===tokens[1])return null;
  if(!SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(port.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
     typeof port.start_ms!=='number'||typeof port.end_ms!=='number'||
     !Number.isSafeInteger(port.start_ms)||!Number.isSafeInteger(port.end_ms)||
     port.end_ms<=port.start_ms||port.start_ms%Number(port.timeframe_ms)!==0||
     port.end_ms%Number(port.timeframe_ms)!==0)return null;
  return [tokens[0],tokens[1]];
 };
 const a=spot(primary),b=spot(secondary);
 if(!a||!b||a[1]!==b[1]||
    (['portfolio_backtest','joint_gate_portfolio_backtest'].includes(String(args.action))&&
      (primary.instrument===secondary.instrument||primary.timeframe_ms!==secondary.timeframe_ms||
       primary.start_ms!==secondary.start_ms||primary.end_ms!==secondary.end_ms))||
    (args.action==='pair_residual_study'&&primary.timeframe_ms!==secondary.timeframe_ms))return false;
 const firstBars=(Number(primary.end_ms)-Number(primary.start_ms))/Number(primary.timeframe_ms);
 const secondBars=(Number(secondary.end_ms)-Number(secondary.start_ms))/Number(secondary.timeframe_ms);
 if(args.action==='pair_residual_study'&&isObject(args.model)&&
    ['train_prefix_return_ols_v1','train_prefix_return_ols_diagnostics_v1','expanding_walk_forward_return_ols_v1','lagged_return_ols_v1'].includes(String(args.model.kind))&&
    Number.isInteger(args.model.train_fraction_bps)&&
    Math.floor(firstBars*Number(args.model.train_fraction_bps)/10000)<=
      (args.model.kind==='lagged_return_ols_v1'?32:30))return false;
 if(args.action==='pair_residual_study'&&isObject(args.model)&&
    args.model.kind==='lagged_return_ols_v1'&&
    Number.isInteger(args.model.train_fraction_bps)&&
    firstBars-Math.floor(firstBars*Number(args.model.train_fraction_bps)/10000)<30)return false;
 if(args.action==='pair_residual_study'&&isObject(args.model)&&
    args.model.kind==='expanding_walk_forward_return_ols_v1'&&
    Number.isInteger(args.model.train_fraction_bps)&&Number.isInteger(args.model.folds)&&
    firstBars-Math.floor(firstBars*Number(args.model.train_fraction_bps)/10000)<
      30*Number(args.model.folds))return false;
 if(args.action==='pair_residual_study'&&isObject(args.model)&&
    args.model.kind==='sensitivity_walk_forward_v1'){
  const model=args.model;
  if(![model.fraction_start_bps,model.fraction_step_bps,model.fraction_count,
        model.folds_start,model.folds_count].every(Number.isSafeInteger))return false;
  const start=Number(model.fraction_start_bps),step=Number(model.fraction_step_bps);
  const fractions=Number(model.fraction_count),foldStart=Number(model.folds_start);
  const foldCount=Number(model.folds_count);
  if(fractions<1||fractions>8||foldCount<1||foldCount>3||fractions*foldCount>8||
     start<5000||start>9000||step<0||step>4000||
     (fractions===1?step!==0:step===0)||
     start+(fractions-1)*step>9000||foldStart<2||foldStart+foldCount-1>4)return false;
  let work=0;
  for(let i=0;i<fractions;i++){
   const fraction=start+i*step;
   const train=Math.floor(firstBars*fraction/10000);
   for(let j=0;j<foldCount;j++){
    const folds=foldStart+j;
    if(train<=30||firstBars-train<30*folds)return false;
    work+=firstBars*folds;
    if(work>8_000_000)return false;
   }
  }
 }
 return firstBars>0&&secondBars>0&&firstBars+secondBars<=1_000_000;
}
function validEventStudy(args:Record<string,unknown>):boolean {
 if(args.action!=='event_study')return true;
 if(!isObject(args.dataset)||!isObject(args.study)||!isObject(args.study.graph))return false;
 const port=args.dataset,graph=args.study.graph;
 if(!validAnalyticalInstrument(port.instrument)||
    !SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(port.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
    !Number.isSafeInteger(port.start_ms)||!Number.isSafeInteger(port.end_ms))return false;
 const start=Number(port.start_ms),end=Number(port.end_ms),tf=Number(port.timeframe_ms);
 if(start%tf!==0||end%tf!==0||end<=start||(end-start)/tf>10000)return false;
 return Array.isArray(graph.result_steps)&&graph.result_steps.length===1&&
    Array.isArray(graph.steps)&&graph.steps.every(step=>isObject(step)&&
     step.op!=='forward_return_label'&&validCompositionStep(step));
}
function validMultivariateStudy(args:Record<string,unknown>):boolean {
 if(args.action!==MULTIVARIATE_STUDY_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!Array.isArray(study.ports)||
    new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const range=(tf:unknown,start:unknown,end:unknown):boolean=>
  SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(tf as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])&&
  typeof start==='number'&&typeof end==='number'&&
  Number.isSafeInteger(start)&&Number.isSafeInteger(end)&&start>=0&&end>start&&
  start%Number(tf)===0&&end%Number(tf)===0&&(end-start)/Number(tf)<=10000;
 const graph=(value:unknown):boolean=>isObject(value)&&Array.isArray(value.steps)&&
  value.steps.every(step=>isObject(step)&&validCompositionStep(step));
 if(!range(study.decision_timeframe_ms,study.decision_start_ms,study.decision_end_ms)||
    !graph(study.graph))return false;
 const names=new Set<string>();
 for(const port of study.ports){
  if(!isObject(port)||typeof port.name!=='string'||names.has(port.name)||
     !isObject(port.dataset)||typeof port.dataset.instrument!=='string'||
     !graph(port.graph))return false;
  if(!validAnalyticalInstrument(port.dataset.instrument)||
     !range(port.dataset.timeframe_ms,port.dataset.start_ms,port.dataset.end_ms))return false;
  if(port.aggregation!==undefined){
   if(!isObject(port.aggregation)||!range(port.aggregation.timeframe_ms,port.dataset.start_ms,port.dataset.end_ms))return false;
   const source=Number(port.dataset.timeframe_ms),target=Number(port.aggregation.timeframe_ms);
   if(target<=source||target%source!==0)return false;
  }
  names.add(port.name);
 }
 return true;
}
function validBasketBacktest(args:Record<string,unknown>):boolean {
 if(args.action!==BASKET_BACKTEST_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!isObject(study.capital)||!Array.isArray(study.assets)||
    study.assets.length<1||study.assets.length>8||
    new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const positive=(value:unknown):boolean=>typeof value==='string'&&
  matches(money,value)&&value.replace('.','').length<=28;
 if(!positive(study.capital.amount))return false;
 const instruments=new Set<string>(),digests=new Set<string>();
 let grid:string|undefined,maxWeight=0;
 for(const asset of study.assets){
  if(!isObject(asset)||!isObject(asset.dataset)||!isObject(asset.graph)||
     !isObject(asset.weights)||!positive(asset.lot_size)||!positive(asset.min_notional_quote))return false;
  const port=asset.dataset;
  if(typeof port.instrument!=='string'||typeof port.artifact_id!=='string')return false;
  const parts=port.instrument.split('-');
  if(parts.length!==2||parts[0]===parts[1]||parts[1]!==study.capital.currency||
     instruments.has(port.instrument)||digests.has(port.artifact_id))return false;
  instruments.add(port.instrument);digests.add(port.artifact_id);
  const tf=Number(port.timeframe_ms),start=Number(port.start_ms),end=Number(port.end_ms),
   split=Number(study.train_end_closed_ms),bars=(end-start)/tf;
  if(!SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(port.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
     !Number.isSafeInteger(port.start_ms)||!Number.isSafeInteger(port.end_ms)||
     start<0||start%tf!==0||end%tf!==0||bars<10||bars>8192||
     !Number.isSafeInteger(study.train_end_closed_ms)||split%tf!==0||
     split-start<2*tf||split>=end)return false;
  const key=JSON.stringify([start,end,tf]);
  if(grid!==undefined&&key!==grid)return false;
  grid=key;
  const weights=[asset.weights.on_true_bps,asset.weights.on_false_bps];
  if(!weights.every(x=>Number.isSafeInteger(x)&&Number(x)>=0&&Number(x)<=10000))return false;
  maxWeight+=Math.max(...weights.map(Number));
  if(!Array.isArray(asset.graph.steps)||!Array.isArray(asset.graph.result_steps)||
     asset.graph.result_steps.length!==1||!asset.graph.steps.every(step=>
      isObject(step)&&step.op!=='forward_return_label'&&validCompositionStep(step)))return false;
 }
 return maxWeight<=10000;
}
function validLinearBacktest(args:Record<string,unknown>):boolean {
 if(args.action!==LINEAR_BACKTEST_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!isObject(study.capital)||!Array.isArray(study.legs)||
    study.legs.length<1||study.legs.length>8||
    new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const positive=(value:unknown)=>normalizeDecimal(value).canonical!==null;
 const signed=(value:unknown)=>value==='0'||normalizeDecimal(value,true).canonical!==null;
 if(!positive(study.capital.amount))return false;
 const tf=Number(study.timeframe_ms),start=Number(study.start_ms),end=Number(study.end_ms),
  split=Number(study.train_end_closed_ms),bars=(end-start)/tf;
 if(!SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(study.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
    !Number.isSafeInteger(study.start_ms)||!Number.isSafeInteger(study.end_ms)||
    !Number.isSafeInteger(study.train_end_closed_ms)||start<0||
    start%tf!==0||end%tf!==0||bars<10||bars>8192||split%tf!==0||split-start<2*tf||split>=end)return false;
 const instruments=new Set<string>(),artifacts=new Set<string>();
 for(const leg of study.legs){
  if(!isObject(leg)||typeof leg.instrument!=='string'||typeof leg.experiment_artifact!=='string'||
     !isObject(leg.graph)||!positive(leg.contract_lot)||!signed(leg.on_true_contracts)||
     !signed(leg.on_false_contracts))return false;
  const parts=leg.instrument.split('-');
  if(parts.length!==3||parts[2]!=='SWAP'||parts[0]===parts[1]||parts[1]!==study.capital.currency||
     instruments.has(leg.instrument)||artifacts.has(leg.experiment_artifact)||
     !Number.isSafeInteger(leg.initial_margin_bps)||!Number.isSafeInteger(leg.maintenance_margin_bps)||
     Number(leg.maintenance_margin_bps)<1||Number(leg.initial_margin_bps)>10000||
     Number(leg.maintenance_margin_bps)>Number(leg.initial_margin_bps))return false;
  instruments.add(leg.instrument);artifacts.add(leg.experiment_artifact);
  if(!Array.isArray(leg.graph.steps)||!Array.isArray(leg.graph.result_steps)||
     leg.graph.result_steps.length!==1||!leg.graph.steps.every(step=>
      isObject(step)&&step.op!=='forward_return_label'&&validCompositionStep(step)))return false;
 }
 return true;
}
function validMixedBacktest(args:Record<string,unknown>):boolean {
 if(args.action!==MIXED_BACKTEST_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!isObject(study.linear)||!Array.isArray(study.spot_legs)||
    !validLinearBacktest({action:LINEAR_BACKTEST_ACTION,study:study.linear})||
    !Array.isArray(study.linear.legs)||!isObject(study.linear.capital)||
    study.spot_legs.length<1||study.spot_legs.length+study.linear.legs.length>8||
    new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const linear=study.linear,legs=study.linear.legs,capital=study.linear.capital;
 const instruments=new Set<unknown>(legs.map((leg:any)=>leg.instrument));
 const artifacts=new Set<unknown>(legs.map((leg:any)=>leg.experiment_artifact));
 const positive=(value:unknown)=>typeof value==='string'&&matches(money,value)&&normalizeDecimal(value).canonical!==null;
 const nonnegative=(value:unknown)=>value==='0'||positive(value);
 for(const leg of study.spot_legs){
  if(!isObject(leg)||!isObject(leg.dataset)||!isObject(leg.graph)||
     !positive(leg.base_lot)||!positive(leg.min_notional_quote)||
     !nonnegative(leg.on_true_base)||!nonnegative(leg.on_false_base))return false;
  const port=leg.dataset;
  if(typeof port.instrument!=='string'||typeof port.artifact_id!=='string')return false;
  const parts=port.instrument.split('-');
  if(parts.length!==2||parts[0]===parts[1]||parts[1]!==capital.currency||
     instruments.has(port.instrument)||artifacts.has(port.artifact_id)||
     port.start_ms!==linear.start_ms||port.end_ms!==linear.end_ms||port.timeframe_ms!==linear.timeframe_ms)return false;
  instruments.add(port.instrument);artifacts.add(port.artifact_id);
  if(!Array.isArray(leg.graph.steps)||!Array.isArray(leg.graph.result_steps)||
     leg.graph.result_steps.length!==1||!leg.graph.steps.every(step=>
      isObject(step)&&step.op!=='forward_return_label'&&validCompositionStep(step)))return false;
 }
 return true;
}
function validDatedSource(args:Record<string,unknown>):boolean {
 if(args.action!==DATED_SOURCE_ACTION)return true;
 const op=args.operation;
 if(!isObject(op))return false;
 if(op.kind==='reference')return datedQuote(op.instrument)!==undefined;
 if(op.kind==='delivery')return matches(artifactId,op.reference_capture_artifact);
 if(op.kind!=='dataset')return false;
 const tf=Number(op.timeframe_ms),start=Number(op.start_ms),end=Number(op.end_ms),count=(end-start)/tf;
 return SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(op.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])&&
  Number.isSafeInteger(op.start_ms)&&Number.isSafeInteger(op.end_ms)&&start>0&&start%tf===0&&end%tf===0&&count>=1&&count<=8192;
}
function validDatedBacktest(args:Record<string,unknown>):boolean {
 if(args.action!==DATED_BACKTEST_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!isObject(study.capital)||!isObject(study.costs)||
  !Array.isArray(study.dated_legs)||!Array.isArray(study.swap_legs)||!Array.isArray(study.spot_legs)||
  study.dated_legs.length<1||study.dated_legs.length+study.swap_legs.length+study.spot_legs.length>8||
  new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const capital=study.capital,swaps=study.swap_legs,spot=study.spot_legs,dated=study.dated_legs;
 const tf=Number(study.timeframe_ms),start=Number(study.start_ms),end=Number(study.end_ms),split=Number(study.train_end_closed_ms),count=(end-start)/tf;
 if(!SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(study.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
  !Number.isSafeInteger(study.start_ms)||!Number.isSafeInteger(study.end_ms)||!Number.isSafeInteger(study.train_end_closed_ms)||
  start<0||start%tf!==0||end%tf!==0||count<10||count>8192||split%tf!==0||split-start<2*tf||split>=end||
  normalizeDecimal(capital.amount).canonical===null||
  study.costs.funding_mode!==(swaps.length?'observed':'zero_assumption'))return false;
 const instruments=new Set<unknown>(),artifacts=new Set<unknown>();
 const unique=(instrument:unknown,id:unknown)=>{if(instruments.has(instrument)||artifacts.has(id))return false;instruments.add(instrument);artifacts.add(id);return true;};
 const graph=(value:unknown)=>isObject(value)&&Array.isArray(value.steps)&&Array.isArray(value.result_steps)&&
  value.result_steps.length===1&&value.steps.every(step=>isObject(step)&&step.op!=='forward_return_label'&&validCompositionStep(step));
 const positive=(value:unknown)=>matches(money,value)&&normalizeDecimal(value).canonical!==null;
 const signed=(value:unknown)=>value==='0'||normalizeDecimal(value,true).canonical!==null;
 if(swaps.length&&!validLinearBacktest({action:LINEAR_BACKTEST_ACTION,study:{...study,legs:swaps}}))return false;
 for(const leg of swaps){if(!isObject(leg)||!unique(leg.instrument,leg.experiment_artifact))return false;}
 for(const leg of spot){
  if(!isObject(leg)||!isObject(leg.dataset)||typeof leg.dataset.instrument!=='string')return false;
  const port=leg.dataset,parts=String(port.instrument).split('-');
  if(parts.length!==2||parts[0]===parts[1]||parts[1]!==capital.currency||!unique(port.instrument,port.artifact_id)||
   port.start_ms!==start||port.end_ms!==end||port.timeframe_ms!==tf||
   !positive(leg.base_lot)||!positive(leg.min_notional_quote)||
   ![leg.on_true_base,leg.on_false_base].every(value=>value==='0'||positive(value))||!graph(leg.graph))return false;
 }
 let first=swaps.length||spot.length?start:end,last=swaps.length||spot.length?end:start;
 for(const leg of dated){
  if(!isObject(leg)||typeof leg.instrument!=='string'||!matches(datedInstrument,leg.instrument))return false;
  const a=Number(leg.start_ms),b=Number(leg.end_ms);
  if(datedQuote(leg.instrument)!==capital.currency||!unique(leg.instrument,leg.dataset_artifact)||
   !Number.isSafeInteger(leg.start_ms)||!Number.isSafeInteger(leg.end_ms)||a<start||b>end||a>=b||a%tf!==0||b%tf!==0||
   !signed(leg.on_true_contracts)||!signed(leg.on_false_contracts)||
   Number(leg.maintenance_margin_bps)>Number(leg.initial_margin_bps)||!graph(leg.graph))return false;
  first=Math.min(first,a);last=Math.max(last,b);
 }
 return first===start&&last===end;
}
function validHypothesisStudy(args:Record<string,unknown>):boolean {
 if(args.action!==HYPOTHESIS_STUDY_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!isObject(study.condition)||!isObject(study.outcome_dataset)||
    !isObject(study.outcome)||new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const target=study.outcome_dataset,condition=study.condition,outcome=study.outcome;
 const validPort=(port:unknown):boolean=>{
  if(!isObject(port)||typeof port.instrument!=='string')return false;
  const tf=Number(port.timeframe_ms),start=Number(port.start_ms),end=Number(port.end_ms);
  return validAnalyticalInstrument(port.instrument)&&
   SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(port.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])&&
   Number.isSafeInteger(port.start_ms)&&Number.isSafeInteger(port.end_ms)&&
   start>=0&&end>start&&start%tf===0&&end%tf===0&&(end-start)/tf<=10000;
 };
 const sameGrid=(start:unknown,end:unknown,tf:unknown):boolean=>
  start===target.start_ms&&end===target.end_ms&&tf===target.timeframe_ms;
 const graph=(value:unknown):boolean=>isObject(value)&&Array.isArray(value.steps)&&
  value.steps.every(step=>isObject(step)&&validCompositionStep(step))&&
  Array.isArray(value.result_steps)&&value.result_steps.length===1;
 if(!validPort(target))return false;
 const split=Number(outcome.train_end_closed_ms),horizon=Number(outcome.horizon_bars);
 const tf=Number(target.timeframe_ms),start=Number(target.start_ms),end=Number(target.end_ms);
 if(!Number.isSafeInteger(outcome.train_end_closed_ms)||!Number.isSafeInteger(outcome.horizon_bars)||
    horizon<1||horizon>1000||split%tf!==0||
    (split-start)/tf<=horizon||(end-split)/tf<=horizon)return false;
 if(condition.kind==='native')return isObject(condition.dataset)&&validPort(condition.dataset)&&
  sameGrid(condition.dataset.start_ms,condition.dataset.end_ms,condition.dataset.timeframe_ms)&&graph(condition.graph);
 if(condition.kind==='multivariate'&&isObject(condition.study))return sameGrid(
  condition.study.decision_start_ms,condition.study.decision_end_ms,condition.study.decision_timeframe_ms)&&
  graph(condition.study.graph)&&validMultivariateStudy({action:MULTIVARIATE_STUDY_ACTION,study:condition.study});
 return false;
}
function validHypothesisFamily(args:Record<string,unknown>):boolean {
 if(args.action!==HYPOTHESIS_FAMILY_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!Array.isArray(study.members)||study.members.length<2||study.members.length>8||
    new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const ids=new Set<string>(),recipes=new Set<string>();
 const canonical=(value:unknown):unknown=>Array.isArray(value)?value.map(canonical):
  isObject(value)?Object.fromEntries(Object.keys(value).sort().map(key=>[key,canonical(value[key])])):value;
 for(const member of study.members){
  if(!isObject(member)||typeof member.id!=='string'||!/^[A-Za-z0-9_-]{1,32}$/.test(member.id)||
     ids.has(member.id)||!isObject(member.condition))return false;
  const recipe=JSON.stringify(canonical(member.condition));
  if(recipes.has(recipe)||!validHypothesisStudy({
   action:HYPOTHESIS_STUDY_ACTION,idempotency_key:args.idempotency_key,data_mode:args.data_mode,
   study:{version:'okx.research.hypothesis/v1',condition:member.condition,
    outcome_dataset:study.outcome_dataset,outcome:study.outcome}
  }))return false;
  ids.add(member.id);recipes.add(recipe);
 }
 return true;
}
function validJointGraphStudy(args:Record<string,unknown>):boolean {
 if(!['joint_graph_study','portfolio_backtest','joint_gate_portfolio_backtest'].includes(String(args.action)))return true;
 for(const field of ['primary_graph','secondary_graph']){
  const spec=args[field];
  if(!isObject(spec)||spec.target_if_true!==1||spec.target_if_false!==0||spec.missing!=='hold'||
     !validCausalSignal(spec))return false;
 }
 return true;
}
function validPortfolioAnchorTransfer(args:Record<string,unknown>):boolean {
 if(args.action!=='portfolio_anchor_transfer')return true;
 if(!isObject(args.anchor)||!Array.isArray(args.targets)||
    args.targets.length<2||args.targets.length>4)return false;
 const artifactIds=new Set<string>();
 let instruments:[string,string]|undefined;
 let timeframe:number|undefined;
 let previousEnd=-1;
 for(const target of args.targets){
  if(!isObject(target)||!isObject(target.primary)||!isObject(target.secondary))return false;
  const p=target.primary,s=target.secondary;
  const spot=/^([A-Z0-9]{1,32})-([A-Z0-9]{1,32})$/;
  const a=typeof p.instrument==='string'?spot.exec(p.instrument):null;
  const b=typeof s.instrument==='string'?spot.exec(s.instrument):null;
  if(!a||!b||a[1]===a[2]||b[1]===b[2]||a[2]!==b[2]||
     p.instrument===s.instrument||
     !SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(p.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
     p.timeframe_ms!==s.timeframe_ms||p.start_ms!==s.start_ms||p.end_ms!==s.end_ms||
     !Number.isSafeInteger(p.start_ms)||!Number.isSafeInteger(p.end_ms)||
     Number(p.start_ms)<0||Number(p.end_ms)<=Number(p.start_ms))return false;
  const unit=Number(p.timeframe_ms),start=Number(p.start_ms),end=Number(p.end_ms);
  const bars=(end-start)/unit;
  if(start%unit!==0||end%unit!==0||bars<30||bars>8192||
     start<previousEnd||
     (instruments!==undefined&&
       (p.instrument!==instruments[0]||s.instrument!==instruments[1]||unit!==timeframe)))return false;
  if(typeof p.artifact_id!=='string'||typeof s.artifact_id!=='string'||
     artifactIds.has(p.artifact_id)||artifactIds.has(s.artifact_id)||
     p.artifact_id===s.artifact_id)return false;
  artifactIds.add(p.artifact_id);artifactIds.add(s.artifact_id);
  instruments=[p.instrument as string,s.instrument as string];
  timeframe=unit;previousEnd=end;
 }
 return true;
}
function validPinDataset(args:Record<string,unknown>):boolean {
 if(args.action!=='pin_dataset')return true;
 const {instrument,timeframe_ms,start_ms,end_ms}=args;
 if(typeof instrument!=='string'||!matches(pinInstrument,instrument))return false;
 const [base,quote]=instrument.split('-');
 if(base===quote||!SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
    !Number.isSafeInteger(start_ms)||!Number.isSafeInteger(end_ms)||
    Number(start_ms)<0||Number(end_ms)<=Number(start_ms))return false;
 const timeframe=Number(timeframe_ms),start=Number(start_ms),end=Number(end_ms);
 const bars=(end-start)/timeframe;
 return start%timeframe===0&&end%timeframe===0&&
   Number.isSafeInteger(bars)&&bars>=30&&bars<=8192;
}
function validPortfolioBacktest(args:Record<string,unknown>):boolean {
 if(args.action!=='portfolio_backtest')return true;
 if(!isObject(args.costs)||args.costs.funding_mode!=='zero_assumption'||
    !isObject(args.primary)||!isObject(args.secondary)||
    !isObject(args.primary_weights)||!isObject(args.secondary_weights)||
    !isObject(args.primary_graph)||!isObject(args.secondary_graph))return false;
 const left=args.primary_weights,right=args.secondary_weights;
 if(![left.on_true_bps,left.on_false_bps,right.on_true_bps,right.on_false_bps]
    .every(x=>Number.isSafeInteger(x)&&Number(x)>=0&&Number(x)<=10000))return false;
 if(Math.max(Number(left.on_true_bps),Number(left.on_false_bps))+
    Math.max(Number(right.on_true_bps),Number(right.on_false_bps))>10000)return false;
 const bars=(Number(args.primary.end_ms)-Number(args.primary.start_ms))/Number(args.primary.timeframe_ms);
 const first=args.primary_graph.graph,second=args.secondary_graph.graph;
 if(!isObject(first)||!isObject(second)||!Array.isArray(first.steps)||!Array.isArray(second.steps))return false;
 if(bars<10||bars>8192||bars*(first.steps.length+second.steps.length)>8_000_000)return false;
 if(args.validation===undefined)return true;
 const mode=args.validation;
 if(!isObject(mode)||mode.kind!=='expanding_walk_forward'||
    !Number.isSafeInteger(mode.train_fraction_bps)||
    !Number.isSafeInteger(mode.folds)||!Array.isArray(mode.candidates)||
    mode.candidates.length<1||mode.candidates.length>7)return false;
 const trainBps=Number(mode.train_fraction_bps),folds=Number(mode.folds);
 const initialTrain=Math.floor(bars*trainBps/10_000);
 if(trainBps<5000||trainBps>9000||folds<2||folds>4||
    initialTrain<60||bars-initialTrain<30*folds||
    bars*folds*(mode.candidates.length+1)*4>1_000_000||
    Number(args.costs.taker_fee_bps)+10>10_000||
    Number(args.costs.slippage_bps)+10>=10_000)return false;
 const ids=new Set<string>(['base']);
 const allocations=new Set<string>([JSON.stringify([
  left.on_true_bps,left.on_false_bps,right.on_true_bps,right.on_false_bps])]);
 for(const candidate of mode.candidates){
  if(!isObject(candidate)||typeof candidate.id!=='string'||
     !/^[a-z0-9_-]{1,32}$/.test(candidate.id)||ids.has(candidate.id)||
     !isObject(candidate.primary_weights)||!isObject(candidate.secondary_weights))return false;
  const p=candidate.primary_weights,s=candidate.secondary_weights;
  if(![p.on_true_bps,p.on_false_bps,s.on_true_bps,s.on_false_bps]
    .every(x=>Number.isSafeInteger(x)&&Number(x)>=0&&Number(x)<=10_000)||
     Math.max(Number(p.on_true_bps),Number(p.on_false_bps))+
     Math.max(Number(s.on_true_bps),Number(s.on_false_bps))>10_000)return false;
  const fingerprint=JSON.stringify([p.on_true_bps,p.on_false_bps,s.on_true_bps,s.on_false_bps]);
  if(allocations.has(fingerprint))return false;
  ids.add(candidate.id);allocations.add(fingerprint);
 }
 return true;
}
function validJointGatePortfolioBacktest(args:Record<string,unknown>):boolean {
 if(args.action!=='joint_gate_portfolio_backtest')return true;
 if(!isObject(args.primary)||!isObject(args.secondary)||
    !isObject(args.primary_graph)||!isObject(args.secondary_graph)||
    !isObject(args.targets)||!isObject(args.targets.on_true)||!isObject(args.targets.on_false)||
    !isObject(args.costs)||args.costs.funding_mode!=='zero_assumption'||
    args.primary.artifact_id===args.secondary.artifact_id)return false;
 for(const value of [args.targets.on_true,args.targets.on_false]){
  if(!isObject(value)||!Number.isSafeInteger(value.primary_bps)||
     !Number.isSafeInteger(value.secondary_bps)||
     Number(value.primary_bps)<0||Number(value.secondary_bps)<0||
     Number(value.primary_bps)+Number(value.secondary_bps)>10000)return false;
 }
 const bars=(Number(args.primary.end_ms)-Number(args.primary.start_ms))/Number(args.primary.timeframe_ms);
 const primary=args.primary_graph.graph,secondary=args.secondary_graph.graph;
 if(!isObject(primary)||!isObject(secondary)||
    !Array.isArray(primary.steps)||!Array.isArray(secondary.steps))return false;
 return bars>=30&&bars<=8192&&
   bars*(primary.steps.length+secondary.steps.length)<=8_000_000;
}
function validGraphGridCostStress(args:Record<string,unknown>):boolean {
 if(args.action!=='graph_grid_cost_stress')return true;
 if(!Array.isArray(args.scenarios)||args.scenarios.length<1||args.scenarios.length>4)return false;
 const ids=new Set<string>(),pairs=new Set<string>();
 for(const value of args.scenarios){
  if(!isObject(value)||typeof value.id!=='string'||
     !/^[a-z0-9_]{1,32}$/.test(value.id)||
     !Number.isInteger(value.taker_fee_delta_bps)||!Number.isInteger(value.slippage_delta_bps))return false;
  const fee=Number(value.taker_fee_delta_bps),slippage=Number(value.slippage_delta_bps);
  if(fee<0||fee>1000||slippage<0||slippage>1000||fee+slippage===0)return false;
  const pair=`${fee}:${slippage}`;
  if(ids.has(value.id)||pairs.has(pair))return false;
  ids.add(value.id);pairs.add(pair);
 }
 return true;
}
// The typed action schema owns shape; the same native compiler owns all
// units, function revisions, snapshot hash, expansion and aggregate work.
const NAMED_HISTORICAL_ACTIONS=['named_graph_backtest','named_graph_grid','named_portfolio_backtest'];
function validNamedHistorical(args:Record<string,unknown>):boolean{
 if(!NAMED_HISTORICAL_ACTIONS.includes(String(args.action)))return true;
 if(!isObject(args.recipe)||new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const recipe=args.recipe;
 const checkedPort=(port:Record<string,unknown>,max:number,min=1):boolean=>{
  if(typeof port.instrument!=='string')return false;
  const [base,quote]=port.instrument.split('-');
  const tf=Number(port.timeframe_ms),start=Number(port.start_ms),end=Number(port.end_ms);
  const bars=(end-start)/tf;
  return base!==quote&&Number.isSafeInteger(bars)&&bars>=min&&bars<=max&&start%tf===0&&end%tf===0;
 };
 const checkedGraph=(value:unknown):boolean=>isObject(value)&&checkedPort(value,10000)&&
  validNamedGraphRecipe(value.graph,value.snapshot);
 if(args.action==='named_graph_backtest')return checkedGraph(recipe);
 if(args.action==='named_graph_grid'){
  if(!checkedGraph(recipe.template)||!isObject(recipe.template)||
     !isObject(recipe.template.graph)||!isObject(recipe.template.graph.graph)||
     !Array.isArray(recipe.template.graph.graph.nodes)||!Array.isArray(recipe.variants))return false;
  const nodes=recipe.template.graph.graph.nodes;
  const authored=nodes.filter(node=>isObject(node)&&node.type==='step');
  const byId=new Map(authored.map(step=>[step.id,step]));
  const ids=new Set(),variants=new Set();
  for(const candidate of recipe.variants){
   if(!isObject(candidate)||ids.has(candidate.id)||!Array.isArray(candidate.overrides))return false;
   ids.add(candidate.id);
   const changed=new Map<string,number>();
   for(const override of candidate.overrides){
    if(!isObject(override)||!isObject(override.parameter))return false;
    const step=byId.get(override.step_id),kind=String(override.parameter.kind);
    const key=String(override.step_id)+':'+kind;
    if(!step||!Object.hasOwn(step,kind)||changed.has(key)||
       (step.op==='rolling_quantile'&&kind==='period'&&Number(override.parameter.value)<2))return false;
    changed.set(key,Number(override.parameter.value));
   }
   const fingerprint=JSON.stringify(authored.map(step=>[step.id,...['period','quantile_bps','threshold','factor'].map(kind=>
    changed.get(String(step.id)+':'+kind)??step[kind])]));
   if(variants.has(fingerprint))return false;
   variants.add(fingerprint);
  }
  return true;
 }
 if(!isObject(recipe.primary)||!isObject(recipe.secondary)||
    !isObject(recipe.primary_weights)||!isObject(recipe.secondary_weights)||
    recipe.primary.artifact_id===recipe.secondary.artifact_id||
    !checkedPort(recipe.primary,8192,10)||!checkedPort(recipe.secondary,8192,10)||
    !validJointPinnedPorts({...recipe,action:'portfolio_backtest',data_mode:'counterfactual'}))return false;
 const first=recipe.primary_weights,second=recipe.secondary_weights;
 return Math.max(Number(first.on_true_bps),Number(first.on_false_bps))+
   Math.max(Number(second.on_true_bps),Number(second.on_false_bps))<=10000&&
   validNamedGraphRecipe(recipe.primary_graph,recipe.snapshot)&&
   validNamedGraphRecipe(recipe.secondary_graph,recipe.snapshot);
}
export function validTool(name:string,args:unknown):boolean {
 if(!Object.hasOwn(ACTION_SCHEMAS,name))return false;
 if(name==='research'&&isObject(args)&&NAMED_HISTORICAL_ACTIONS.includes(String(args.action)))
  return matches({oneOf:ACTION_SCHEMAS.research},args)&&validNamedHistorical(args);
 // The Research IPC accepts up to 10k bars, but its independent authenticated
 // Edge socket is capped at 64 KiB including transport metadata. Public MCP
 // admission uses 256 bars and leaves 4 KiB of frame/owner binding headroom.
 if(name==='research'&&isObject(args)&&args.action==='evaluate_graph_signal'&&
    new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 if(name==='research'&&isObject(args)&&args.action===EVALUATE_CAPTURED_GRAPH_SIGNAL){
  const {action:_action,...request}=args;
  return validCapturedGraphSignalRequest(request);
 }
 if(name==='research'&&isObject(args)&&
    (args.action===EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL||args.action===REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL)){
  const {action,...request}=args;
  return validCapturedNamedGraphSignalRequest(action,request);
 }
 if(name==='research'&&isObject(args)&&!validGraphSignalObservation(args))return false;
 if(name==='strategies'&&isObject(args)&&args.action==='restore_configuration'&&
    (args.instance_id==='manual'||typeof args.source_revision!=='number'||
     typeof args.expected_revision!=='number'||args.source_revision>=args.expected_revision))return false;
 if(name==='research'&&isObject(args)&&(!validPortfolioAnchorTransfer(args)||!validPinDataset(args)||!validEventStudy(args)||!validMultivariateStudy(args)||!validHypothesisStudy(args)||!validHypothesisFamily(args)||!validBasketBacktest(args)||!validLinearBacktest(args)||!validMixedBacktest(args)||!validDatedSource(args)||!validDatedBacktest(args)))return false;
 if(name==='market'&&isObject(args)&&!validMarketOperatorRefs(args))return false;if(name==='research'&&isObject(args)&&(!validResearchStrategy(args)||!validResearchGraph(args)||!validJointPinnedPorts(args)||!validJointGraphStudy(args)||!validPortfolioBacktest(args)||!validJointGatePortfolioBacktest(args)||!validGraphGridCostStress(args)))return false;if(name==='research'&&isObject(args)&&args.action==='record_decision'){for(const [field,max]of [['name',128],['hypothesis',4096],['reason',2048]]as const){const value=args[field];if(typeof value!=='string'||!value.trim()||new TextEncoder().encode(value).byteLength>max)return false;}if(new TextEncoder().encode(JSON.stringify([args.name,args.hypothesis,args.reason])).byteLength>6144)return false;}if(name==='market'&&isObject(args)&&isObject(args.composition)){if(args.action!=='screen'||!Array.isArray(args.fields)||!Array.isArray(args.composition.result_steps)||args.fields.length+args.composition.result_steps.length>14)return false;if(Array.isArray(args.composition.steps)&&!args.composition.steps.every(validCompositionStep))return false;}if(name==='trade'&&isObject(args)&&['preview','execute'].includes(String(args.action))&&['open','add','replace'].includes(String(args.operation))&&!args.protection)return false;return !!ACTION_SCHEMAS[name]&&matches({oneOf:ACTION_SCHEMAS[name]},args)&&!(isObject(args)&&typeof args.start_ms==='number'&&typeof args.end_ms==='number'&&args.end_ms<=args.start_ms);}
export function isExecutionMutation(type:unknown,action?:unknown):boolean{return type==='connect_account'||(type==='trade'&&['execute','cancel','close'].includes(String(action)))||(type==='strategies'&&!['list','status'].includes(String(action)))||(type==='research'&&['retention','pin_dataset','backtest','graph_backtest','graph_grid',...NAMED_HISTORICAL_ACTIONS,'graph_grid_cost_stress','graph_grid_oos_cost_stress','graph_grid_oos_temporal_attribution','graph_grid_oos_multi_period_robustness','graph_grid_anchor_transfer','portfolio_anchor_transfer','event_study',MULTIVARIATE_STUDY_ACTION,HYPOTHESIS_STUDY_ACTION,HYPOTHESIS_FAMILY_ACTION,BASKET_BACKTEST_ACTION,LINEAR_BACKTEST_ACTION,MIXED_BACKTEST_ACTION,DATED_SOURCE_ACTION,DATED_BACKTEST_ACTION,'joint_analysis','joint_graph_study','portfolio_backtest','joint_gate_portfolio_backtest','pair_residual_study','grid','benchmark','cancel','record_decision'].includes(String(action)));}
// One policy for both owner routing and native-profile admission. Keeping
// independent operation allowlists in each layer risks accepting a Research
// route that its own execution profile then rejects (or vice versa).
const RESEARCH_NATIVE_OPERATIONS=new Set([
  'market','market_capabilities','market_microstructure','research','find_instruments',
  'market_overview','portfolio_scenario','diagnostics','evaluate_graph_signal',EVALUATE_CAPTURED_GRAPH_SIGNAL,
  EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL,REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL,
]);
export function isResearchNativeOperation(operation:unknown):boolean{
  if(!isObject(operation)||typeof operation.type!=='string'||!RESEARCH_NATIVE_OPERATIONS.has(operation.type))return false;
  return operation.type!=='diagnostics'||(isObject(operation.request)&&operation.request.view==='research');
}
export function executionProfilePermitsOperation(profile:unknown,operation:unknown):boolean{
  return profile==='engine'||(profile==='research'&&isResearchNativeOperation(operation));
}

// Semantic DTO matches the Native TradeRequest::Execute wire representation,
// not raw MCP field order. Dynamic policy/strategy revisions are NOT request
// identity. Absent optional fields become the existing serde defaults only.
export function canonicalTradeSemantic(accountKey:string, request:unknown):string {
  if(!isObject(request)||request.action!=="execute")
    throw Error("INVALID_TRADE_SEMANTIC_INPUT");
  const sizing=request.sizing;
  const order=request.order;
  if(!isObject(sizing)||!isObject(order))throw Error("INVALID_TRADE_SEMANTIC_INPUT");
  const sizeFields=["contracts","max_loss_usd","entry_budget_usd"]
    .filter(field=>field in sizing);
  if(sizeFields.length!==1)throw Error("INVALID_TRADE_SEMANTIC_INPUT");
  const positive=(value:unknown):string=>{
    const normalized=normalizeDecimal(value);
    if(normalized.canonical===null)throw Error(normalized.error_code);
    return normalized.canonical;
  };
  const basis=sizeFields[0];
  const normalizedOrder:Record<string,unknown>={
    type:order.type,
    limit_price:order.limit_price==null?null:positive(order.limit_price),
    reference:order.reference??null,
    max_slippage_bps:order.max_slippage_bps,
  };
  if(order.max_entry_usd!=null)
    normalizedOrder.max_entry_usd=positive(order.max_entry_usd);
  const inputProtection=request.protection;
  let protection:Record<string,unknown>|null=null;
  if(inputProtection!=null){
    if(!isObject(inputProtection))throw Error("INVALID_TRADE_SEMANTIC_INPUT");
    if("stop_price" in inputProtection)
      protection={stop_price:positive(inputProtection.stop_price)};
    else if("stop_distance_bps" in inputProtection)
      protection={stop_distance_bps:inputProtection.stop_distance_bps};
    else throw Error("INVALID_TRADE_SEMANTIC_INPUT");
  }
  const semanticRequest={
    action:"execute",idempotency_key:request.idempotency_key,
    operation:request.operation,strategy_instance:request.strategy_instance,
    instrument:request.instrument,side:request.side,
    sizing:{[basis]:positive(sizing[basis])},
    order:normalizedOrder,protection,expires_in_ms:request.expires_in_ms,
  };
  const stable=(value:unknown):unknown=>{
    if(Array.isArray(value))return value.map(stable);
    if(isObject(value))return Object.fromEntries(
      Object.entries(value).sort(([left],[right])=>left<right?-1:left>right?1:0)
        .map(([key,child])=>[key,stable(child)])
    );
    return value;
  };
  return JSON.stringify(stable({
    account_key:accountKey,request:semanticRequest,
    schema:"okx.trade.semantic/v1",
  }));
}
export async function tradeSemanticSha256(accountKey:string,request:unknown):Promise<string>{
  const input=new TextEncoder().encode(canonicalTradeSemantic(accountKey,request));
  const digest=await crypto.subtle.digest("SHA-256",input);
  return Array.from(new Uint8Array(digest),v=>v.toString(16).padStart(2,"0")).join("");
}
,maxLength:70};
const pinDataset=action('pin_dataset',{idempotency_key:token,
 instrument:pinInstrument,timeframe_ms:timeframe,start_ms:integer(0),end_ms:integer(1)});
// P1-E1: native Research exclusively owns the durable catalogue lease and
// reachability-checked retention. The Edge exposes no filesystem path, raw
// artifact deletion, time override or account/order operations.
const retentionOperation={oneOf:[
 object({type:choice('inspect','pin','unpin'),job_id:decisionJob}),
 object({type:{const:'collect'},dry_run:{type:'boolean'},limit:integer(1,128)},['type','limit']),
]};
const retention=action('retention',{operation:retentionOperation});
// The legacy full manifest is still available with omitted `section`, while
// a compact overview and individually typed descriptors avoid a near-limit
// capabilities response when new Research actions are added.
const researchCapabilitySections=choice('overview','pin_dataset','dated_source','named_historical','retention','strategy_ids',
 'graph_backtest','graph_grid','graph_grid_cost_stress','graph_grid_oos_cost_stress',
 'graph_grid_oos_temporal_attribution','graph_grid_oos_multi_period_robustness',
 'graph_grid_anchor_transfer','compare_results','event_study','multivariate_study','hypothesis_study','hypothesis_family','basket_backtest','linear_backtest','mixed_backtest','dated_backtest','joint_analysis','joint_graph_study',
 'portfolio_backtest','joint_gate_portfolio_backtest','portfolio_anchor_transfer','pair_residual_study',
 'strategy_compositions','strategy_definitions','supported_data_modes',
 'unavailable_data_modes','timeframes_ms','limits','resource_proof',
 'ipc_isolation','result_views','decisions','oos','economics','source_evidence');
const jointPort=object({instrument:spotInstrument,timeframe_ms:timeframe,
 start_ms:integer(0),end_ms:integer(1),artifact_id:artifactId});
const jointJoin={oneOf:[object({kind:{const:'exact_closed'}}),
 object({kind:{const:'last_completed'},max_age_ms:integer(1,604800000)})]};
const eventStudySpec=object({version:choice('okx.research.event-study/v1'),
 graph:{...causalComposition,properties:{...causalComposition.properties,
  result_steps:{...causalComposition.properties.result_steps,maxItems:1}}},
 horizon_bars:integer(1,1000)});
export const MULTIVARIATE_STUDY_ACTION='multivariate_study';
const analyticalInstrument={type:'string',pattern:'^[A-Z0-9]{1,32}-(?:[A-Z0-9]{1,32}(?:-SWAP|-[0-9]{6})?|USD_UM-[0-9]{6})$',maxLength:70};
const analyticalPort=object({...jointPort.properties,instrument:analyticalInstrument});
const eventStudy=action('event_study',{idempotency_key:token,dataset:analyticalPort,
 study:eventStudySpec,data_mode:choice('counterfactual')});
function validAnalyticalInstrument(value:unknown):boolean {
 if(typeof value!=='string'||!matches(analyticalInstrument,value))return false;
 const parts=value.split('-');
 if(parts.length===2||parts[2]==='SWAP')return parts[0]!==parts[1];
 return datedQuote(value)!==undefined;
}
const multivariatePort=object({name:stepId,dataset:analyticalPort,
 graph:eventStudySpec.properties.graph,join:jointJoin,
 aggregation:object({version:choice('okx.research.closed-ohlcv/v1'),timeframe_ms:timeframe})
},['name','dataset','graph','join']);
const multivariateSpec=object({
 version:choice('okx.research.multivariate/v1'),
 decision_timeframe_ms:timeframe,decision_start_ms:integer(0),decision_end_ms:integer(1),
 ports:{type:'array',items:multivariatePort,minItems:1,maxItems:8},graph:causalComposition,
});
const multivariateStudy=action(MULTIVARIATE_STUDY_ACTION,{
 idempotency_key:token,study:multivariateSpec,data_mode:choice('counterfactual')});
export const HYPOTHESIS_STUDY_ACTION='hypothesis_study';
export const HYPOTHESIS_FAMILY_ACTION='hypothesis_family';
const hypothesisCondition={oneOf:[
 object({kind:{const:'native'},dataset:analyticalPort,graph:eventStudySpec.properties.graph}),
 object({kind:{const:'multivariate'},study:object({...multivariateSpec.properties,
  graph:eventStudySpec.properties.graph})}),
]};
const futureOutcome={oneOf:[
 object({kind:choice('terminal_return','maximum_upward_excursion','maximum_downward_excursion','close_path_drawdown')}),
 object({kind:{const:'first_level_crossing'},direction:{const:'up'},threshold_bps:integer(1,4294967295)}),
 object({kind:{const:'first_level_crossing'},direction:{const:'down'},threshold_bps:integer(1,9999)}),
]};
const hypothesisOutcome=object({version:choice('okx.research.hypothesis-outcome/v1'),
 horizon_bars:integer(1,1000),train_end_closed_ms:integer(1),outcome:futureOutcome});
const hypothesisStudy=action(HYPOTHESIS_STUDY_ACTION,{
 idempotency_key:token,study:object({version:choice('okx.research.hypothesis/v1'),
  condition:hypothesisCondition,outcome_dataset:analyticalPort,outcome:hypothesisOutcome}),
 data_mode:choice('counterfactual')});
const hypothesisFamily=action(HYPOTHESIS_FAMILY_ACTION,{
 idempotency_key:token,study:object({version:choice('okx.research.hypothesis-family/v1'),
  members:{type:'array',minItems:2,maxItems:8,items:object({
   id:{type:'string',pattern:'^[A-Za-z0-9_-]{1,32}$'},condition:hypothesisCondition})},
  outcome_dataset:analyticalPort,outcome:hypothesisOutcome}),
 data_mode:choice('counterfactual')});
const jointAnalysis=action('joint_analysis',{idempotency_key:token,
 primary:jointPort,secondary:jointPort,join:jointJoin,
 data_mode:choice('counterfactual')});
const jointGraphStudy=action('joint_graph_study',{idempotency_key:token,
 primary:jointPort,secondary:jointPort,join:jointJoin,
 primary_graph:jointPredicate,secondary_graph:jointPredicate,
 gate:choice('and','or'),data_mode:choice('counterfactual')});
// One quote balance, two SHA-pinned SPOT sources; not a trading operation.
const portfolioSignalWeights=object({on_true_bps:integer(0,10000),on_false_bps:integer(0,10000)});
const portfolioExecutionRules=object({primary_lot_size:money,secondary_lot_size:money,
 min_notional_quote:money});
const portfolioCosts=object({maker_fee_bps:{const:0},taker_fee_bps:number(0,10000),
 slippage_bps:number(0,9999),funding_mode:{const:'zero_assumption'}});
export const BASKET_BACKTEST_ACTION='basket_backtest';
const basketAsset=object({dataset:jointPort,graph:eventStudySpec.properties.graph,
 weights:portfolioSignalWeights,lot_size:money,min_notional_quote:money});
const basketStudy=action(BASKET_BACKTEST_ACTION,{idempotency_key:token,
 study:object({version:choice('okx.research.basket/v1'),
  capital:object({currency:text(32),amount:money}),
  assets:{type:'array',items:basketAsset,minItems:1,maxItems:8},
  costs:portfolioCosts,train_end_closed_ms:integer(1)}),
 data_mode:choice('counterfactual')});
export const LINEAR_BACKTEST_ACTION='linear_backtest';
const signedContracts={type:'string',pattern:"^(?:0|-?(?!0(?:\\.0+)?$)(?:0|[1-9]\\d*)(?:\\.\\d+)?)$",maxLength:30};
const linearLeg=object({instrument:{type:'string',pattern:'^[A-Z0-9]{1,32}-[A-Z0-9]{1,32}-SWAP$',maxLength:70},
 experiment_artifact:artifactId,graph:eventStudySpec.properties.graph,
 on_true_contracts:signedContracts,on_false_contracts:signedContracts,contract_lot:money,
 initial_margin_bps:integer(1,10000),maintenance_margin_bps:integer(1,10000)});
const linearStudy=action(LINEAR_BACKTEST_ACTION,{idempotency_key:token,
 study:object({version:choice('okx.research.linear-study/v1'),
  capital:object({currency:text(32),amount:money}),start_ms:integer(),end_ms:integer(1),
  timeframe_ms:timeframe,train_end_closed_ms:integer(1),
  legs:{type:'array',items:linearLeg,minItems:1,maxItems:8},
  costs:object({...portfolioCosts.properties,funding_mode:{const:'observed'}})}),
 data_mode:choice('counterfactual')});
export const MIXED_BACKTEST_ACTION='mixed_backtest';
const spotTarget={type:'string',pattern:"^(?:0|(?!0(?:\\.0+)?$)(?:0|[1-9]\\d*)(?:\\.\\d+)?)$",maxLength:29};
const mixedSpotLeg=object({dataset:jointPort,graph:eventStudySpec.properties.graph,
 on_true_base:spotTarget,on_false_base:spotTarget,base_lot:money,min_notional_quote:money});
const mixedStudy=action(MIXED_BACKTEST_ACTION,{idempotency_key:token,
 study:object({version:choice('okx.research.mixed-study/v1'),
  linear:linearStudy.properties.study,spot_legs:{type:'array',items:mixedSpotLeg,minItems:1,maxItems:7}}),
 data_mode:choice('counterfactual')});
export const DATED_SOURCE_ACTION='dated_source';
export const DATED_BACKTEST_ACTION='dated_backtest';
const datedInstrument={type:'string',pattern:'^[A-Z0-9]+-(?:[A-Z0-9]+|USD_UM)-[0-9]{6}$',maxLength:64};
function datedQuote(instrument:unknown):string|undefined {
 if(typeof instrument!=='string'||!matches(datedInstrument,instrument))return undefined;
 const [base,familyQuote]=instrument.split('-');
 const quote=familyQuote==='USD_UM'?'USD':familyQuote;
 return base!==quote?quote:undefined;
}
const datedSource=action(DATED_SOURCE_ACTION,{idempotency_key:token,
 operation:{oneOf:[
  object({kind:{const:'reference'},instrument:datedInstrument}),
  object({kind:{const:'delivery'},reference_capture_artifact:artifactId}),
  object({kind:{const:'dataset'},reference_capture_artifact:artifactId,
   delivery_capture_artifact:{anyOf:[artifactId,{type:'null'}]},timeframe_ms:timeframe,
   start_ms:integer(1),end_ms:integer(1)},['kind','reference_capture_artifact','timeframe_ms','start_ms','end_ms'])
 ]}});
const datedLeg=object({instrument:datedInstrument,dataset_artifact:artifactId,
 start_ms:integer(),end_ms:integer(1),graph:eventStudySpec.properties.graph,
 on_true_contracts:signedContracts,on_false_contracts:signedContracts,
 initial_margin_bps:integer(1,10000),maintenance_margin_bps:integer(1,10000),
 settlement_fee_bps:integer(0,10000)});
const datedStudy=action(DATED_BACKTEST_ACTION,{idempotency_key:token,
 study:object({version:choice('okx.research.dated-study/v1'),
  capital:object({currency:text(32),amount:money}),start_ms:integer(),end_ms:integer(1),
  timeframe_ms:timeframe,train_end_closed_ms:integer(1),
  dated_legs:{type:'array',items:datedLeg,minItems:1,maxItems:8},
  swap_legs:{type:'array',items:linearLeg,maxItems:7},
  spot_legs:{type:'array',items:mixedSpotLeg,maxItems:7},
  costs:object({...portfolioCosts.properties,funding_mode:choice('observed','zero_assumption')})}),
 data_mode:choice('counterfactual')});
// P1-C1 is opt-in: the original P1-B1 wire is byte-for-byte unchanged when
// `validation` is omitted. Existing weights are the implicit `base` candidate.
const portfolioCandidateId:Schema={type:'string',pattern:'^[a-z0-9_-]{1,32}$',minLength:1,maxLength:32};
const portfolioWeightCandidate=object({id:portfolioCandidateId,
 primary_weights:portfolioSignalWeights,secondary_weights:portfolioSignalWeights});
const portfolioValidation=object({kind:{const:'expanding_walk_forward'},
 train_fraction_bps:integer(5000,9000),folds:integer(2,4),
 candidates:{type:'array',minItems:1,maxItems:7,items:portfolioWeightCandidate}});
const namedHistoricalCosts=object({maker_fee_bps:number(0,10000),
 taker_fee_bps:number(0,10000),slippage_bps:number(0,10000),observed_funding:{const:false}});
const namedBacktestRecipe=object({dataset_artifact_id:artifactId,instrument:spotInstrument,
 timeframe_ms:timeframe,start_ms:integer(0),end_ms:integer(1),graph:namedSpec,
 snapshot:namedSnapshot,costs:namedHistoricalCosts,seed:integer()});
const namedGridRecipe=object({template:namedBacktestRecipe,
 variants:{type:'array',items:graphVariant,minItems:1,maxItems:100}});
const namedPortfolioPredicate=object({...namedSpec.properties,target_if_true:{const:1},
 target_if_false:{const:0},missing:{const:'hold'}});
const namedPortfolioRecipe=object({primary:jointPort,secondary:jointPort,
 primary_graph:namedPortfolioPredicate,secondary_graph:namedPortfolioPredicate,
 snapshot:namedSnapshot,primary_weights:portfolioSignalWeights,secondary_weights:portfolioSignalWeights,
 rules:portfolioExecutionRules,costs:portfolioCosts});
const namedGraphBacktest=action('named_graph_backtest',{idempotency_key:token,recipe:namedBacktestRecipe});
const namedGraphGrid=action('named_graph_grid',{idempotency_key:token,recipe:namedGridRecipe});
const namedPortfolioBacktest=action('named_portfolio_backtest',{idempotency_key:token,recipe:namedPortfolioRecipe});
const portfolioBacktest=action('portfolio_backtest',{idempotency_key:token,
 primary:jointPort,secondary:jointPort,
 primary_graph:jointPredicate,secondary_graph:jointPredicate,
 primary_weights:portfolioSignalWeights,secondary_weights:portfolioSignalWeights,
 rules:portfolioExecutionRules,costs:portfolioCosts,data_mode:choice('counterfactual'),
 validation:portfolioValidation},
 ['idempotency_key','primary','secondary','primary_graph','secondary_graph',
  'primary_weights','secondary_weights','rules','costs','data_mode']);
// P1-D1: both causal predicates feed one AND/OR gate. The resulting Boolean
// controls two joint target allocations within a single cash-only SPOT ledger;
// a missing predicate preserves the native UNKNOWN/no-trade distinction.
const portfolioPairBps=object({primary_bps:integer(0,10000),secondary_bps:integer(0,10000)});
const portfolioGateTargets=object({on_true:portfolioPairBps,on_false:portfolioPairBps});
const jointGatePortfolioBacktest=action('joint_gate_portfolio_backtest',{
 idempotency_key:token,primary:jointPort,secondary:jointPort,
 primary_graph:jointPredicate,secondary_graph:jointPredicate,
 gate:choice('and','or'),targets:portfolioGateTargets,
 rules:portfolioExecutionRules,costs:portfolioCosts,data_mode:choice('counterfactual')});
// P1-C2: freeze the last train-selected P1-C1 candidate, native causal graphs,
// ledger constraints and costs, then replay on independent later paired SPOT
// periods. Only exact SHA-pinned target datasets may vary across periods.
const portfolioTransferTarget=object({primary:jointPort,secondary:jointPort});
const portfolioAnchorTransfer=action('portfolio_anchor_transfer',{
 idempotency_key:token,anchor:object({job_id:decisionJob,result_id:artifactId}),
 targets:{type:'array',minItems:2,maxItems:4,items:portfolioTransferTarget}});
// Dimensionless return-only models. The fitted variant trains on a bounded
// historical prefix and freezes its coefficients for the untouched suffix;
// the diagnostic variant adds OOS evidence, not a trading/cointegration proof.
const fixedReturnBeta=object({kind:{const:'fixed_return_beta'},beta:number(-1000,1000)});
const trainPrefixReturnOls=object({kind:choice('train_prefix_return_ols_v1',
 'train_prefix_return_ols_diagnostics_v1','lagged_return_ols_v1'),
 train_fraction_bps:integer(5000,9000)});
// Expanding train prefixes, disjoint chronological holdouts, ex-post returns.
// This is NOT a pre-close price forecast or a trading signal.
const expandingWalkForwardReturnOlsV1=object({kind:{const:'expanding_walk_forward_return_ols_v1'},
 train_fraction_bps:integer(5000,9000),folds:integer(2,4)});
// P1-A3c3: bounded deterministic fraction-major/fold-minor grid. Native
// validation remains authoritative for resource, source and time admission.
const sensitivityWalkForwardV1=object({kind:{const:'sensitivity_walk_forward_v1'},
 fraction_start_bps:integer(5000,9000),fraction_step_bps:integer(0,4000),
 fraction_count:integer(1,8),folds_start:integer(2,4),folds_count:integer(1,3)});
// The secondary return predictor is from the previous *closed* bar, not the
// concurrent target close. Publication-time proof and trading are unavailable.
 const pairResidualStudy=action('pair_residual_study',{idempotency_key:token,
 primary:jointPort,secondary:jointPort,model:{oneOf:[fixedReturnBeta,trainPrefixReturnOls,expandingWalkForwardReturnOlsV1,sensitivityWalkForwardV1]},
 data_mode:choice('counterfactual')});
const exactSigned={type:'string',pattern:'^-?(?:0|[1-9]\\d*)(?:\\.\\d+)?$',maxLength:29};
const economicAmount=object({currency:text(16),amount:exactSigned});
const economicCase=object({instrument:text(64),product:choice('spot','linear_swap','inverse_swap','option'),
 side:choice('long','short'),quantity:money,entry_price:money,exit_price:money,
 contract_type:choice('linear','inverse'),contract_value:money,
 contract_value_currency:text(16),settle_currency:text(16),
 fees:economicAmount,funding:economicAmount},
 ['instrument','product','side','quantity','entry_price','exit_price','fees','funding']);
export const ACTION_SCHEMAS:Record<string,Schema[]>={
 accounts:[action('list'),action('status',{account}),action('connect',{...mutation,credential_ref:text(),alias:text(64),label:text(128),limits,enabled:{type:'boolean'}},['idempotency_key','credential_ref','alias','limits','enabled']),pauseResume,action('set_limits',{account,...mutation,expected_revision:integer(),limits:limitsWithEntry})],
 strategies:[
  action('list',{account}),
  action('status',{account,...instance}),
  action('create',{account,...mutation,...instance,definition_id:text(64),version:integer(1,1),parameters:liveStrategyParams,instruments:array(text(64)),timeframe_ms:timeframe,budget_usd:money}),
  action('update',{account,...mutation,...instance,expected_revision:integer(),parameters:liveStrategyParams,budget_usd:money,instruments:{...array(text(64),32),minItems:1},timeframe_ms:timeframe},['account','idempotency_key','instance_id','expected_revision','parameters','budget_usd']),
  action('restore_configuration',{account,...mutation,...instance,expected_revision:integer(2),source_revision:integer(1)}),
  action('start',{account,...mutation,...instance,expected_revision:integer(1),configuration_digest:{type:'string',pattern:'^[0-9a-f]{64}$'}}),
  action('stop',{account,...mutation,...instance}),
  action('capital_assign',{account,...mutation,...instance,direction:choice('assign','release'),amount_usd:money,expected_authority_revision:integer(1)},['account','idempotency_key','instance_id','direction','amount_usd','expected_authority_revision']),
 ],
 market:[screenCompare,action('instruments',{asset:text(16),settle_currency:text(16)},['asset']),action('snapshot',{instrument:text(64)}),action('microstructure',{instrument:text(64),size_contracts:money},['instrument']),action('capabilities')],
 research:[action('record_decision',{job_id:decisionJob,result_id:artifactId,expected_decision_id:artifactId,selection_artifact:artifactId,name:annotationText(128),hypothesis:annotationText(4096),status:choice('accepted','rejected','deferred'),reason:annotationText(2048)},['job_id','result_id','name','hypothesis','status','reason']),action('decision',{job_id:decisionJob,decision_id:artifactId},['job_id']),action('list',{limit:integer(1,50),cursor:decisionJob},['limit']),pinDataset,retention,researchRun,graphBacktest,graphGrid,namedGraphBacktest,namedGraphGrid,namedPortfolioBacktest,graphGridCostStress,graphGridOosCostStress,graphGridOosTemporalAttribution,graphGridOosMultiPeriodRobustness,graphGridAnchorTransfer,portfolioAnchorTransfer,compareResults,eventStudy,multivariateStudy,hypothesisStudy,hypothesisFamily,basketStudy,linearStudy,mixedStudy,datedSource,datedStudy,jointAnalysis,jointGraphStudy,portfolioBacktest,jointGatePortfolioBacktest,pairResidualStudy,evaluateGraphSignal,evaluateCapturedGraphSignal,evaluateCapturedNamedGraphSignal,replayCapturedNamedGraphSignal,action('benchmark',{idempotency_key:token}),action('status',{job_id:text()}),action('cancel',{job_id:text(),...mutation}),action('result',{job_id:text(),cursor:text(512),limit:integer(1,50),view:choice('summary','trades','equity','variants','export')},['job_id','limit']),action('capabilities',{section:researchCapabilitySections},[]),action('economics',{cases:{type:'array',items:economicCase,minItems:1,maxItems:8},data_mode:choice('counterfactual','historical_observed')}),action('validate',{...range,range_mode:choice('strict','normalize'),instruments:{...array(text(64),8),minItems:1},strategy_id:researchStrategies,parameters:researchParameters,costs,data_mode:choice('counterfactual','historical_observed')},['instruments','timeframe_ms','start_ms','end_ms','strategy_id','parameters','costs','data_mode'])],
 trade:[action('preview',{account,...trade},['account','operation','strategy_instance','instrument','side','sizing','order']),action('execute',{account,...mutation,...trade,expires_in_ms:integer(1,30000)},['account','idempotency_key','operation','strategy_instance','instrument','side','sizing','order','expires_in_ms']),action('status',{account,reference:text()}),action('cancel',{account,...mutation,reference:text()}),action('close',{account,...mutation,reference:text(),expires_in_ms:integer(1,30000)}),action('capabilities',{account}),action('preflight',{account})],
 portfolio:[portfolioHistory,action('scenario',{equity_usd:money,positions:array(object({instrument:text(64),side:choice('long','short'),notional_usd:money,margin_usd:money,price_shock_bps:integer(-10000,10000),volatility_bps:integer(0,10000),liquidity_cost_bps:integer(0,10000)}),8),correlations:array(object({left:integer(0,7),right:integer(0,7),rho:number(-1,1)}),28)},['equity_usd','positions','correlations'])],
 diagnostics:[action('explain',{reference:text(),account,view:choice('finance','operation','research','storage'),cycle_id:integer(1),limit:integer(1,4)},[]),action('runtime')],
};
for(const schema of ACTION_SCHEMAS.trade){if(['preview','execute'].includes(schema.properties.action.const))schema.allOf=[{if:{properties:{operation:{enum:['open','add','replace']}}},then:{required:['protection']}}];}
ACTION_SCHEMAS.diagnostics[0].allOf=[{anyOf:[{required:['account']},{required:['reference']}]}];
// The MCP tool is the permission/approval boundary. Do not mix preview
// with real order submission under a single model-callable descriptor.
const TOOL_NOTES:Record<string,{description:string;readOnlyHint:boolean;destructiveHint:boolean}>={
 accounts:{description:'Accounts',readOnlyHint:false,destructiveHint:true},
 strategies:{description:'Trade',readOnlyHint:false,destructiveHint:true},
 // `screen` can persist a Research job. A multi-action descriptor must not
 // claim that every action is read-only; it still has no destructive effect.
 market:{description:'composition; screen may create job',readOnlyHint:false,destructiveHint:false},
 // Mixed Research actions: job creation and retention mutation share the
 // descriptor with harmless catalog/result reads. Never mark all as read-only.
 research:{description:'Jobs; verified Research capture',readOnlyHint:false,destructiveHint:true},
 portfolio:{description:'Portfolio',readOnlyHint:true,destructiveHint:false},
 diagnostics:{description:'Trace',readOnlyHint:true,destructiveHint:false},
};
const TRADE_NOTES:Record<string,{description:string;readOnlyHint:boolean;destructiveHint:boolean}>={
 preview:{description:'Preview',readOnlyHint:true,destructiveHint:false},
 execute:{description:'Real order; loss; approval/limits/STOP',readOnlyHint:false,destructiveHint:true},
 status:{description:'State',readOnlyHint:true,destructiveHint:false},
 cancel:{description:'Cancel',readOnlyHint:false,destructiveHint:true},
 close:{description:'Close',readOnlyHint:false,destructiveHint:true},
 capabilities:{description:'Caps',readOnlyHint:true,destructiveHint:false},
 preflight:{description:'Gate',readOnlyHint:true,destructiveHint:false},
};
const annotation=(meta:{readOnlyHint:boolean;destructiveHint:boolean})=>({
 readOnlyHint:meta.readOnlyHint,destructiveHint:meta.destructiveHint,openWorldHint:false
});
// Every public tool states all three risk hints, including the multi-action
// tools. Financial hosts must not infer a permissive open-world default.
// Factor identical bounded schemas; internal validation keeps every expanded
// constraint. Standard JSON Schema references preserve tools/list bounds.
function publicSchema(schema:Schema):Schema {
// g = signed finite filter bound; m = positive source budget/price;
// o = nonnegative cost bps; P = pinned joint port; W/C = portfolio weights/costs.
// Short local keys keep every strict schema page inside the 24 KiB bound.
const definitions:Record<string,Schema>={d:money,t:text(),s:text(64),b:text(16),a:artifactId,j:decisionJob,k:token,i:integer(),n:integer(1),f:timeframe,p:integer(1,50),y:integer(1,1000),r:researchStrategies,q:researchParameters,x:stepId,c:costs,e:economicAmount,h:liveStrategyParams,u:{...array(text(64),8),minItems:1},v:choice('counterfactual','historical_observed'),w:array(account),l:{type:'string',pattern:'^link_[a-f0-9]{32}$'},z:{anyOf:[money,{type:'null'}]},g:number(-Number.MAX_SAFE_INTEGER),m:number(0.000000001),o:number(0,1000),P:jointPort,AP:analyticalPort,G:jointPredicate,F:integer(5000,9000),W:portfolioSignalWeights,C:portfolioCosts,I:graphIdentity,L:publicLegacyGraphSpec,N:namedNode,U:seriesUnit,K:functionKey,O:causalStep.properties.op,S:namedSpec,H:namedSnapshot,B:namedBacktestRecipe,J:namedPortfolioPredicate,A:namedGraph,D:portfolioExecutionRules,Z:number(0,10000),Q:integer(0,10000),T:portfolioPairBps,M:spotInstrument,R:object({job_id:decisionJob,result_id:artifactId}),V:causalComposition};
 const counts:Record<string,number>={};
 const key=(node:any):string|undefined=>Object.keys(definitions).find(k=>JSON.stringify(node)===JSON.stringify(definitions[k]));
 const count=(node:any):void=>{
  if(Array.isArray(node)){node.forEach(count);return;}
  if(node&&typeof node==='object'){const k=key(node);if(k){counts[k]=(counts[k]??0)+1;return;}Object.values(node).forEach(count);}
 };
 count(schema);
 const used=Object.fromEntries(Object.entries(definitions).filter(([k])=>(counts[k]??0)>=2));
 // Large shared predicates/ports are counted as one node above. Factor their
 // repeated strict scalar children too, instead of emitting the same schema
 // strings six times inside a $defs member. This changes no accepted values.
 if('G'in used){
  // Reuse exact scalar and result-reference constraints already present in
  // the Research catalogue, including nested $defs. No admission changes.
  Object.assign(definitions,{E:graphTarget,Y:integer(2,4),
   X:{type:'array',minItems:2,maxItems:8,items:{type:'object'}}});
  for(const name of ['x','V','Q','E','o','Y','X'])used[name]=definitions[name];
 }
 if('P'in used||'AP'in used){used.a=definitions.a;used.f=definitions.f;used.i=definitions.i;used.n=definitions.n;used.s=definitions.s;}
 if('P'in used&&'B'in used)used.M=definitions.M;
 if('B'in used){used.S=definitions.S;used.H=definitions.H;used.Z=definitions.Z;used.M=definitions.M;}
 if('S'in used||'J'in used){used.A=definitions.A;used.x=definitions.x;}
 if('H'in used||'A'in used){used.N=definitions.N;used.K=definitions.K;used.U=definitions.U;used.x=definitions.x;used.a=definitions.a;}
 if('N'in used){used.K=definitions.K;if('G'in used)used.O=definitions.O;}
 const factor=(node:any):any=>{
  if(Array.isArray(node))return node.map(factor);
  if(node&&typeof node==='object'){const k=key(node);if(k&&k in used)return {$ref:'#/$defs/'+k};return Object.fromEntries(Object.entries(node).map(([k,v])=>[k,factor(v)]));}
  return node;
 };
 // Definitions can reuse other definitions too (e.g. the nullable amount
 // contains the same bounded decimal as the non-null amount). Preserve the
 // exact constraints without duplicating wire bytes inside $defs.
 const nested=(node:any):any=>Array.isArray(node)?node.map(factor):
   node&&typeof node==='object'?Object.fromEntries(Object.entries(node).map(([k,v])=>[k,factor(v)])):node;
 const shared=Object.fromEntries(Object.entries(used).map(([k,v])=>[k,nested(v)]));
 return Object.keys(used).length?{...factor(schema),$defs:shared}:schema;
}

// A linked MCP account selector is consumed by the host, outside the wire DTO.
function publicAccountsSchema():Schema {
 const variants=ACTION_SCHEMAS.accounts;
 const linkSelector={type:'string',pattern:'^link_[a-f0-9]{32}$'};
 const properties=Object.assign({},...variants.map(s=>s.properties));
 // The exact discriminator is already checked by the closed oneOf branches.
 properties.action={};
 properties.link_id=linkSelector;
 return publicSchema({
   type:'object',properties,required:['action'],additionalProperties:false,
   oneOf:variants.map(s=>({
     properties:{
       ...Object.fromEntries(Object.keys(s.properties)
         .map(key=>[key,key==='action'?s.properties.action:{}])),
       // Root validates the selector once; each branch only grants membership.
       link_id:{},
     },
     required:s.required,additionalProperties:false
   }))
 });
}
// Every strategy action requires the same account. Close additional fields
// after the selected branch has evaluated its own action-specific properties.
function publicStrategiesSchema():Schema {
 const branches=ACTION_SCHEMAS.strategies.map(({properties,required})=>{
   const {account:_account,...actionProperties}=properties;
   return {properties:actionProperties,required:required.filter((key:string)=>key!=='account')};
 });
 const reads=branches.filter(branch=>!('idempotency_key' in branch.properties));
 const writes=branches.filter(branch=>'idempotency_key' in branch.properties)
   .map(({properties,required})=>{
     const {idempotency_key:_key,instance_id:_instance,...actionProperties}=properties;
     return {properties:actionProperties,required:required.filter((key:string)=>key!=='idempotency_key'&&key!=='instance_id')};
   });
 return publicSchema({
   type:'object',properties:{account},required:['account'],unevaluatedProperties:false,
   oneOf:[...reads,{properties:{...mutation,...instance},required:['idempotency_key','instance_id'],oneOf:writes}],
 });
}
// One shared field type table, with an independently closed action-specific
// membership/required set. This is equivalent to the expanded strict union,
// but avoids repeating long nested Research schemas in the 24 KiB tool list.
// For a closed object whose every declared property is mandatory,
// minProperties=property count is exactly equivalent to the required list.
// This is a standard JSON Schema transformation, not a relaxed validator.
function compactResearchSchema(schema:Schema):Schema {
 const visit=(node:Schema,branch=false):Schema=>{
  if(!node||typeof node!=='object'||Array.isArray(node))return node;
  const result={...node};
  if(Array.isArray(node.enum)&&node.enum.length===1){delete result.enum;result.const=node.enum[0];}
  const fields=Object.keys(node.properties??{});
  if(node.additionalProperties===false&&Array.isArray(node.required)&&
     fields.length===node.required.length+(branch?1:0)&&
     fields.every(field=>node.required.includes(field)||(branch&&field==='action'))){
   delete result.required;result.minProperties=fields.length;
  }
  for(const key of ['properties','$defs'])
   if(node[key])result[key]=Object.fromEntries(Object.entries(node[key]).map(([field,value])=>[field,visit(value as Schema)]));
  for(const key of ['oneOf','anyOf','allOf'])
   if(node[key])result[key]=node[key].map((child:Schema)=>visit(child,node===schema));
  for(const key of ['items','if','then','else'])
   if(node[key])result[key]=visit(node[key]);
  return result;
 };
 return visit(schema);
}
// Large studies have explicit public tool names, but retain the same native
// action registry, validators, job owner and result lifecycle.
const SCOPED_RESEARCH_ACTIONS:ReadonlySet<string>=new Set(['event_study',MULTIVARIATE_STUDY_ACTION,HYPOTHESIS_STUDY_ACTION,HYPOTHESIS_FAMILY_ACTION,BASKET_BACKTEST_ACTION,LINEAR_BACKTEST_ACTION,MIXED_BACKTEST_ACTION,DATED_SOURCE_ACTION,DATED_BACKTEST_ACTION]);
export function isScopedResearchAction(action:unknown):boolean {
 return typeof action==='string'&&SCOPED_RESEARCH_ACTIONS.has(action);
}
function publicResearchSchema():Schema {
 const actions=ACTION_SCHEMAS.research.filter(schema=>!isScopedResearchAction(schema.properties.action.const));
 // Share the common action-agnostic values at the root while every branch
 // remains a closed, independently typed list of permitted member names.
 const common:Schema={job_id:text()};
 const differing=new Set<string>();
 const counts=new Map<string,number>();
 for(const schema of actions)for(const [field,value]of Object.entries(schema.properties)){
   if(field==='action'||field==='job_id')continue;
   counts.set(field,(counts.get(field)??0)+1);
   if(!(field in common))common[field]=field==='graph_signal'?{type:'object'}:value;
   else if(JSON.stringify(common[field])!==JSON.stringify(value))differing.add(field);
 }
 // One-off types live in their action branch. Only repeated, identical types
 // are shared to avoid a second field declaration in the public schema.
 for(const field of Object.keys(common))
  if(field!=='job_id'&&((counts.get(field)??0)<2||differing.has(field)))delete common[field];
 // The native validators check every nested graph member. Factor the legacy
 // graph envelope across both actions within the catalog page budget.
 const branches=actions.map(schema=>{
   const properties=Object.fromEntries(Object.entries(schema.properties).map(([field,value])=>
     [field,field==='action'||(field==='job_id'&&['record_decision','decision'].includes(schema.properties.action.const))
       ||!(field in common)||differing.has(field)?value:{}]));
   // Existing graph composition is opaque only in the published catalog.
   // The local validator still verifies every nested member against Native.
   if(['graph_backtest','graph_grid'].includes(schema.properties.action.const))properties.graph_signal={type:'object'};
   if(['evaluate_graph_signal',EVALUATE_CAPTURED_GRAPH_SIGNAL].includes(schema.properties.action.const))
    properties.spec=publicLegacyGraphSpec;
  if(schema.properties.action.const==='evaluate_graph_signal'){
    // Publish closed-bar names within the catalog page budget. Local admission
    // checks positive/null OHLCV and exact member sets.
    properties.bars={type:'array',minItems:1,maxItems:256,items:{type:'object',
      properties:{time_ms:integer(1),open:{},high:{},low:{},close:{},volume:{}},
      required:['time_ms','open','high','low','close','volume']}};
  }
   if(schema.properties.action.const==='graph_grid'){
    properties.input={type:'object'};
    properties.fragment={type:'object'};
    // The per-step parameter union remains fully enforced locally and by the
    // Native compiler; this compact public form retains the finite envelope.
    properties.variants={type:'array',minItems:1,maxItems:100,items:{type:'object'}};
   }
   if(schema.properties.action.const==='compare_results')
    properties.results={type:'array',minItems:2,maxItems:8,items:{type:'object'}};
   if(schema.properties.action.const==='graph_grid_oos_multi_period_robustness')
    properties.sources={type:'array',minItems:2,maxItems:8,items:{type:'object'}};
   if(schema.properties.action.const==='graph_grid_anchor_transfer'){
    properties.anchor={type:'object'};
    properties.targets={type:'array',minItems:1,maxItems:8,items:{type:'object'}};
   }
   const {properties:_properties,required:_nativeRequired,...rest}=schema;
   // Every action discriminator is required exactly once at the root. The
   // branch retains its exact const/enum and independent requirements.
   const required=(schema.required as string[]).filter(field=>field!=='action');
   // `action` is mandatory at the public root. The capabilities branch has
   // no other required fields; omit its redundant array without weakening
   // the closed discriminator or any accepted JSON value.
   return required.length?{properties,required,...rest}:{properties,...rest};
 });
 const published=compactResearchSchema(publicSchema({type:'object',properties:common,required:['action'],oneOf:branches}));
 // Coalesce only byte-identical closed argument contracts whose sole
 // difference is the action discriminator. Distinct actions remain native
 // variants and keep their original validators and evidence.
 const groups=new Map<string,Schema>();
 const unique:Schema[]=[];
 for(const branch of published.oneOf){
  const {action,...properties}=branch.properties;
  if(typeof action.const!=='string'){unique.push(branch);continue;}
  const key=JSON.stringify({...branch,properties});
  const first=groups.get(key);
  if(!first){groups.set(key,branch);unique.push(branch);continue;}
  const prior=first.properties.action;
  first.properties.action={enum:[...(prior.enum??[prior.const]),action.const]};
 }
 return {...published,oneOf:unique};
}
function scopedResearchTools():Json[] {
 return ACTION_SCHEMAS.research.filter(schema=>isScopedResearchAction(schema.properties.action.const))
  .map(schema=>{
   const actionName=String(schema.properties.action.const);
   const {action:_action,...properties}=schema.properties;
   const inputSchema={...schema,type:'object',properties,
     required:(schema.required as string[]).filter(key=>key!=='action')};
   return {name:'research.'+actionName,
     description:actionName==='event_study'
       ?'Pinned causal event study and future return distribution. Creates a Research job; use research status, result or cancel.'
       :actionName===HYPOTHESIS_STUDY_ACTION
       ?'Pinned causal hypothesis, future outcome and purged holdout. Creates a Research job; use research status, result or cancel.'
       :actionName===HYPOTHESIS_FAMILY_ACTION
       ?'Frozen causal hypothesis family on one outcome grid. Creates a Research job; use research status, result or cancel.'
       :actionName===BASKET_BACKTEST_ACTION
       ?'Pinned same-quote SPOT basket with shared capital, causal weights and chronological holdout. Creates a Research job; use research status, result or cancel.'
       :actionName===LINEAR_BACKTEST_ACTION
       ?'Pinned same-quote Linear contracts, shared capital and funding. Creates a counterfactual Research job; use research status, result or cancel.'
       :actionName===MIXED_BACKTEST_ACTION
       ?'Pinned SPOT and Linear SWAP, one quote cash pool and causal targets. Creates a Research job; use research status, result or cancel.'
       :actionName===DATED_SOURCE_ACTION
       ?'Capture immutable FUTURES reference, delivery or closed OHLCV. Research job.'
       :actionName===DATED_BACKTEST_ACTION
       ?'Dated FUTURES, SWAP and SPOT portfolio with explicit expiry and causal targets. Research job.'
       :'Pinned multi-source causal Research study. Creates a Research job; use research status, result or cancel.',
     inputSchema:publicSchema(inputSchema),
     annotations:annotation({readOnlyHint:false,destructiveHint:false})};
  });
}
export const PUBLIC_TOOLS:Json[]=[
 ...Object.entries(ACTION_SCHEMAS).filter(([name])=>name!=='trade')
   .flatMap(([name,schemas])=>{
     const tool={name,description:TOOL_NOTES[name].description,
       inputSchema:name==='accounts'?publicAccountsSchema():name==='strategies'?publicStrategiesSchema():name==='research'?publicResearchSchema():publicSchema({oneOf:schemas}),
       annotations:annotation(TOOL_NOTES[name])};
     return name==='research'?[tool,...scopedResearchTools()]:[tool];
   }),
 ...ACTION_SCHEMAS.trade.map(schema=>{
   const scopedAction=String(schema.properties.action.const);
   const {action:_action,...properties}=schema.properties;
   // The explicit name already determines the action. Never let the model
   // override it through a second caller-controlled action field.
   const inputSchema={...schema,type:'object',properties,
     required:(schema.required as string[]).filter(k=>k!=='action')};
   return {name:'trade.'+scopedAction,description:TRADE_NOTES[scopedAction].description,
     inputSchema:publicSchema(inputSchema),annotations:annotation(TRADE_NOTES[scopedAction])};
 })
];
export function matches(s:Schema,v:unknown):boolean {
 if(s.allOf&&!s.allOf.every((x:Schema)=>matches(x,v)))return false;
 if(s.if&&matches(s.if,v)&&s.then&&!matches(s.then,v))return false;
 if(s.required&&(!isObject(v)||!s.required.every((k:string)=>Object.hasOwn(v,k))))return false;
 // `in` treats inherited JS prototype names as declared schema fields.
 // JSON objects may own "constructor", "toString" and "__proto__"; only
 // exact own members of the schema grant admission to native dispatch.
 if(!s.type&&s.properties&&isObject(v)&&((s.additionalProperties===false&&Object.keys(v).some(k=>!Object.hasOwn(s.properties,k)))||!Object.entries(s.properties).every(([k,x])=>!Object.hasOwn(v,k)||matches(x as Schema,v[k]))))return false;
 if(s.oneOf)return s.oneOf.filter((x:Schema)=>matches(x,v)).length===1;
 if(s.anyOf)return s.anyOf.some((x:Schema)=>matches(x,v));
 if('const'in s&&v!==s.const)return false;
 if(s.enum&&!s.enum.includes(v))return false;
 if(s.type==='null')return v===null;
 if(s.type==='object')return isObject(v)&&Object.keys(v).every(k=>Object.hasOwn(s.properties,k))&&s.required.every((k:string)=>Object.hasOwn(v,k))&&Object.entries(v).every(([k,x])=>matches(s.properties[k],x));
 if(s.type==='array')return Array.isArray(v)&&v.length>=(s.minItems??0)&&v.length<=(s.maxItems??100)&&(!s.uniqueItems||new Set(v.map(x=>JSON.stringify(x))).size===v.length)&&v.every(x=>matches(s.items,x));
 if(s.type==='string')return typeof v==='string'&&v.length>=(s.minLength??0)&&v.length<=(s.maxLength??Infinity)&&(!s.pattern||new RegExp(s.pattern).test(v));
 if(s.type==='integer'||s.type==='number')return typeof v==='number'&&Number.isFinite(v)&&(s.type!=='integer'||Number.isSafeInteger(v))&&v>=(s.minimum??-Infinity)&&v<=(s.maximum??Infinity);
 if(s.type==='boolean')return typeof v==='boolean';return true;
}
// A small, bounded, schema-derived diagnostic for an already rejected MCP
// invocation. Keep the authoritative validation in validTool/matches: this
// helper explains a failure, but can never broaden accepted native arguments.
// Paths consist only of schema-owned names and bounded array indices. Neither
// values nor unknown caller-provided keys enter any diagnostic string.
export type InvalidToolDiagnostic={
 reason_code:'UNSUPPORTED_ACTION'|'MISSING_REQUIRED_FIELD'|'UNRECOGNIZED_FIELD'|
  'INVALID_FIELD_TYPE'|'INVALID_FIELD_VALUE'|'INCOMPATIBLE_FIELDS';
 field_path:string;
 expected:string;
 allowed?:string[];
 next_action:'use_declared_action'|'supply_required_field'|'remove_unrecognized_field'|
  'correct_field_type'|'choose_allowed_value'|'respect_field_constraints'|
  'review_action_requirements';
};
function diagnostic(reason_code:InvalidToolDiagnostic['reason_code'],field_path:string,
 expected:string,schema?:Schema):InvalidToolDiagnostic {
 const choices:unknown[]|undefined=schema?.enum??('const'in (schema??{})?[schema?.const]:undefined);
 // Only schema-owned, short public constants may be suggested. Never include
 // caller values, unknown field names or raw schema regexes in the reply.
 const allowed=choices&&choices.length<=6&&choices.every(v=>
   (typeof v==='string'||typeof v==='number')&&String(v).length<=32&&
   /^[A-Za-z0-9._/-]+$/.test(String(v)))?choices.map(String):undefined;
 const next_action:InvalidToolDiagnostic['next_action']=
   reason_code==='UNSUPPORTED_ACTION'?'use_declared_action':
   reason_code==='MISSING_REQUIRED_FIELD'?'supply_required_field':
   reason_code==='UNRECOGNIZED_FIELD'?'remove_unrecognized_field':
   reason_code==='INVALID_FIELD_TYPE'?'correct_field_type':
   reason_code==='INCOMPATIBLE_FIELDS'?'review_action_requirements':
   allowed?'choose_allowed_value':'respect_field_constraints';
 const result:InvalidToolDiagnostic={reason_code,field_path:field_path.slice(0,96)||'$',
   expected:expected.slice(0,64),next_action};
 if(allowed&&JSON.stringify({...result,allowed}).length<=320)result.allowed=allowed;
 return result;
}
function schemaExpectation(schema:Schema):string {
 if(schema.type==='integer'||schema.type==='number'){
  const type=schema.type;
  if(Number.isFinite(schema.minimum)&&Number.isFinite(schema.maximum))
   return `${type} in [${schema.minimum}, ${schema.maximum}]`;
  return type;
 }
 if(schema.type==='string'){
  if(schema.pattern==='^sha256:[0-9a-f]{64}$')return 'sha256:<64 lowercase hex chars>';
  if(schema.pattern==='^[0-9a-f]{64}$')return '64 lowercase hex chars';
  if(schema.pattern==='^[a-z0-9_]{1,32}$')return 'lowercase step ID (1..32 chars)';
  return schema.pattern?'string matching declared format':'string';
 }
 if(schema.type==='array')return 'array matching declared item constraints';
 if(schema.type==='object'||schema.properties)return 'object with declared fields';
 if(schema.enum)return 'one declared enum value';
 if('const'in schema)return 'declared fixed value';
 return schema.type||'declared schema constraints';
}
function schemaTypeMatches(schema:Schema,value:unknown):boolean {
 if(schema.type==='object')return isObject(value);
 if(schema.type==='array')return Array.isArray(value);
 if(schema.type==='null')return value===null;
 if(schema.type==='string')return typeof value==='string';
 if(schema.type==='integer')return typeof value==='number'&&Number.isSafeInteger(value);
 if(schema.type==='number')return typeof value==='number'&&Number.isFinite(value);
 if(schema.type==='boolean')return typeof value==='boolean';
 return true;
}
function firstSchemaIssue(schema:Schema,value:unknown,path:string,depth:number):InvalidToolDiagnostic|null {
 // Only inspect a short path and at most the first eight items per array.
 // Other malformed shapes receive a safe generic fallback from the caller.
 if(depth>=9)return diagnostic('INVALID_FIELD_VALUE',path,'declared nested shape');
 if(!schemaTypeMatches(schema,value))
  return diagnostic('INVALID_FIELD_TYPE',path,schemaExpectation(schema),schema);
 if(schema.enum&&!schema.enum.includes(value))
  return diagnostic('INVALID_FIELD_VALUE',path,'one declared enum value',schema);
 if('const'in schema&&value!==schema.const)
  return diagnostic('INVALID_FIELD_VALUE',path,'declared fixed value',schema);
 if(schema.oneOf||schema.anyOf){
  const branches:Schema[]=schema.oneOf||schema.anyOf;
  const matched=branches.filter(branch=>matches(branch,value));
  if((schema.oneOf&&matched.length===1)||(schema.anyOf&&matched.length>0))return null;
  // Only drill into a unique structural branch. Picking an arbitrary union
  // alternative would incorrectly recommend irrelevant fields.
  if(isObject(value)){
   const candidates=branches.filter(branch=>branch.properties&&
    (!branch.required||branch.required.every((key:string)=>Object.hasOwn(value,key)))&&
    (!('kind'in branch.properties)||branch.properties.kind.const===value.kind));
   if(candidates.length===1)
    return firstSchemaIssue(candidates[0],value,path,depth+1)||
     diagnostic('INVALID_FIELD_VALUE',path,'one supported object shape');
  }
  return diagnostic('INVALID_FIELD_VALUE',path,'one supported shape');
 }
 if(schema.required&&(!isObject(value)||schema.required.some((key:string)=>!Object.hasOwn(value,key)))){
  if(!isObject(value))return diagnostic('INVALID_FIELD_TYPE',path,'object with declared fields');
  const missing=(schema.required as string[]).find(key=>!Object.hasOwn(value,key))!;
  return diagnostic('MISSING_REQUIRED_FIELD',path?`${path}.${missing}`:missing,
   schemaExpectation(schema.properties?.[missing]||{}),schema.properties?.[missing]);
 }
 if(schema.properties){
  if(!isObject(value))return diagnostic('INVALID_FIELD_TYPE',path,'object with declared fields');
  if(schema.additionalProperties===false&&Object.keys(value).some(key=>!Object.hasOwn(schema.properties,key)))
   return diagnostic('UNRECOGNIZED_FIELD',path,'declared fields only');
  for(const [key,child]of Object.entries(schema.properties)){
   if(Object.hasOwn(value,key)){
    const issue=firstSchemaIssue(child as Schema,value[key],path?`${path}.${key}`:key,depth+1);
    if(issue)return issue;
   }
  }
 }
 if(schema.type==='array'&&Array.isArray(value)){
  if(value.length<(schema.minItems??0)||value.length>(schema.maxItems??100))
   return diagnostic('INVALID_FIELD_VALUE',path,
    `array length ${schema.minItems??0}..${schema.maxItems??100}`);
  if(schema.uniqueItems&&new Set(value.map(item=>JSON.stringify(item))).size!==value.length)
   return diagnostic('INVALID_FIELD_VALUE',path,'array of unique items');
  for(let i=0;schema.items&&i<Math.min(value.length,8);i++){
   const issue=firstSchemaIssue(schema.items,value[i],`${path}[${i}]`,depth+1);
   if(issue)return issue;
  }
 }
 if(schema.allOf&&!schema.allOf.every((branch:Schema)=>matches(branch,value)))
  return diagnostic('INCOMPATIBLE_FIELDS',path,'action-specific field combination');
 if(!matches(schema,value))return diagnostic('INVALID_FIELD_VALUE',path,schemaExpectation(schema));
 return null;
}
export function invalidToolDiagnostic(name:string,args:unknown):InvalidToolDiagnostic|null {
 if(validTool(name,args))return null;
 if(!Object.hasOwn(ACTION_SCHEMAS,name))return null;
 const branches=ACTION_SCHEMAS[name];
 if(!branches)return null;
 if(!isObject(args))return diagnostic('INVALID_FIELD_TYPE','$','object with action');
 if(!Object.hasOwn(args,'action'))return diagnostic('MISSING_REQUIRED_FIELD','action','declared tool action');
 const branch=branches.find(schema=>schema.properties?.action&&matches(schema.properties.action,args.action));
 if(!branch)return diagnostic('UNSUPPORTED_ACTION','action','declared tool action',
  {enum:branches.flatMap(schema=>schema.properties.action.enum??[schema.properties.action.const])});
 return firstSchemaIssue(branch,args,'',0)||
  diagnostic('INCOMPATIBLE_FIELDS','$','action-specific constraints');
}
function validMarketOperatorRefs(args:Record<string,unknown>):boolean {
 if(args.action!=='screen'&&args.action!=='compare')return true;
 if(!Array.isArray(args.fields)||!args.fields.every(knownMarketOperator))return false;
 if(Array.isArray(args.filters)&&args.filters.some((filter:unknown)=>
    !isObject(filter)||!knownMarketOperator(filter.field)))return false;
 if(isObject(args.sort)&&!knownMarketOperator(args.sort.field))return false;
 if(isObject(args.composition)&&Array.isArray(args.composition.steps)
   &&args.composition.steps.some((step:unknown)=>isObject(step)&&
     (['open_interest','funding_rate'].includes(String(step.input))||step.other==='funding_rate'))){
   if(Array.isArray(args.instruments)&&args.instruments.some((id:unknown)=>
     typeof id!=='string'||!id.endsWith('-SWAP')))return false;
   if(isObject(args.universe)&&args.universe.instrument_type!=='SWAP')return false;
 }
 return true;
}
function validCompositionStep(s:unknown):boolean {
 if(!isObject(s))return false;
 if(['add_series','subtract_series','divide_series','multiply_series','rolling_pearson','rolling_beta','greater_than_series','less_than_series','and','or','if_else'].includes(String(s.op))){
  if(typeof s.other!=='string')return false;
 }else if('other'in s)return false;
 const hasPeriod=['rolling_mean','rolling_sum','rolling_max','rolling_min','rolling_range','rolling_quantile','rolling_frequency','rolling_pearson','rolling_beta','rolling_zscore','rolling_stddev','ema_series','wilder_series','lag','cooldown','forward_return_label'].includes(String(s.op));
 if(hasPeriod?!Number.isInteger(s.period)||Number(s.period)<1||Number(s.period)>1000:'period'in s)return false;
 if(s.op==='rolling_quantile'&&Number(s.period)<2)return false;
 if(s.op==='rolling_quantile'){
  if(!Number.isSafeInteger(s.quantile_bps)||Number(s.quantile_bps)<0||Number(s.quantile_bps)>10000)return false;
 }else if('quantile_bps'in s)return false;
 if(['rolling_pearson','rolling_beta'].includes(String(s.op))&&Number(s.period)<30)return false;
 if(['rolling_zscore','rolling_stddev','rolling_range'].includes(String(s.op))&&Number(s.period)<2)return false;
 if(['greater_than','less_than'].includes(String(s.op))){
  if(typeof s.threshold!=='number'||!Number.isFinite(s.threshold))return false;
 }else if('threshold'in s)return false;
 if(s.op==='scale_series'){
  if(typeof s.factor!=='number'||!Number.isFinite(s.factor))return false;
 }else if('factor'in s)return false;
 if(s.op==='forward_return_label'||s.op==='if_else'){
  if(typeof s.when!=='string')return false;
 }else if('when'in s)return false;
 return true;
}
function validResearchStrategy(args:Record<string,unknown>):boolean {
 if(!['validate','backtest','grid'].includes(String(args.action)))return true;
 const breakout=args.strategy_id==='close_breakout_v1';
 const parameters=args.action==='grid'?args.variants:[args.parameters];
 return Array.isArray(parameters)&&parameters.every(p=>isObject(p)&&
   (breakout?'lookback'in p:'fast'in p&&'slow'in p));
}
function validCausalSignal(spec:unknown):boolean {
 if(!isObject(spec)||!isObject(spec.graph)||!Array.isArray(spec.graph.steps)||
    !Array.isArray(spec.graph.result_steps)||!spec.graph.result_steps.includes(spec.signal_step))return false;
 // Match native pre-admission constraints. The Rust checked compiler owns
 // reference, unit and work-budget checks; this never dispatches a future label.
 return spec.graph.steps.every((step:unknown)=>isObject(step)&&
   step.op!=='forward_return_label'&&validCompositionStep(step));
}
export function validCapturedGraphSignalRequest(request:unknown):boolean{
 return isObject(request)&&matches(capturedGraphSignalRequest,request)&&validCausalSignal(request.spec);
}
export function validCapturedNamedGraphSignalRequest(type:unknown,request:unknown):boolean{
 if(type===REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL)return matches(capturedNamedGraphSignalReplayRequest,request);
 if(type!==EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL||!isObject(request)||
    new TextEncoder().encode(JSON.stringify(request)).byteLength>60*1024||
    !matches(capturedNamedGraphSignalRequest,request))return false;
 return validNamedGraphRecipe(request.spec,request.snapshot);
}
function validNamedGraphRecipe(spec:unknown,snapshot:unknown):boolean{
 if(!isObject(spec)||!isObject(spec.graph)||!Array.isArray(spec.graph.result_steps)||
    !spec.graph.result_steps.includes(spec.signal_step)||!isObject(snapshot)||
    !Array.isArray(snapshot.definitions))return false;
 const validNodes=(nodes:unknown):boolean=>Array.isArray(nodes)&&
  nodes.every(node=>isObject(node)&&(node.type==='call'||validCompositionStep(node)));
 return validNodes(spec.graph.nodes)&&
  snapshot.definitions.every(definition=>isObject(definition)&&validNodes(definition.body));
}
function validGraphSignalObservation(args:Record<string,unknown>):boolean {
 if(args.action!=='evaluate_graph_signal')return true;
 if(!validCausalSignal(args.spec)||!Array.isArray(args.bars)||
    args.bars.length<1||args.bars.length>256)return false;
 let previous=0;
 for(const raw of args.bars){
  if(!isObject(raw)||typeof raw.time_ms!=='number'||
     !Number.isSafeInteger(raw.time_ms)||raw.time_ms<=previous)return false;
  previous=raw.time_ms;
  const o=raw.open,h=raw.high,l=raw.low,c=raw.close,v=raw.volume;
  if([o,h,l,c].some(n=>n!==null&&(typeof n!=='number'||!Number.isFinite(n)||n<=0))||
     (v!==null&&(typeof v!=='number'||!Number.isFinite(v)||v<0)))return false;
  if(typeof h==='number'&&([o,l,c].some(n=>typeof n==='number'&&h<n))||
     typeof l==='number'&&([o,h,c].some(n=>typeof n==='number'&&l>n)))return false;
 }
 return typeof args.available_at_ms==='number'&&
   previous<args.available_at_ms&&args.available_at_ms<=Date.now();
}
function validResearchGraph(args:Record<string,unknown>):boolean {
 if(args.action==='graph_grid_oos_multi_period_robustness'){
  if(!Array.isArray(args.sources)||args.sources.length<2||args.sources.length>8)return false;
  const ids=args.sources.map((ref:unknown)=>isObject(ref)?ref.job_id:'');
  const artifacts=args.sources.map((ref:unknown)=>isObject(ref)?ref.result_id:'');
  return new Set(ids).size===ids.length&&new Set(artifacts).size===artifacts.length;
 }
 if(args.action==='graph_grid_anchor_transfer'){
  if(!isObject(args.anchor)||!Array.isArray(args.targets)||
     args.targets.length<1||args.targets.length>8)return false;
  const sources=[args.anchor,...args.targets];
  const jobs=sources.map((ref:unknown)=>isObject(ref)?ref.job_id:'');
  const artifacts=sources.map((ref:unknown)=>isObject(ref)?ref.result_id:'');
  return new Set(jobs).size===jobs.length&&new Set(artifacts).size===artifacts.length;
 }
 if(args.action==='compare_results'){
  if(!Array.isArray(args.results)||args.results.length<2||args.results.length>8)return false;
  const ids=args.results.map((ref:unknown)=>isObject(ref)?`${ref.job_id}:${ref.result_id}`:'');
  return new Set(ids).size===ids.length;
 }
 if(args.action!=='graph_backtest'&&args.action!=='graph_grid')return true;
 if(args.action==='graph_grid'&&(!isObject(args.input)||args.input.kind!=='pinned_dataset'))return false;
 if(isObject(args.input)&&args.input.kind==='pinned_dataset'){
  if(!Array.isArray(args.instruments)||args.instruments.length!==1||
     args.data_mode!=='counterfactual'||!isObject(args.costs)||
     args.costs.funding_mode!=='zero_assumption')return false;
 }
 if(!validCausalSignal(args.graph_signal))return false;
 if(args.action!=='graph_grid')return true;
 const spec=args.graph_signal;
 if(!isObject(spec)||!isObject(spec.graph)||!Array.isArray(spec.graph.steps)||
    !Array.isArray(args.variants)||args.variants.length<1||args.variants.length>100)return false;
 const steps=spec.graph.steps;
 const sourceById=new Map<string,Record<string,unknown>>();
 for(const step of steps){if(!isObject(step)||typeof step.id!=='string'||sourceById.has(step.id))return false;
  sourceById.set(step.id,step);
 }
 // The fragment is an immutable subset of this exact template. Rust verifies
 // its content SHA-256 at admission; a synchronous Edge validator cannot claim
 // to have performed that cryptographic proof.
 if(args.fragment!==undefined){
  if(!isObject(args.fragment)||!Array.isArray(args.fragment.steps))return false;
  const fragmentIds=new Set<string>();
  for(const part of args.fragment.steps){
   if(!isObject(part)||typeof part.id!=='string'||fragmentIds.has(part.id))return false;
   const original=sourceById.get(part.id);
   if(!original||Object.keys(original).length!==Object.keys(part).length||
      !Object.entries(part).every(([key,value])=>original[key]===value))return false;
   fragmentIds.add(part.id);
  }
 }
 const timeframe=Number(args.timeframe_ms),start=Number(args.start_ms),end=Number(args.end_ms);
 const bars=(end-start)/timeframe;
 if(!Number.isSafeInteger(bars)||bars<1||bars*steps.length*args.variants.length>8_000_000)return false;
 const variants=new Set<string>();
 const concrete=new Set<string>();
 for(const candidate of args.variants){
  if(!isObject(candidate)||typeof candidate.id!=='string'||variants.has(candidate.id)||
     !Array.isArray(candidate.overrides)||candidate.overrides.length<1||candidate.overrides.length>8)return false;
  variants.add(candidate.id);
  const changed=new Map<string,number>();
  for(const override of candidate.overrides){
   if(!isObject(override)||!isObject(override.parameter)||typeof override.step_id!=='string')return false;
   const step=sourceById.get(override.step_id),kind=override.parameter.kind;
   if(!step||!['period','quantile_bps','threshold','factor'].includes(String(kind))||
      !(String(kind) in step)||
      typeof override.parameter.value!=='number'||!Number.isFinite(override.parameter.value))return false;
   if(step.op==='rolling_quantile'&&kind==='period'&&override.parameter.value<2)return false;
   const key=`${override.step_id}:${String(kind)}`;
   if(changed.has(key))return false;
   changed.set(key,override.parameter.value);
  }
  // Equivalent graph parameters must not appear under different IDs and
  // silently consume more of the same train/OOS sample.
  const semantic=steps.map(step=>[step.id,...['period','quantile_bps','threshold','factor'].map(kind=>
    changed.get(`${String(step.id)}:${kind}`)??step[kind])]);
  const fingerprint=JSON.stringify(semantic);
  if(concrete.has(fingerprint))return false;
  concrete.add(fingerprint);
 }
 return true;
}
function validJointPinnedPorts(args:Record<string,unknown>):boolean {
 if(!['joint_analysis','joint_graph_study','pair_residual_study','portfolio_backtest','joint_gate_portfolio_backtest'].includes(String(args.action)))return true;
 if(!isObject(args.primary)||!isObject(args.secondary)||
    (!['pair_residual_study','portfolio_backtest','joint_gate_portfolio_backtest'].includes(String(args.action))&&!isObject(args.join))||
    args.data_mode!=='counterfactual')return false;
 const primary=args.primary,secondary=args.secondary;
 const spot=(port:Record<string,unknown>):[string,string]|null=>{
  if(typeof port.instrument!=='string'||!port.instrument.includes('-'))return null;
  const tokens=port.instrument.split('-');
  if(tokens.length!==2||tokens[0]===tokens[1])return null;
  if(!SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(port.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
     typeof port.start_ms!=='number'||typeof port.end_ms!=='number'||
     !Number.isSafeInteger(port.start_ms)||!Number.isSafeInteger(port.end_ms)||
     port.end_ms<=port.start_ms||port.start_ms%Number(port.timeframe_ms)!==0||
     port.end_ms%Number(port.timeframe_ms)!==0)return null;
  return [tokens[0],tokens[1]];
 };
 const a=spot(primary),b=spot(secondary);
 if(!a||!b||a[1]!==b[1]||
    (['portfolio_backtest','joint_gate_portfolio_backtest'].includes(String(args.action))&&
      (primary.instrument===secondary.instrument||primary.timeframe_ms!==secondary.timeframe_ms||
       primary.start_ms!==secondary.start_ms||primary.end_ms!==secondary.end_ms))||
    (args.action==='pair_residual_study'&&primary.timeframe_ms!==secondary.timeframe_ms))return false;
 const firstBars=(Number(primary.end_ms)-Number(primary.start_ms))/Number(primary.timeframe_ms);
 const secondBars=(Number(secondary.end_ms)-Number(secondary.start_ms))/Number(secondary.timeframe_ms);
 if(args.action==='pair_residual_study'&&isObject(args.model)&&
    ['train_prefix_return_ols_v1','train_prefix_return_ols_diagnostics_v1','expanding_walk_forward_return_ols_v1','lagged_return_ols_v1'].includes(String(args.model.kind))&&
    Number.isInteger(args.model.train_fraction_bps)&&
    Math.floor(firstBars*Number(args.model.train_fraction_bps)/10000)<=
      (args.model.kind==='lagged_return_ols_v1'?32:30))return false;
 if(args.action==='pair_residual_study'&&isObject(args.model)&&
    args.model.kind==='lagged_return_ols_v1'&&
    Number.isInteger(args.model.train_fraction_bps)&&
    firstBars-Math.floor(firstBars*Number(args.model.train_fraction_bps)/10000)<30)return false;
 if(args.action==='pair_residual_study'&&isObject(args.model)&&
    args.model.kind==='expanding_walk_forward_return_ols_v1'&&
    Number.isInteger(args.model.train_fraction_bps)&&Number.isInteger(args.model.folds)&&
    firstBars-Math.floor(firstBars*Number(args.model.train_fraction_bps)/10000)<
      30*Number(args.model.folds))return false;
 if(args.action==='pair_residual_study'&&isObject(args.model)&&
    args.model.kind==='sensitivity_walk_forward_v1'){
  const model=args.model;
  if(![model.fraction_start_bps,model.fraction_step_bps,model.fraction_count,
        model.folds_start,model.folds_count].every(Number.isSafeInteger))return false;
  const start=Number(model.fraction_start_bps),step=Number(model.fraction_step_bps);
  const fractions=Number(model.fraction_count),foldStart=Number(model.folds_start);
  const foldCount=Number(model.folds_count);
  if(fractions<1||fractions>8||foldCount<1||foldCount>3||fractions*foldCount>8||
     start<5000||start>9000||step<0||step>4000||
     (fractions===1?step!==0:step===0)||
     start+(fractions-1)*step>9000||foldStart<2||foldStart+foldCount-1>4)return false;
  let work=0;
  for(let i=0;i<fractions;i++){
   const fraction=start+i*step;
   const train=Math.floor(firstBars*fraction/10000);
   for(let j=0;j<foldCount;j++){
    const folds=foldStart+j;
    if(train<=30||firstBars-train<30*folds)return false;
    work+=firstBars*folds;
    if(work>8_000_000)return false;
   }
  }
 }
 return firstBars>0&&secondBars>0&&firstBars+secondBars<=1_000_000;
}
function validEventStudy(args:Record<string,unknown>):boolean {
 if(args.action!=='event_study')return true;
 if(!isObject(args.dataset)||!isObject(args.study)||!isObject(args.study.graph))return false;
 const port=args.dataset,graph=args.study.graph;
 if(!validAnalyticalInstrument(port.instrument)||
    !SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(port.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
    !Number.isSafeInteger(port.start_ms)||!Number.isSafeInteger(port.end_ms))return false;
 const start=Number(port.start_ms),end=Number(port.end_ms),tf=Number(port.timeframe_ms);
 if(start%tf!==0||end%tf!==0||end<=start||(end-start)/tf>10000)return false;
 return Array.isArray(graph.result_steps)&&graph.result_steps.length===1&&
    Array.isArray(graph.steps)&&graph.steps.every(step=>isObject(step)&&
     step.op!=='forward_return_label'&&validCompositionStep(step));
}
function validMultivariateStudy(args:Record<string,unknown>):boolean {
 if(args.action!==MULTIVARIATE_STUDY_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!Array.isArray(study.ports)||
    new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const range=(tf:unknown,start:unknown,end:unknown):boolean=>
  SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(tf as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])&&
  typeof start==='number'&&typeof end==='number'&&
  Number.isSafeInteger(start)&&Number.isSafeInteger(end)&&start>=0&&end>start&&
  start%Number(tf)===0&&end%Number(tf)===0&&(end-start)/Number(tf)<=10000;
 const graph=(value:unknown):boolean=>isObject(value)&&Array.isArray(value.steps)&&
  value.steps.every(step=>isObject(step)&&validCompositionStep(step));
 if(!range(study.decision_timeframe_ms,study.decision_start_ms,study.decision_end_ms)||
    !graph(study.graph))return false;
 const names=new Set<string>();
 for(const port of study.ports){
  if(!isObject(port)||typeof port.name!=='string'||names.has(port.name)||
     !isObject(port.dataset)||typeof port.dataset.instrument!=='string'||
     !graph(port.graph))return false;
  if(!validAnalyticalInstrument(port.dataset.instrument)||
     !range(port.dataset.timeframe_ms,port.dataset.start_ms,port.dataset.end_ms))return false;
  if(port.aggregation!==undefined){
   if(!isObject(port.aggregation)||!range(port.aggregation.timeframe_ms,port.dataset.start_ms,port.dataset.end_ms))return false;
   const source=Number(port.dataset.timeframe_ms),target=Number(port.aggregation.timeframe_ms);
   if(target<=source||target%source!==0)return false;
  }
  names.add(port.name);
 }
 return true;
}
function validBasketBacktest(args:Record<string,unknown>):boolean {
 if(args.action!==BASKET_BACKTEST_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!isObject(study.capital)||!Array.isArray(study.assets)||
    study.assets.length<1||study.assets.length>8||
    new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const positive=(value:unknown):boolean=>typeof value==='string'&&
  matches(money,value)&&value.replace('.','').length<=28;
 if(!positive(study.capital.amount))return false;
 const instruments=new Set<string>(),digests=new Set<string>();
 let grid:string|undefined,maxWeight=0;
 for(const asset of study.assets){
  if(!isObject(asset)||!isObject(asset.dataset)||!isObject(asset.graph)||
     !isObject(asset.weights)||!positive(asset.lot_size)||!positive(asset.min_notional_quote))return false;
  const port=asset.dataset;
  if(typeof port.instrument!=='string'||typeof port.artifact_id!=='string')return false;
  const parts=port.instrument.split('-');
  if(parts.length!==2||parts[0]===parts[1]||parts[1]!==study.capital.currency||
     instruments.has(port.instrument)||digests.has(port.artifact_id))return false;
  instruments.add(port.instrument);digests.add(port.artifact_id);
  const tf=Number(port.timeframe_ms),start=Number(port.start_ms),end=Number(port.end_ms),
   split=Number(study.train_end_closed_ms),bars=(end-start)/tf;
  if(!SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(port.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
     !Number.isSafeInteger(port.start_ms)||!Number.isSafeInteger(port.end_ms)||
     start<0||start%tf!==0||end%tf!==0||bars<10||bars>8192||
     !Number.isSafeInteger(study.train_end_closed_ms)||split%tf!==0||
     split-start<2*tf||split>=end)return false;
  const key=JSON.stringify([start,end,tf]);
  if(grid!==undefined&&key!==grid)return false;
  grid=key;
  const weights=[asset.weights.on_true_bps,asset.weights.on_false_bps];
  if(!weights.every(x=>Number.isSafeInteger(x)&&Number(x)>=0&&Number(x)<=10000))return false;
  maxWeight+=Math.max(...weights.map(Number));
  if(!Array.isArray(asset.graph.steps)||!Array.isArray(asset.graph.result_steps)||
     asset.graph.result_steps.length!==1||!asset.graph.steps.every(step=>
      isObject(step)&&step.op!=='forward_return_label'&&validCompositionStep(step)))return false;
 }
 return maxWeight<=10000;
}
function validLinearBacktest(args:Record<string,unknown>):boolean {
 if(args.action!==LINEAR_BACKTEST_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!isObject(study.capital)||!Array.isArray(study.legs)||
    study.legs.length<1||study.legs.length>8||
    new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const positive=(value:unknown)=>normalizeDecimal(value).canonical!==null;
 const signed=(value:unknown)=>value==='0'||normalizeDecimal(value,true).canonical!==null;
 if(!positive(study.capital.amount))return false;
 const tf=Number(study.timeframe_ms),start=Number(study.start_ms),end=Number(study.end_ms),
  split=Number(study.train_end_closed_ms),bars=(end-start)/tf;
 if(!SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(study.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
    !Number.isSafeInteger(study.start_ms)||!Number.isSafeInteger(study.end_ms)||
    !Number.isSafeInteger(study.train_end_closed_ms)||start<0||
    start%tf!==0||end%tf!==0||bars<10||bars>8192||split%tf!==0||split-start<2*tf||split>=end)return false;
 const instruments=new Set<string>(),artifacts=new Set<string>();
 for(const leg of study.legs){
  if(!isObject(leg)||typeof leg.instrument!=='string'||typeof leg.experiment_artifact!=='string'||
     !isObject(leg.graph)||!positive(leg.contract_lot)||!signed(leg.on_true_contracts)||
     !signed(leg.on_false_contracts))return false;
  const parts=leg.instrument.split('-');
  if(parts.length!==3||parts[2]!=='SWAP'||parts[0]===parts[1]||parts[1]!==study.capital.currency||
     instruments.has(leg.instrument)||artifacts.has(leg.experiment_artifact)||
     !Number.isSafeInteger(leg.initial_margin_bps)||!Number.isSafeInteger(leg.maintenance_margin_bps)||
     Number(leg.maintenance_margin_bps)<1||Number(leg.initial_margin_bps)>10000||
     Number(leg.maintenance_margin_bps)>Number(leg.initial_margin_bps))return false;
  instruments.add(leg.instrument);artifacts.add(leg.experiment_artifact);
  if(!Array.isArray(leg.graph.steps)||!Array.isArray(leg.graph.result_steps)||
     leg.graph.result_steps.length!==1||!leg.graph.steps.every(step=>
      isObject(step)&&step.op!=='forward_return_label'&&validCompositionStep(step)))return false;
 }
 return true;
}
function validMixedBacktest(args:Record<string,unknown>):boolean {
 if(args.action!==MIXED_BACKTEST_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!isObject(study.linear)||!Array.isArray(study.spot_legs)||
    !validLinearBacktest({action:LINEAR_BACKTEST_ACTION,study:study.linear})||
    !Array.isArray(study.linear.legs)||!isObject(study.linear.capital)||
    study.spot_legs.length<1||study.spot_legs.length+study.linear.legs.length>8||
    new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const linear=study.linear,legs=study.linear.legs,capital=study.linear.capital;
 const instruments=new Set<unknown>(legs.map((leg:any)=>leg.instrument));
 const artifacts=new Set<unknown>(legs.map((leg:any)=>leg.experiment_artifact));
 const positive=(value:unknown)=>typeof value==='string'&&matches(money,value)&&normalizeDecimal(value).canonical!==null;
 const nonnegative=(value:unknown)=>value==='0'||positive(value);
 for(const leg of study.spot_legs){
  if(!isObject(leg)||!isObject(leg.dataset)||!isObject(leg.graph)||
     !positive(leg.base_lot)||!positive(leg.min_notional_quote)||
     !nonnegative(leg.on_true_base)||!nonnegative(leg.on_false_base))return false;
  const port=leg.dataset;
  if(typeof port.instrument!=='string'||typeof port.artifact_id!=='string')return false;
  const parts=port.instrument.split('-');
  if(parts.length!==2||parts[0]===parts[1]||parts[1]!==capital.currency||
     instruments.has(port.instrument)||artifacts.has(port.artifact_id)||
     port.start_ms!==linear.start_ms||port.end_ms!==linear.end_ms||port.timeframe_ms!==linear.timeframe_ms)return false;
  instruments.add(port.instrument);artifacts.add(port.artifact_id);
  if(!Array.isArray(leg.graph.steps)||!Array.isArray(leg.graph.result_steps)||
     leg.graph.result_steps.length!==1||!leg.graph.steps.every(step=>
      isObject(step)&&step.op!=='forward_return_label'&&validCompositionStep(step)))return false;
 }
 return true;
}
function validDatedSource(args:Record<string,unknown>):boolean {
 if(args.action!==DATED_SOURCE_ACTION)return true;
 const op=args.operation;
 if(!isObject(op))return false;
 if(op.kind==='reference')return datedQuote(op.instrument)!==undefined;
 if(op.kind==='delivery')return matches(artifactId,op.reference_capture_artifact);
 if(op.kind!=='dataset')return false;
 const tf=Number(op.timeframe_ms),start=Number(op.start_ms),end=Number(op.end_ms),count=(end-start)/tf;
 return SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(op.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])&&
  Number.isSafeInteger(op.start_ms)&&Number.isSafeInteger(op.end_ms)&&start>0&&start%tf===0&&end%tf===0&&count>=1&&count<=8192;
}
function validDatedBacktest(args:Record<string,unknown>):boolean {
 if(args.action!==DATED_BACKTEST_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!isObject(study.capital)||!isObject(study.costs)||
  !Array.isArray(study.dated_legs)||!Array.isArray(study.swap_legs)||!Array.isArray(study.spot_legs)||
  study.dated_legs.length<1||study.dated_legs.length+study.swap_legs.length+study.spot_legs.length>8||
  new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const capital=study.capital,swaps=study.swap_legs,spot=study.spot_legs,dated=study.dated_legs;
 const tf=Number(study.timeframe_ms),start=Number(study.start_ms),end=Number(study.end_ms),split=Number(study.train_end_closed_ms),count=(end-start)/tf;
 if(!SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(study.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
  !Number.isSafeInteger(study.start_ms)||!Number.isSafeInteger(study.end_ms)||!Number.isSafeInteger(study.train_end_closed_ms)||
  start<0||start%tf!==0||end%tf!==0||count<10||count>8192||split%tf!==0||split-start<2*tf||split>=end||
  normalizeDecimal(capital.amount).canonical===null||
  study.costs.funding_mode!==(swaps.length?'observed':'zero_assumption'))return false;
 const instruments=new Set<unknown>(),artifacts=new Set<unknown>();
 const unique=(instrument:unknown,id:unknown)=>{if(instruments.has(instrument)||artifacts.has(id))return false;instruments.add(instrument);artifacts.add(id);return true;};
 const graph=(value:unknown)=>isObject(value)&&Array.isArray(value.steps)&&Array.isArray(value.result_steps)&&
  value.result_steps.length===1&&value.steps.every(step=>isObject(step)&&step.op!=='forward_return_label'&&validCompositionStep(step));
 const positive=(value:unknown)=>matches(money,value)&&normalizeDecimal(value).canonical!==null;
 const signed=(value:unknown)=>value==='0'||normalizeDecimal(value,true).canonical!==null;
 if(swaps.length&&!validLinearBacktest({action:LINEAR_BACKTEST_ACTION,study:{...study,legs:swaps}}))return false;
 for(const leg of swaps){if(!isObject(leg)||!unique(leg.instrument,leg.experiment_artifact))return false;}
 for(const leg of spot){
  if(!isObject(leg)||!isObject(leg.dataset)||typeof leg.dataset.instrument!=='string')return false;
  const port=leg.dataset,parts=String(port.instrument).split('-');
  if(parts.length!==2||parts[0]===parts[1]||parts[1]!==capital.currency||!unique(port.instrument,port.artifact_id)||
   port.start_ms!==start||port.end_ms!==end||port.timeframe_ms!==tf||
   !positive(leg.base_lot)||!positive(leg.min_notional_quote)||
   ![leg.on_true_base,leg.on_false_base].every(value=>value==='0'||positive(value))||!graph(leg.graph))return false;
 }
 let first=swaps.length||spot.length?start:end,last=swaps.length||spot.length?end:start;
 for(const leg of dated){
  if(!isObject(leg)||typeof leg.instrument!=='string'||!matches(datedInstrument,leg.instrument))return false;
  const a=Number(leg.start_ms),b=Number(leg.end_ms);
  if(datedQuote(leg.instrument)!==capital.currency||!unique(leg.instrument,leg.dataset_artifact)||
   !Number.isSafeInteger(leg.start_ms)||!Number.isSafeInteger(leg.end_ms)||a<start||b>end||a>=b||a%tf!==0||b%tf!==0||
   !signed(leg.on_true_contracts)||!signed(leg.on_false_contracts)||
   Number(leg.maintenance_margin_bps)>Number(leg.initial_margin_bps)||!graph(leg.graph))return false;
  first=Math.min(first,a);last=Math.max(last,b);
 }
 return first===start&&last===end;
}
function validHypothesisStudy(args:Record<string,unknown>):boolean {
 if(args.action!==HYPOTHESIS_STUDY_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!isObject(study.condition)||!isObject(study.outcome_dataset)||
    !isObject(study.outcome)||new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const target=study.outcome_dataset,condition=study.condition,outcome=study.outcome;
 const validPort=(port:unknown):boolean=>{
  if(!isObject(port)||typeof port.instrument!=='string')return false;
  const tf=Number(port.timeframe_ms),start=Number(port.start_ms),end=Number(port.end_ms);
  return validAnalyticalInstrument(port.instrument)&&
   SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(port.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])&&
   Number.isSafeInteger(port.start_ms)&&Number.isSafeInteger(port.end_ms)&&
   start>=0&&end>start&&start%tf===0&&end%tf===0&&(end-start)/tf<=10000;
 };
 const sameGrid=(start:unknown,end:unknown,tf:unknown):boolean=>
  start===target.start_ms&&end===target.end_ms&&tf===target.timeframe_ms;
 const graph=(value:unknown):boolean=>isObject(value)&&Array.isArray(value.steps)&&
  value.steps.every(step=>isObject(step)&&validCompositionStep(step))&&
  Array.isArray(value.result_steps)&&value.result_steps.length===1;
 if(!validPort(target))return false;
 const split=Number(outcome.train_end_closed_ms),horizon=Number(outcome.horizon_bars);
 const tf=Number(target.timeframe_ms),start=Number(target.start_ms),end=Number(target.end_ms);
 if(!Number.isSafeInteger(outcome.train_end_closed_ms)||!Number.isSafeInteger(outcome.horizon_bars)||
    horizon<1||horizon>1000||split%tf!==0||
    (split-start)/tf<=horizon||(end-split)/tf<=horizon)return false;
 if(condition.kind==='native')return isObject(condition.dataset)&&validPort(condition.dataset)&&
  sameGrid(condition.dataset.start_ms,condition.dataset.end_ms,condition.dataset.timeframe_ms)&&graph(condition.graph);
 if(condition.kind==='multivariate'&&isObject(condition.study))return sameGrid(
  condition.study.decision_start_ms,condition.study.decision_end_ms,condition.study.decision_timeframe_ms)&&
  graph(condition.study.graph)&&validMultivariateStudy({action:MULTIVARIATE_STUDY_ACTION,study:condition.study});
 return false;
}
function validHypothesisFamily(args:Record<string,unknown>):boolean {
 if(args.action!==HYPOTHESIS_FAMILY_ACTION)return true;
 const study=args.study;
 if(!isObject(study)||!Array.isArray(study.members)||study.members.length<2||study.members.length>8||
    new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const ids=new Set<string>(),recipes=new Set<string>();
 const canonical=(value:unknown):unknown=>Array.isArray(value)?value.map(canonical):
  isObject(value)?Object.fromEntries(Object.keys(value).sort().map(key=>[key,canonical(value[key])])):value;
 for(const member of study.members){
  if(!isObject(member)||typeof member.id!=='string'||!/^[A-Za-z0-9_-]{1,32}$/.test(member.id)||
     ids.has(member.id)||!isObject(member.condition))return false;
  const recipe=JSON.stringify(canonical(member.condition));
  if(recipes.has(recipe)||!validHypothesisStudy({
   action:HYPOTHESIS_STUDY_ACTION,idempotency_key:args.idempotency_key,data_mode:args.data_mode,
   study:{version:'okx.research.hypothesis/v1',condition:member.condition,
    outcome_dataset:study.outcome_dataset,outcome:study.outcome}
  }))return false;
  ids.add(member.id);recipes.add(recipe);
 }
 return true;
}
function validJointGraphStudy(args:Record<string,unknown>):boolean {
 if(!['joint_graph_study','portfolio_backtest','joint_gate_portfolio_backtest'].includes(String(args.action)))return true;
 for(const field of ['primary_graph','secondary_graph']){
  const spec=args[field];
  if(!isObject(spec)||spec.target_if_true!==1||spec.target_if_false!==0||spec.missing!=='hold'||
     !validCausalSignal(spec))return false;
 }
 return true;
}
function validPortfolioAnchorTransfer(args:Record<string,unknown>):boolean {
 if(args.action!=='portfolio_anchor_transfer')return true;
 if(!isObject(args.anchor)||!Array.isArray(args.targets)||
    args.targets.length<2||args.targets.length>4)return false;
 const artifactIds=new Set<string>();
 let instruments:[string,string]|undefined;
 let timeframe:number|undefined;
 let previousEnd=-1;
 for(const target of args.targets){
  if(!isObject(target)||!isObject(target.primary)||!isObject(target.secondary))return false;
  const p=target.primary,s=target.secondary;
  const spot=/^([A-Z0-9]{1,32})-([A-Z0-9]{1,32})$/;
  const a=typeof p.instrument==='string'?spot.exec(p.instrument):null;
  const b=typeof s.instrument==='string'?spot.exec(s.instrument):null;
  if(!a||!b||a[1]===a[2]||b[1]===b[2]||a[2]!==b[2]||
     p.instrument===s.instrument||
     !SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(p.timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
     p.timeframe_ms!==s.timeframe_ms||p.start_ms!==s.start_ms||p.end_ms!==s.end_ms||
     !Number.isSafeInteger(p.start_ms)||!Number.isSafeInteger(p.end_ms)||
     Number(p.start_ms)<0||Number(p.end_ms)<=Number(p.start_ms))return false;
  const unit=Number(p.timeframe_ms),start=Number(p.start_ms),end=Number(p.end_ms);
  const bars=(end-start)/unit;
  if(start%unit!==0||end%unit!==0||bars<30||bars>8192||
     start<previousEnd||
     (instruments!==undefined&&
       (p.instrument!==instruments[0]||s.instrument!==instruments[1]||unit!==timeframe)))return false;
  if(typeof p.artifact_id!=='string'||typeof s.artifact_id!=='string'||
     artifactIds.has(p.artifact_id)||artifactIds.has(s.artifact_id)||
     p.artifact_id===s.artifact_id)return false;
  artifactIds.add(p.artifact_id);artifactIds.add(s.artifact_id);
  instruments=[p.instrument as string,s.instrument as string];
  timeframe=unit;previousEnd=end;
 }
 return true;
}
function validPinDataset(args:Record<string,unknown>):boolean {
 if(args.action!=='pin_dataset')return true;
 const {instrument,timeframe_ms,start_ms,end_ms}=args;
 if(typeof instrument!=='string'||!/^[A-Z0-9]{1,32}-[A-Z0-9]{1,32}$/.test(instrument))return false;
 const [base,quote]=instrument.split('-');
 if(base===quote||!SUPPORTED_CANDLE_TIMEFRAMES_MS.includes(timeframe_ms as typeof SUPPORTED_CANDLE_TIMEFRAMES_MS[number])||
    !Number.isSafeInteger(start_ms)||!Number.isSafeInteger(end_ms)||
    Number(start_ms)<0||Number(end_ms)<=Number(start_ms))return false;
 const timeframe=Number(timeframe_ms),start=Number(start_ms),end=Number(end_ms);
 const bars=(end-start)/timeframe;
 return start%timeframe===0&&end%timeframe===0&&
   Number.isSafeInteger(bars)&&bars>=30&&bars<=8192;
}
function validPortfolioBacktest(args:Record<string,unknown>):boolean {
 if(args.action!=='portfolio_backtest')return true;
 if(!isObject(args.costs)||args.costs.funding_mode!=='zero_assumption'||
    !isObject(args.primary)||!isObject(args.secondary)||
    !isObject(args.primary_weights)||!isObject(args.secondary_weights)||
    !isObject(args.primary_graph)||!isObject(args.secondary_graph))return false;
 const left=args.primary_weights,right=args.secondary_weights;
 if(![left.on_true_bps,left.on_false_bps,right.on_true_bps,right.on_false_bps]
    .every(x=>Number.isSafeInteger(x)&&Number(x)>=0&&Number(x)<=10000))return false;
 if(Math.max(Number(left.on_true_bps),Number(left.on_false_bps))+
    Math.max(Number(right.on_true_bps),Number(right.on_false_bps))>10000)return false;
 const bars=(Number(args.primary.end_ms)-Number(args.primary.start_ms))/Number(args.primary.timeframe_ms);
 const first=args.primary_graph.graph,second=args.secondary_graph.graph;
 if(!isObject(first)||!isObject(second)||!Array.isArray(first.steps)||!Array.isArray(second.steps))return false;
 if(bars<10||bars>8192||bars*(first.steps.length+second.steps.length)>8_000_000)return false;
 if(args.validation===undefined)return true;
 const mode=args.validation;
 if(!isObject(mode)||mode.kind!=='expanding_walk_forward'||
    !Number.isSafeInteger(mode.train_fraction_bps)||
    !Number.isSafeInteger(mode.folds)||!Array.isArray(mode.candidates)||
    mode.candidates.length<1||mode.candidates.length>7)return false;
 const trainBps=Number(mode.train_fraction_bps),folds=Number(mode.folds);
 const initialTrain=Math.floor(bars*trainBps/10_000);
 if(trainBps<5000||trainBps>9000||folds<2||folds>4||
    initialTrain<60||bars-initialTrain<30*folds||
    bars*folds*(mode.candidates.length+1)*4>1_000_000||
    Number(args.costs.taker_fee_bps)+10>10_000||
    Number(args.costs.slippage_bps)+10>=10_000)return false;
 const ids=new Set<string>(['base']);
 const allocations=new Set<string>([JSON.stringify([
  left.on_true_bps,left.on_false_bps,right.on_true_bps,right.on_false_bps])]);
 for(const candidate of mode.candidates){
  if(!isObject(candidate)||typeof candidate.id!=='string'||
     !/^[a-z0-9_-]{1,32}$/.test(candidate.id)||ids.has(candidate.id)||
     !isObject(candidate.primary_weights)||!isObject(candidate.secondary_weights))return false;
  const p=candidate.primary_weights,s=candidate.secondary_weights;
  if(![p.on_true_bps,p.on_false_bps,s.on_true_bps,s.on_false_bps]
    .every(x=>Number.isSafeInteger(x)&&Number(x)>=0&&Number(x)<=10_000)||
     Math.max(Number(p.on_true_bps),Number(p.on_false_bps))+
     Math.max(Number(s.on_true_bps),Number(s.on_false_bps))>10_000)return false;
  const fingerprint=JSON.stringify([p.on_true_bps,p.on_false_bps,s.on_true_bps,s.on_false_bps]);
  if(allocations.has(fingerprint))return false;
  ids.add(candidate.id);allocations.add(fingerprint);
 }
 return true;
}
function validJointGatePortfolioBacktest(args:Record<string,unknown>):boolean {
 if(args.action!=='joint_gate_portfolio_backtest')return true;
 if(!isObject(args.primary)||!isObject(args.secondary)||
    !isObject(args.primary_graph)||!isObject(args.secondary_graph)||
    !isObject(args.targets)||!isObject(args.targets.on_true)||!isObject(args.targets.on_false)||
    !isObject(args.costs)||args.costs.funding_mode!=='zero_assumption'||
    args.primary.artifact_id===args.secondary.artifact_id)return false;
 for(const value of [args.targets.on_true,args.targets.on_false]){
  if(!isObject(value)||!Number.isSafeInteger(value.primary_bps)||
     !Number.isSafeInteger(value.secondary_bps)||
     Number(value.primary_bps)<0||Number(value.secondary_bps)<0||
     Number(value.primary_bps)+Number(value.secondary_bps)>10000)return false;
 }
 const bars=(Number(args.primary.end_ms)-Number(args.primary.start_ms))/Number(args.primary.timeframe_ms);
 const primary=args.primary_graph.graph,secondary=args.secondary_graph.graph;
 if(!isObject(primary)||!isObject(secondary)||
    !Array.isArray(primary.steps)||!Array.isArray(secondary.steps))return false;
 return bars>=30&&bars<=8192&&
   bars*(primary.steps.length+secondary.steps.length)<=8_000_000;
}
function validGraphGridCostStress(args:Record<string,unknown>):boolean {
 if(args.action!=='graph_grid_cost_stress')return true;
 if(!Array.isArray(args.scenarios)||args.scenarios.length<1||args.scenarios.length>4)return false;
 const ids=new Set<string>(),pairs=new Set<string>();
 for(const value of args.scenarios){
  if(!isObject(value)||typeof value.id!=='string'||
     !/^[a-z0-9_]{1,32}$/.test(value.id)||
     !Number.isInteger(value.taker_fee_delta_bps)||!Number.isInteger(value.slippage_delta_bps))return false;
  const fee=Number(value.taker_fee_delta_bps),slippage=Number(value.slippage_delta_bps);
  if(fee<0||fee>1000||slippage<0||slippage>1000||fee+slippage===0)return false;
  const pair=`${fee}:${slippage}`;
  if(ids.has(value.id)||pairs.has(pair))return false;
  ids.add(value.id);pairs.add(pair);
 }
 return true;
}
// The typed action schema owns shape; the same native compiler owns all
// units, function revisions, snapshot hash, expansion and aggregate work.
const NAMED_HISTORICAL_ACTIONS=['named_graph_backtest','named_graph_grid','named_portfolio_backtest'];
function validNamedHistorical(args:Record<string,unknown>):boolean{
 if(!NAMED_HISTORICAL_ACTIONS.includes(String(args.action)))return true;
 if(!isObject(args.recipe)||new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 const recipe=args.recipe;
 const checkedPort=(port:Record<string,unknown>,max:number,min=1):boolean=>{
  if(typeof port.instrument!=='string')return false;
  const [base,quote]=port.instrument.split('-');
  const tf=Number(port.timeframe_ms),start=Number(port.start_ms),end=Number(port.end_ms);
  const bars=(end-start)/tf;
  return base!==quote&&Number.isSafeInteger(bars)&&bars>=min&&bars<=max&&start%tf===0&&end%tf===0;
 };
 const checkedGraph=(value:unknown):boolean=>isObject(value)&&checkedPort(value,10000)&&
  validNamedGraphRecipe(value.graph,value.snapshot);
 if(args.action==='named_graph_backtest')return checkedGraph(recipe);
 if(args.action==='named_graph_grid'){
  if(!checkedGraph(recipe.template)||!isObject(recipe.template)||
     !isObject(recipe.template.graph)||!isObject(recipe.template.graph.graph)||
     !Array.isArray(recipe.template.graph.graph.nodes)||!Array.isArray(recipe.variants))return false;
  const nodes=recipe.template.graph.graph.nodes;
  const authored=nodes.filter(node=>isObject(node)&&node.type==='step');
  const byId=new Map(authored.map(step=>[step.id,step]));
  const ids=new Set(),variants=new Set();
  for(const candidate of recipe.variants){
   if(!isObject(candidate)||ids.has(candidate.id)||!Array.isArray(candidate.overrides))return false;
   ids.add(candidate.id);
   const changed=new Map<string,number>();
   for(const override of candidate.overrides){
    if(!isObject(override)||!isObject(override.parameter))return false;
    const step=byId.get(override.step_id),kind=String(override.parameter.kind);
    const key=String(override.step_id)+':'+kind;
    if(!step||!Object.hasOwn(step,kind)||changed.has(key)||
       (step.op==='rolling_quantile'&&kind==='period'&&Number(override.parameter.value)<2))return false;
    changed.set(key,Number(override.parameter.value));
   }
   const fingerprint=JSON.stringify(authored.map(step=>[step.id,...['period','quantile_bps','threshold','factor'].map(kind=>
    changed.get(String(step.id)+':'+kind)??step[kind])]));
   if(variants.has(fingerprint))return false;
   variants.add(fingerprint);
  }
  return true;
 }
 if(!isObject(recipe.primary)||!isObject(recipe.secondary)||
    !isObject(recipe.primary_weights)||!isObject(recipe.secondary_weights)||
    recipe.primary.artifact_id===recipe.secondary.artifact_id||
    !checkedPort(recipe.primary,8192,10)||!checkedPort(recipe.secondary,8192,10)||
    !validJointPinnedPorts({...recipe,action:'portfolio_backtest',data_mode:'counterfactual'}))return false;
 const first=recipe.primary_weights,second=recipe.secondary_weights;
 return Math.max(Number(first.on_true_bps),Number(first.on_false_bps))+
   Math.max(Number(second.on_true_bps),Number(second.on_false_bps))<=10000&&
   validNamedGraphRecipe(recipe.primary_graph,recipe.snapshot)&&
   validNamedGraphRecipe(recipe.secondary_graph,recipe.snapshot);
}
export function validTool(name:string,args:unknown):boolean {
 if(!Object.hasOwn(ACTION_SCHEMAS,name))return false;
 if(name==='research'&&isObject(args)&&NAMED_HISTORICAL_ACTIONS.includes(String(args.action)))
  return matches({oneOf:ACTION_SCHEMAS.research},args)&&validNamedHistorical(args);
 // The Research IPC accepts up to 10k bars, but its independent authenticated
 // Edge socket is capped at 64 KiB including transport metadata. Public MCP
 // admission uses 256 bars and leaves 4 KiB of frame/owner binding headroom.
 if(name==='research'&&isObject(args)&&args.action==='evaluate_graph_signal'&&
    new TextEncoder().encode(JSON.stringify(args)).byteLength>60*1024)return false;
 if(name==='research'&&isObject(args)&&args.action===EVALUATE_CAPTURED_GRAPH_SIGNAL){
  const {action:_action,...request}=args;
  return validCapturedGraphSignalRequest(request);
 }
 if(name==='research'&&isObject(args)&&
    (args.action===EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL||args.action===REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL)){
  const {action,...request}=args;
  return validCapturedNamedGraphSignalRequest(action,request);
 }
 if(name==='research'&&isObject(args)&&!validGraphSignalObservation(args))return false;
 if(name==='strategies'&&isObject(args)&&args.action==='restore_configuration'&&
    (args.instance_id==='manual'||typeof args.source_revision!=='number'||
     typeof args.expected_revision!=='number'||args.source_revision>=args.expected_revision))return false;
 if(name==='research'&&isObject(args)&&(!validPortfolioAnchorTransfer(args)||!validPinDataset(args)||!validEventStudy(args)||!validMultivariateStudy(args)||!validHypothesisStudy(args)||!validHypothesisFamily(args)||!validBasketBacktest(args)||!validLinearBacktest(args)||!validMixedBacktest(args)||!validDatedSource(args)||!validDatedBacktest(args)))return false;
 if(name==='market'&&isObject(args)&&!validMarketOperatorRefs(args))return false;if(name==='research'&&isObject(args)&&(!validResearchStrategy(args)||!validResearchGraph(args)||!validJointPinnedPorts(args)||!validJointGraphStudy(args)||!validPortfolioBacktest(args)||!validJointGatePortfolioBacktest(args)||!validGraphGridCostStress(args)))return false;if(name==='research'&&isObject(args)&&args.action==='record_decision'){for(const [field,max]of [['name',128],['hypothesis',4096],['reason',2048]]as const){const value=args[field];if(typeof value!=='string'||!value.trim()||new TextEncoder().encode(value).byteLength>max)return false;}if(new TextEncoder().encode(JSON.stringify([args.name,args.hypothesis,args.reason])).byteLength>6144)return false;}if(name==='market'&&isObject(args)&&isObject(args.composition)){if(args.action!=='screen'||!Array.isArray(args.fields)||!Array.isArray(args.composition.result_steps)||args.fields.length+args.composition.result_steps.length>14)return false;if(Array.isArray(args.composition.steps)&&!args.composition.steps.every(validCompositionStep))return false;}if(name==='trade'&&isObject(args)&&['preview','execute'].includes(String(args.action))&&['open','add','replace'].includes(String(args.operation))&&!args.protection)return false;return !!ACTION_SCHEMAS[name]&&matches({oneOf:ACTION_SCHEMAS[name]},args)&&!(isObject(args)&&typeof args.start_ms==='number'&&typeof args.end_ms==='number'&&args.end_ms<=args.start_ms);}
export function isExecutionMutation(type:unknown,action?:unknown):boolean{return type==='connect_account'||(type==='trade'&&['execute','cancel','close'].includes(String(action)))||(type==='strategies'&&!['list','status'].includes(String(action)))||(type==='research'&&['retention','pin_dataset','backtest','graph_backtest','graph_grid',...NAMED_HISTORICAL_ACTIONS,'graph_grid_cost_stress','graph_grid_oos_cost_stress','graph_grid_oos_temporal_attribution','graph_grid_oos_multi_period_robustness','graph_grid_anchor_transfer','portfolio_anchor_transfer','event_study',MULTIVARIATE_STUDY_ACTION,HYPOTHESIS_STUDY_ACTION,HYPOTHESIS_FAMILY_ACTION,BASKET_BACKTEST_ACTION,LINEAR_BACKTEST_ACTION,MIXED_BACKTEST_ACTION,DATED_SOURCE_ACTION,DATED_BACKTEST_ACTION,'joint_analysis','joint_graph_study','portfolio_backtest','joint_gate_portfolio_backtest','pair_residual_study','grid','benchmark','cancel','record_decision'].includes(String(action)));}
// One policy for both owner routing and native-profile admission. Keeping
// independent operation allowlists in each layer risks accepting a Research
// route that its own execution profile then rejects (or vice versa).
const RESEARCH_NATIVE_OPERATIONS=new Set([
  'market','market_capabilities','market_microstructure','research','find_instruments',
  'market_overview','portfolio_scenario','diagnostics','evaluate_graph_signal',EVALUATE_CAPTURED_GRAPH_SIGNAL,
  EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL,REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL,
]);
export function isResearchNativeOperation(operation:unknown):boolean{
  if(!isObject(operation)||typeof operation.type!=='string'||!RESEARCH_NATIVE_OPERATIONS.has(operation.type))return false;
  return operation.type!=='diagnostics'||(isObject(operation.request)&&operation.request.view==='research');
}
export function executionProfilePermitsOperation(profile:unknown,operation:unknown):boolean{
  return profile==='engine'||(profile==='research'&&isResearchNativeOperation(operation));
}

// Semantic DTO matches the Native TradeRequest::Execute wire representation,
// not raw MCP field order. Dynamic policy/strategy revisions are NOT request
// identity. Absent optional fields become the existing serde defaults only.
export function canonicalTradeSemantic(accountKey:string, request:unknown):string {
  if(!isObject(request)||request.action!=="execute")
    throw Error("INVALID_TRADE_SEMANTIC_INPUT");
  const sizing=request.sizing;
  const order=request.order;
  if(!isObject(sizing)||!isObject(order))throw Error("INVALID_TRADE_SEMANTIC_INPUT");
  const sizeFields=["contracts","max_loss_usd","entry_budget_usd"]
    .filter(field=>field in sizing);
  if(sizeFields.length!==1)throw Error("INVALID_TRADE_SEMANTIC_INPUT");
  const positive=(value:unknown):string=>{
    const normalized=normalizeDecimal(value);
    if(normalized.canonical===null)throw Error(normalized.error_code);
    return normalized.canonical;
  };
  const basis=sizeFields[0];
  const normalizedOrder:Record<string,unknown>={
    type:order.type,
    limit_price:order.limit_price==null?null:positive(order.limit_price),
    reference:order.reference??null,
    max_slippage_bps:order.max_slippage_bps,
  };
  if(order.max_entry_usd!=null)
    normalizedOrder.max_entry_usd=positive(order.max_entry_usd);
  const inputProtection=request.protection;
  let protection:Record<string,unknown>|null=null;
  if(inputProtection!=null){
    if(!isObject(inputProtection))throw Error("INVALID_TRADE_SEMANTIC_INPUT");
    if("stop_price" in inputProtection)
      protection={stop_price:positive(inputProtection.stop_price)};
    else if("stop_distance_bps" in inputProtection)
      protection={stop_distance_bps:inputProtection.stop_distance_bps};
    else throw Error("INVALID_TRADE_SEMANTIC_INPUT");
  }
  const semanticRequest={
    action:"execute",idempotency_key:request.idempotency_key,
    operation:request.operation,strategy_instance:request.strategy_instance,
    instrument:request.instrument,side:request.side,
    sizing:{[basis]:positive(sizing[basis])},
    order:normalizedOrder,protection,expires_in_ms:request.expires_in_ms,
  };
  const stable=(value:unknown):unknown=>{
    if(Array.isArray(value))return value.map(stable);
    if(isObject(value))return Object.fromEntries(
      Object.entries(value).sort(([left],[right])=>left<right?-1:left>right?1:0)
        .map(([key,child])=>[key,stable(child)])
    );
    return value;
  };
  return JSON.stringify(stable({
    account_key:accountKey,request:semanticRequest,
    schema:"okx.trade.semantic/v1",
  }));
}
export async function tradeSemanticSha256(accountKey:string,request:unknown):Promise<string>{
  const input=new TextEncoder().encode(canonicalTradeSemantic(accountKey,request));
  const digest=await crypto.subtle.digest("SHA-256",input);
  return Array.from(new Uint8Array(digest),v=>v.toString(16).padStart(2,"0")).join("");
}
