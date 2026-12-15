import {ACTION_SCHEMAS,EVALUATE_CAPTURED_GRAPH_SIGNAL,EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL,REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL,MULTIVARIATE_STUDY_ACTION,HYPOTHESIS_STUDY_ACTION,HYPOTHESIS_FAMILY_ACTION,BASKET_BACKTEST_ACTION,LINEAR_BACKTEST_ACTION,MIXED_BACKTEST_ACTION,DATED_SOURCE_ACTION,DATED_BACKTEST_ACTION,isScopedResearchAction,PUBLIC_TOOLS,MARKET_OPERATORS,SUPPORTED_CANDLE_TIMEFRAMES_MS,validTool,invalidToolDiagnostic,matches,isExecutionMutation,isResearchNativeOperation,executionProfilePermitsOperation,validCapturedGraphSignalRequest,validCapturedNamedGraphSignalRequest} from './execution_tools.js';
import {TOOL_CONTRACT_VERSION} from './shared.js';
const fail=(v:boolean,n:string)=>{if(!v)throw Error(n);};
// One owner policy drives both Research routing and runtime-profile admission.
for(const type of ['market','market_capabilities','market_microstructure','research','find_instruments','market_overview','portfolio_scenario','evaluate_graph_signal',EVALUATE_CAPTURED_GRAPH_SIGNAL,EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL,REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL]){
 const op={type,request:{action:'capabilities'}};
 fail(isResearchNativeOperation(op)&&executionProfilePermitsOperation('research',op),`Research owner admits ${type}`);
}
for(const type of ['connect_account','trade','strategies','portfolio','account_summary','mailbox_telemetry','unknown']){
 const op={type,request:{action:'status'}};
 fail(!isResearchNativeOperation(op)&&!executionProfilePermitsOperation('research',op),`Research owner has no finance or unrecognized operation ${type}`);
}
for(const view of ['finance','operation','storage',undefined]){
 const op={type:'diagnostics',request:{view}};
 fail(!isResearchNativeOperation(op)&&!executionProfilePermitsOperation('research',op),`Research cannot request diagnostics view ${view}`);
}
fail(isResearchNativeOperation({type:'diagnostics',request:{view:'research'}}), 'Research owns its diagnostics view');
fail(!isResearchNativeOperation({type:'diagnostics'}), 'Research diagnostics require an explicit scoped view');
fail(validTool('diagnostics',{action:'explain',view:'research',reference:'a'.repeat(64)}),'research diagnostics uses existing strict tool');
fail(!validTool('diagnostics',{action:'explain',view:'unknown',reference:'a'.repeat(64)}),'unknown diagnostic view is rejected');
function sample(s:any):any{
 if(!s?.properties?.action&&s?.properties?.instrument?.pattern==='^[A-Z0-9]{1,32}-[A-Z0-9]{1,32}$')
  return {instrument:'BTC-USDT',timeframe_ms:60000,start_ms:0,end_ms:120000,artifact_id:'sha256:'+'a'.repeat(64)};
 if('const'in s)return s.const;
 if(s.enum)return s.enum[0];
 if(s.oneOf)return sample(s.oneOf[0]);
 if(s.anyOf)return sample(s.anyOf[0]);
 if(s.type==='object'||(s.properties&&s.required))return Object.fromEntries(Object.entries(s.properties).filter(([k])=>s.required.includes(k)).map(([k,x])=>[k,sample(x)]));
 if(s.type==='array')return [sample(s.items)];
 if(s.type==='string'&&s.pattern==='^sha256:[0-9a-f]{64}$')return 'sha256:'+'a'.repeat(64);
 if(s.type==='string'&&s.pattern==='^[0-9a-f]{64}$')return 'a'.repeat(64);
 if(s.type==='string')return (s.pattern && s.maxLength===29 && new RegExp(s.pattern).test('1'))?'1':(s.pattern?.includes('0-9]{1,9}')||s.pattern?.includes('\\d{1,9}'))?'1':s.minLength===8?'command_0001':'fixture';
 if(s.type==='integer'||s.type==='number')return s.minimum??1;
 if(s.type==='boolean')return true;
 return null;
}
// Same action; a separate typed estimand, not a new public tool.
const numericDataset={instrument:'BTC-USDT',timeframe_ms:60000,start_ms:0,end_ms:6000000,artifact_id:'sha256:'+'a'.repeat(64)};
const numericHypothesis={action:HYPOTHESIS_STUDY_ACTION,idempotency_key:'numeric-hypothesis',data_mode:'counterfactual',study:{
 version:'okx.research.numeric-hypothesis/v1',condition:{kind:'native',dataset:numericDataset,graph:{
  version:'okx.market.composition/v1',steps:[{id:'ret',op:'returns_series',input:'close'}],result_steps:['ret']}},
 outcome_dataset:numericDataset,outcome:{version:'okx.research.hypothesis-outcome/v1',horizon_bars:1,train_end_closed_ms:3000000,
  holdout_periods:2,outcome:{kind:'terminal_return'}}}};
fail(validTool('research',numericHypothesis),'numeric hypothesis uses existing typed action');
fail(!validTool('research',{...numericHypothesis,study:{...numericHypothesis.study,outcome:{...numericHypothesis.study.outcome,minimum_effect_bps:1}}}),
 'numeric hypothesis rejects event contrast effect');
export const payloadFixtures:{tool:string;action:string;positive:any;negative:any[]}[]=[];
for(const [tool,schemas]of Object.entries(ACTION_SCHEMAS))for(const schema of schemas){
 const good=sample(schema);
 if('start_ms'in good)good.end_ms=good.start_ms+100000;
 if(tool==='market'&&good.action==='screen'){good.instruments=['BTC-USDT-SWAP'];good.fields=[MARKET_OPERATORS[0]];}
 if(tool==='research'&&good.action==='backtest')good.parameters={fast:9,slow:21};
 if(tool==='research'&&good.action==='pin_dataset'){
  good.instrument='BTC-USDT';good.timeframe_ms=60000;
  good.start_ms=0;good.end_ms=30*60000;
 }
 if(tool==='research'&&good.action==='event_study'){
  good.study={version:'okx.research.event-study/v1',
   graph:{version:'okx.market.composition/v1',steps:[
    {id:'prior',op:'lag',input:'close',period:6},
    {id:'ratio',op:'divide_series',input:'close',other:'prior'},
    {id:'above',op:'greater_than',input:'ratio',threshold:0.97},
    {id:'event',op:'not',input:'above'}
   ],result_steps:['event']},horizon_bars:24};
  good.dataset={...good.dataset,instrument:'BTC-USDT',timeframe_ms:3600000,end_ms:120*3600000};
 }
 if(tool==='research'&&good.action===MULTIVARIATE_STUDY_ACTION){
  const graph={version:'okx.market.composition/v1',
   steps:[{id:'ret',op:'returns_series',input:'close'}],result_steps:['ret']};
  good.study={version:'okx.research.multivariate/v1',decision_timeframe_ms:60000,
   decision_start_ms:0,decision_end_ms:60*60000,
   ports:['btc','eth','sol'].map((name,index)=>({
    name,dataset:{instrument:name.toUpperCase()+'-USDT',timeframe_ms:60000,start_ms:0,end_ms:60*60000,
     artifact_id:'sha256:'+['a','b','c'][index].repeat(64)},graph,join:{kind:'exact_closed'}
   })),
   graph:{version:graph.version,steps:[
    {id:'sum',op:'add_series',input:'btc',other:'eth'},
    {id:'net',op:'subtract_series',input:'sum',other:'sol'}
   ],result_steps:['net']}};
 }
 if(tool==='research'&&good.action===HYPOTHESIS_STUDY_ACTION){
  const graph={version:'okx.market.composition/v1',
   steps:[{id:'ret',op:'returns_series',input:'close'},
    {id:'event',op:'greater_than',input:'ret',threshold:0.0}],result_steps:['event']};
  const dataset={instrument:'BTC-USDT',timeframe_ms:60000,start_ms:0,end_ms:60*60000,
   artifact_id:'sha256:'+'a'.repeat(64)};
  good.study={version:'okx.research.hypothesis/v1',
   condition:{kind:'native',dataset,graph},
   outcome_dataset:{...dataset,instrument:'ETH-USDT',artifact_id:'sha256:'+'b'.repeat(64)},
   outcome:{version:'okx.research.hypothesis-outcome/v1',horizon_bars:2,train_end_closed_ms:30*60000,
    outcome:{kind:'terminal_return'}}};
 }
 if(tool==='research'&&good.action===HYPOTHESIS_FAMILY_ACTION){
  const single=payloadFixtures.find(f=>f.tool==='research'&&f.action===HYPOTHESIS_STUDY_ACTION)!.positive.study;
  const second=JSON.parse(JSON.stringify(single.condition));
  second.graph.steps[1].threshold=0.01;
  good.study={version:'okx.research.hypothesis-family/v1',
   members:[{id:'up',condition:single.condition},{id:'large_up',condition:second}],
   outcome_dataset:single.outcome_dataset,outcome:single.outcome};
 }
 if(tool==='research'&&good.action===BASKET_BACKTEST_ACTION){
  const graph={version:'okx.market.composition/v1',
   steps:[{id:'ret',op:'returns_series',input:'close'},
    {id:'event',op:'greater_than',input:'ret',threshold:0}],result_steps:['event']};
  good.study={version:'okx.research.basket/v1',capital:{currency:'USDT',amount:'12000'},
   assets:['BTC','ETH','SOL'].map((name,index)=>({
    dataset:{instrument:name+'-USDT',timeframe_ms:60000,start_ms:0,end_ms:60*60000,
     artifact_id:'sha256:'+['a','b','c'][index].repeat(64)},graph,
    weights:{on_true_bps:3000,on_false_bps:0},lot_size:'0.001',min_notional_quote:'1'
   })),costs:{maker_fee_bps:0,taker_fee_bps:5,slippage_bps:2,funding_mode:'zero_assumption'},
   train_end_closed_ms:30*60000};
 }
 if(tool==='research'&&good.action===LINEAR_BACKTEST_ACTION){
  good.study={"version":"okx.research.linear-study/v1","capital":{"currency":"USDT","amount":"1000"},"start_ms":0,"end_ms":3600000,"timeframe_ms":60000,"train_end_closed_ms":1800000,"legs":[{"instrument":"BTC-USDT-SWAP","experiment_artifact":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","graph":{"version":"okx.market.composition/v1","steps":[{"id":"ret","op":"returns_series","input":"close"},{"id":"event","op":"greater_than","input":"ret","threshold":0}],"result_steps":["event"]},"on_true_contracts":"2","on_false_contracts":"0","contract_lot":"1","initial_margin_bps":2000,"maintenance_margin_bps":1000},{"instrument":"ETH-USDT-SWAP","experiment_artifact":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","graph":{"version":"okx.market.composition/v1","steps":[{"id":"ret","op":"returns_series","input":"close"},{"id":"event","op":"greater_than","input":"ret","threshold":0}],"result_steps":["event"]},"on_true_contracts":"-3","on_false_contracts":"0","contract_lot":"1","initial_margin_bps":2000,"maintenance_margin_bps":1000}],"costs":{"maker_fee_bps":0,"taker_fee_bps":5,"slippage_bps":2,"funding_mode":"observed"}};
 }
 if(tool==='research'&&good.action===MIXED_BACKTEST_ACTION){
  const linear=JSON.parse(JSON.stringify(payloadFixtures.find(f=>f.tool==='research'&&f.action===LINEAR_BACKTEST_ACTION)!.positive.study));
  good.study={version:'okx.research.mixed-study/v1',linear,spot_legs:[{
   dataset:{instrument:'BTC-USDT',timeframe_ms:linear.timeframe_ms,start_ms:linear.start_ms,end_ms:linear.end_ms,artifact_id:'sha256:'+'c'.repeat(64)},
   graph:linear.legs[0].graph,on_true_base:'1',on_false_base:'0',base_lot:'1',min_notional_quote:'1'}]};
 }
 if(tool==='research'&&good.action===DATED_SOURCE_ACTION)good.operation={kind:'reference',instrument:'BTC-USD_UM-261225'};
 if(tool==='research'&&good.action===DATED_BACKTEST_ACTION){
  const mixed=JSON.parse(JSON.stringify(payloadFixtures.find(f=>f.tool==='research'&&f.action===MIXED_BACKTEST_ACTION)!.positive.study));
  const linear=mixed.linear;
  good.study={version:'okx.research.dated-study/v1',capital:linear.capital,
   start_ms:linear.start_ms,end_ms:linear.end_ms,timeframe_ms:linear.timeframe_ms,train_end_closed_ms:linear.train_end_closed_ms,
   dated_legs:[{instrument:'BTC-USDT-270326',dataset_artifact:'sha256:'+'d'.repeat(64),start_ms:0,end_ms:linear.end_ms,
    graph:linear.legs[0].graph,on_true_contracts:'2',on_false_contracts:'0',initial_margin_bps:2000,maintenance_margin_bps:1000,settlement_fee_bps:5}],
   swap_legs:linear.legs,spot_legs:mixed.spot_legs,costs:linear.costs};
 }
 if(tool==='research'&&good.action==='evaluate_graph_signal'){
  good.available_at_ms=120000;
  good.bars=[{time_ms:60000,open:100,high:101,low:99,close:100,volume:2}];
  good.spec={version:'okx.graph-signal/v1',graph:{version:'okx.market.composition/v1',
   steps:[{id:'above',op:'greater_than',input:'close',threshold:100}],result_steps:['above']},
   signal_step:'above',target_if_true:1,target_if_false:0,missing:'hold'};
 }
 if(tool==='research'&&good.action===EVALUATE_CAPTURED_GRAPH_SIGNAL){
  good.instrument='BTC-USDT-SWAP';
  good.limit=1000;
  good.spec=payloadFixtures.find(x=>x.tool==='research'&&x.action==='evaluate_graph_signal')!.positive.spec;
 }
 if(tool==='research'&&good.action===EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL){
  good.instrument='BTC-USDT-SWAP';
  good.limit=1000;
  const key={name:'identity',revision:7};
  good.snapshot={definitions:[{key,arguments:[{name:'value',unit:'price'}],
   body:[],output:'value',output_unit:'price'}],
   content_sha256:'sha256:2da646698419ba1761e3b09c61b6a8023fa61d6a9a948444b5c937624c744d86'};
  good.spec={graph:{nodes:[
   {type:'call',id:'reading',function:key,arguments:['close']},
   {type:'step',id:'above',op:'greater_than',input:'reading',threshold:100},
  ],result_steps:['above']},signal_step:'above',target_if_true:1,target_if_false:0,missing:'hold'};
 }
 if(tool==='research'&&good.action==='graph_grid'){
  good.instruments=['ETH-USDT'];good.timeframe_ms=60000;good.start_ms=0;good.end_ms=6000000;
  good.input={kind:'pinned_dataset',artifact_id:'sha256:'+'a'.repeat(64)};
  good.data_mode='counterfactual';good.costs={maker_fee_bps:0,taker_fee_bps:0,slippage_bps:0,funding_mode:'zero_assumption'};
  good.graph_signal={version:'okx.graph-signal/v1',graph:{version:'okx.market.composition/v1',steps:[
   {id:'average',op:'rolling_mean',input:'close',period:2},
   {id:'above',op:'greater_than',input:'average',threshold:100},
  ],result_steps:['above']},signal_step:'above',target_if_true:1,target_if_false:0,missing:'hold'};
  good.variants=[{id:'period3',overrides:[{step_id:'average',parameter:{kind:'period',value:3}}]}];
 }
 if(tool==='research'&&['named_graph_backtest','named_graph_grid','named_portfolio_backtest'].includes(good.action)){
  const key={name:'identity',revision:7};
  const snapshot={definitions:[{key,arguments:[{name:'value',unit:'price'}],
   body:[],output:'value',output_unit:'price'}],
   content_sha256:'sha256:2da646698419ba1761e3b09c61b6a8023fa61d6a9a948444b5c937624c744d86'};
  const graph={graph:{nodes:[
   {type:'call',id:'reading',function:key,arguments:['close']},
   {type:'step',id:'average',op:'rolling_mean',input:'reading',period:2},
   {type:'step',id:'above',op:'greater_than_series',input:'reading',other:'average'},
  ],result_steps:['above']},signal_step:'above',target_if_true:1,target_if_false:0,missing:'hold'};
  const primary={instrument:'BTC-USDT',timeframe_ms:60000,start_ms:0,end_ms:120*60000,
   artifact_id:'sha256:'+'a'.repeat(64)};
  const backtest={dataset_artifact_id:primary.artifact_id,instrument:primary.instrument,
   timeframe_ms:primary.timeframe_ms,start_ms:primary.start_ms,end_ms:primary.end_ms,
   graph,snapshot,costs:{maker_fee_bps:2,taker_fee_bps:5,slippage_bps:2,observed_funding:false},seed:7};
  good.recipe=good.action==='named_graph_backtest'?backtest:good.action==='named_graph_grid'?
   {template:backtest,variants:[{id:'period3',overrides:[{step_id:'average',parameter:{kind:'period',value:3}}]}]}:
   {primary,secondary:{...primary,instrument:'ETH-USDT',artifact_id:'sha256:'+'b'.repeat(64)},
    primary_graph:graph,secondary_graph:graph,snapshot,
    primary_weights:{on_true_bps:4000,on_false_bps:0},secondary_weights:{on_true_bps:3000,on_false_bps:0},
    rules:{primary_lot_size:'0.001',secondary_lot_size:'0.001',min_notional_quote:'1'},
    costs:{maker_fee_bps:0,taker_fee_bps:5,slippage_bps:2,funding_mode:'zero_assumption'}};
 }
 if(tool==='research'&&good.action==='portfolio_backtest'){
  good.primary={instrument:'BTC-USDT',timeframe_ms:60000,start_ms:0,end_ms:7200000,
   artifact_id:'sha256:'+'a'.repeat(64)};
  good.secondary={...good.primary,instrument:'ETH-USDT',artifact_id:'sha256:'+'b'.repeat(64)};
  const predicate={version:'okx.graph-signal/v1',graph:{version:'okx.market.composition/v1',
   steps:[{id:'above',op:'greater_than',input:'close',threshold:0}],result_steps:['above']},
   signal_step:'above',target_if_true:1,target_if_false:0,missing:'hold'};
  good.primary_graph=predicate;good.secondary_graph=predicate;
  good.primary_weights={on_true_bps:4000,on_false_bps:0};
  good.secondary_weights={on_true_bps:3000,on_false_bps:0};
  good.rules={primary_lot_size:'0.001',secondary_lot_size:'0.001',min_notional_quote:'1'};
  good.costs={maker_fee_bps:0,taker_fee_bps:5,slippage_bps:2,funding_mode:'zero_assumption'};
  good.data_mode='counterfactual';
 }
 if(tool==='research'&&good.action==='joint_gate_portfolio_backtest'){
  good.primary={instrument:'BTC-USDT',timeframe_ms:60000,start_ms:0,end_ms:120*60000,
   artifact_id:'sha256:'+'a'.repeat(64)};
  good.secondary={...good.primary,instrument:'ETH-USDT',artifact_id:'sha256:'+'b'.repeat(64)};
  const predicate={version:'okx.graph-signal/v1',graph:{version:'okx.market.composition/v1',
   steps:[{id:'above',op:'greater_than',input:'close',threshold:0}],result_steps:['above']},
   signal_step:'above',target_if_true:1,target_if_false:0,missing:'hold'};
  good.primary_graph=predicate;good.secondary_graph=predicate;
  good.gate='and';
  good.targets={on_true:{primary_bps:6000,secondary_bps:4000},
   on_false:{primary_bps:2500,secondary_bps:2500}};
  good.rules={primary_lot_size:'0.001',secondary_lot_size:'0.001',min_notional_quote:'1'};
  good.costs={maker_fee_bps:0,taker_fee_bps:5,slippage_bps:2,funding_mode:'zero_assumption'};
  good.data_mode='counterfactual';
 }
 if(tool==='research'&&good.action==='graph_grid_cost_stress'){
  good.source={job_id:'a'.repeat(64),result_id:'sha256:'+'b'.repeat(64)};
  good.scenarios=[{id:'fee_up',taker_fee_delta_bps:10,slippage_delta_bps:0}];
 }
 if(tool==='research'&&['graph_grid_proof','graph_grid_oos_cost_stress'].includes(good.action)){
  good.source={job_id:'a'.repeat(64),result_id:'sha256:'+'b'.repeat(64)};
 }
 if(tool==='research'&&good.action==='graph_grid_oos_temporal_attribution'){
  good.source={job_id:'a'.repeat(64),result_id:'sha256:'+'b'.repeat(64)};
 }
 if(tool==='research'&&good.action==='graph_grid_oos_multi_period_robustness'){
  good.sources=[
   {job_id:'a'.repeat(64),result_id:'sha256:'+'b'.repeat(64)},
   {job_id:'c'.repeat(64),result_id:'sha256:'+'d'.repeat(64)},
  ];
 }
 if(tool==='research'&&good.action==='graph_grid_anchor_transfer'){
  good.anchor={job_id:'a'.repeat(64),result_id:'sha256:'+'b'.repeat(64)};
  good.targets=[{job_id:'c'.repeat(64),result_id:'sha256:'+'d'.repeat(64)}];
 }
 if(tool==='research'&&good.action==='portfolio_anchor_transfer'){
  good.anchor={job_id:'a'.repeat(64),result_id:'sha256:'+'b'.repeat(64)};
  const pair=(begin:number,end:number,primaryId:string,secondaryId:string)=>{
   const primary={instrument:'BTC-USDT',timeframe_ms:60000,start_ms:begin*60000,
    end_ms:end*60000,artifact_id:'sha256:'+primaryId.repeat(64)};
   return {primary,secondary:{...primary,instrument:'ETH-USDT',
    artifact_id:'sha256:'+secondaryId.repeat(64)}};
  };
  good.targets=[pair(320,440,'c','d'),pair(560,680,'e','f')];
 }
 if(tool==='research'&&good.action==='compare_results')good.results=[
  {job_id:'a'.repeat(64),result_id:'sha256:'+'a'.repeat(64)},
  {job_id:'b'.repeat(64),result_id:'sha256:'+'b'.repeat(64)},
 ];
 if(tool==='research'&&good.action==='economics')good.cases=[{instrument:'BTC-USDT',product:'spot',side:'long',quantity:'2',entry_price:'100',exit_price:'110',fees:{currency:'USDT',amount:'0'},funding:{currency:'USDT',amount:'0'}}];
 if(tool==='portfolio'&&good.action==='scenario')good.correlations=[];
 if(tool==='trade'&&['execute','preview'].includes(good.action))good.protection={stop_distance_bps:50};
 if(tool==='diagnostics'&&good.action==='explain')good.reference='intent_fixture';
 if(good.order)good.order.type='fok';
 fail(validTool(tool,good),`positive ${tool}.${good.action} ${JSON.stringify(good).slice(0,450)}`);
 const badExtra={...good,raw_rpc:'forbidden'},badRequired={...good};delete badRequired.action;
 const badType={...good,action:12};
 for(const bad of [badExtra,badRequired,badType])fail(!validTool(tool,bad),`negative ${tool}.${good.action}`);
 const negative=[badExtra,badRequired,badType];
 if(tool==='research'&&good.action===MULTIVARIATE_STUDY_ACTION){
  const badStudy=(update:(study:any)=>void)=>{const bad=JSON.parse(JSON.stringify(good));update(bad.study);return bad;};
  negative.push(badStudy(study=>{study.ports[1].name=study.ports[0].name;}));
  negative.push(badStudy(study=>{study.ports[0].dataset.end_ms+=1;}));
  negative.push(badStudy(study=>{study.ports[0].dataset.instrument='BTC-BTC-SWAP';}));
  negative.push(badStudy(study=>{study.graph.steps[0].op='forward_return_label';}));
  negative.push(badStudy(study=>{study.ports[0].graph.result_steps=['ret','other'];}));
  negative.push(badStudy(study=>{study.ports[0].target_owner='engine';}));
  negative.push({...good,data_mode:'historical_observed'});
  fail(isExecutionMutation('research',good.action),'multivariate study uses durable Research job admission');
  for(const bad of negative)fail(!validTool(tool,bad),'multivariate study rejects invalid source or graph');
 }
 if(tool==='research'&&good.action===HYPOTHESIS_STUDY_ACTION){
  const badStudy=(update:(study:any)=>void)=>{const bad=JSON.parse(JSON.stringify(good));update(bad.study);return bad;};
  negative.push(badStudy(study=>{study.outcome.train_end_closed_ms=1;}));
  negative.push(badStudy(study=>{study.outcome.train_end_closed_ms=120000;}));
  negative.push(badStudy(study=>{study.outcome.horizon_bars=0;}));
  negative.push(badStudy(study=>{study.outcome_dataset.end_ms+=60000;}));
  negative.push(badStudy(study=>{study.condition.graph.steps[0].op='forward_return_label';}));
  negative.push(badStudy(study=>{study.outcome.outcome={kind:'first_level_crossing',direction:'down',threshold_bps:10000};}));
  negative.push(badStudy(study=>{study.condition.conditions=[true];}));
  negative.push({...good,data_mode:'historical_observed'});
  fail(isExecutionMutation('research',good.action),'hypothesis study is a durable Research mutation');
  for(const bad of negative)fail(!validTool(tool,bad),'hypothesis rejects invalid split, source or graph');
 }
 if(tool==='research'&&good.action===HYPOTHESIS_FAMILY_ACTION){
  const badStudy=(update:(study:any)=>void)=>{const bad=JSON.parse(JSON.stringify(good));update(bad.study);return bad;};
  negative.push(badStudy(study=>{study.members.pop();}));
  negative.push(badStudy(study=>{study.members[1].id=study.members[0].id;}));
  negative.push(badStudy(study=>{study.members[1].condition=study.members[0].condition;}));
  negative.push(badStudy(study=>{study.members[1].condition.dataset.end_ms+=60000;}));
  negative.push(badStudy(study=>{study.members[1].condition.graph.steps[0].op='forward_return_label';}));
  negative.push(badStudy(study=>{study.members[1].result_id='sha256:'+'a'.repeat(64);}));
  negative.push({...good,data_mode:'historical_observed'});
  fail(isExecutionMutation('research',good.action),'family is a durable Research mutation');
  for(const bad of negative)fail(!validTool(tool,bad),'family rejects incomplete or invalid roster');
 }
 if(tool==='research'&&['named_graph_backtest','named_graph_grid','named_portfolio_backtest'].includes(good.action)){
  const badRecipe=(update:(recipe:any)=>void)=>{const bad=JSON.parse(JSON.stringify(good));update(bad.recipe);return bad;};
  negative.push(badRecipe(recipe=>{recipe.engine='forbidden';}));
  if(good.action==='named_graph_grid'){
   negative.push(badRecipe(recipe=>{recipe.variants[0].overrides[0].step_id='reading';}));
   negative.push(badRecipe(recipe=>{recipe.variants.push({...recipe.variants[0],id:'duplicate'});}));
  }else if(good.action==='named_portfolio_backtest'){
   negative.push(badRecipe(recipe=>{recipe.secondary.instrument='ETH-USDC';}));
   negative.push(badRecipe(recipe=>{recipe.secondary.artifact_id=recipe.primary.artifact_id;}));
   negative.push(badRecipe(recipe=>{recipe.primary_graph.missing='flat';}));
   negative.push(badRecipe(recipe=>{recipe.primary_weights.on_true_bps=8000;}));
  }else{
   negative.push(badRecipe(recipe=>{recipe.costs.observed_funding=true;}));
   negative.push(badRecipe(recipe=>{recipe.end_ms+=1;}));
   negative.push(badRecipe(recipe=>{recipe.snapshot.content_sha256='wrong';}));
  }
  fail(isExecutionMutation('research',good.action),'named historical submit must use job mutation reconciliation');
  for(const bad of negative)fail(!validTool(tool,bad),`named historical rejection ${good.action}`);
 }
 if(tool==='research'&&good.action===BASKET_BACKTEST_ACTION){
  const badStudy=(update:(study:any)=>void)=>{const bad=JSON.parse(JSON.stringify(good));update(bad.study);return bad;};
  negative.push(badStudy(study=>{study.capital.amount='0';}));
  negative.push(badStudy(study=>{study.capital.amount='1.'+'0'.repeat(28);}));
  negative.push(badStudy(study=>{study.capital.currency='USD';}));
  negative.push(badStudy(study=>{study.assets[1].dataset.instrument=study.assets[0].dataset.instrument;}));
  negative.push(badStudy(study=>{study.assets[1].dataset.artifact_id=study.assets[0].dataset.artifact_id;}));
  negative.push(badStudy(study=>{study.assets[1].dataset.end_ms+=60000;}));
  negative.push(badStudy(study=>{study.assets[1].dataset.instrument='ETH-USDT-SWAP';}));
  negative.push(badStudy(study=>{study.assets[1].weights.on_false_bps=5000;}));
  negative.push(badStudy(study=>{study.assets[1].graph.steps[0].op='forward_return_label';}));
  negative.push(badStudy(study=>{study.assets[1].graph.result_steps=['ret','event'];}));
  negative.push(badStudy(study=>{study.assets[1].lot_size='0';}));
  negative.push(badStudy(study=>{study.costs.funding_mode='observed';}));
  negative.push(badStudy(study=>{study.costs.maker_fee_bps=1;}));
  negative.push(badStudy(study=>{study.train_end_closed_ms=60000;}));
  negative.push(badStudy(study=>{study.assets[0].leverage=2;}));
  negative.push({...good,data_mode:'historical_observed'});
  fail(isExecutionMutation('research',good.action),'basket uses ordinary durable Research jobs');
  for(const bad of negative)fail(!validTool(tool,bad),'basket rejects incompatible or unsafe inputs');
 }
 if(tool==='research'&&good.action===LINEAR_BACKTEST_ACTION){
  const badStudy=(update:(study:any)=>void)=>{const bad=JSON.parse(JSON.stringify(good));update(bad.study);return bad;};
  negative.push(badStudy(study=>{study.capital.amount='0';}));
  negative.push(badStudy(study=>{study.capital.currency='USD';}));
  negative.push(badStudy(study=>{study.legs[1].instrument=study.legs[0].instrument;}));
  negative.push(badStudy(study=>{study.legs[1].experiment_artifact=study.legs[0].experiment_artifact;}));
  negative.push(badStudy(study=>{study.legs[0].instrument='BTC-USDT';}));
  negative.push(badStudy(study=>{study.legs[0].on_true_contracts='-0';}));
  negative.push(badStudy(study=>{study.legs[0].on_true_contracts='1e3';}));
  negative.push(badStudy(study=>{study.legs[0].on_false_contracts='1.'+'0'.repeat(28);}));
  negative.push(badStudy(study=>{study.legs[0].contract_lot='0';}));
  negative.push(badStudy(study=>{study.legs[0].maintenance_margin_bps=3000;}));
  negative.push(badStudy(study=>{study.end_ms+=1;}));
  negative.push(badStudy(study=>{study.train_end_closed_ms=60000;}));
  negative.push(badStudy(study=>{study.legs[0].graph.steps[0].op='forward_return_label';}));
  negative.push(badStudy(study=>{study.costs.funding_mode='zero_assumption';}));
  negative.push(badStudy(study=>{study.costs.maker_fee_bps=1;}));
  negative.push(badStudy(study=>{study.legs[0].leverage=2;}));
  negative.push({...good,data_mode:'historical_observed'});
  fail(isExecutionMutation('research',good.action),'linear uses ordinary durable Research jobs');
  for(const bad of negative)fail(!validTool(tool,bad),'linear rejects incompatible inputs');
 }
 if(tool==='research'&&good.action===MIXED_BACKTEST_ACTION){
  const badStudy=(update:(study:any)=>void)=>{const bad=JSON.parse(JSON.stringify(good));update(bad.study);return bad;};
  negative.push(badStudy(study=>{study.spot_legs=[];}));
  negative.push(badStudy(study=>{study.spot_legs.push(study.spot_legs[0]);}));
  negative.push(badStudy(study=>{study.spot_legs[0].dataset.end_ms+=60000;}));
  negative.push(badStudy(study=>{study.spot_legs[0].dataset.instrument='BTC-USD';}));
  negative.push(badStudy(study=>{study.spot_legs[0].dataset.artifact_id=study.linear.legs[0].experiment_artifact;}));
  negative.push(badStudy(study=>{study.spot_legs[0].on_true_base='-1';}));
  negative.push(badStudy(study=>{study.spot_legs[0].base_lot='0';}));
  negative.push(badStudy(study=>{study.spot_legs[0].graph.steps[0].op='forward_return_label';}));
  negative.push(badStudy(study=>{study.linear.legs[0].maintenance_margin_bps=3000;}));
  negative.push(badStudy(study=>{study.linear.costs.funding_mode='zero_assumption';}));
  negative.push({...good,data_mode:'historical_observed'});
  fail(isExecutionMutation('research',good.action),'mixed uses ordinary durable Research jobs');
  for(const bad of negative)fail(!validTool(tool,bad),'mixed rejects incompatible inputs');
 }
 if(tool==='research'&&good.action===DATED_SOURCE_ACTION){
  negative.push({...good,operation:{kind:'reference',instrument:'BTC-USDT-SWAP'}});
  negative.push({...good,operation:{kind:'reference',instrument:'BTC-USD_UM_XPERP-310404'}});
  negative.push({...good,operation:{kind:'reference',instrument:'BTC-USDT_UM-261225'}});
  negative.push({...good,operation:{kind:'delivery',reference_capture_artifact:'missing'}});
  negative.push({...good,operation:{kind:'reference',instrument:'BTC-USDT-270326',raw_body:[]}});
  negative.push({...good,operation:{kind:'dataset',reference_capture_artifact:'sha256:'+'a'.repeat(64),timeframe_ms:60000,start_ms:60000,end_ms:60001}});
  for(const bad of negative)fail(!validTool(tool,bad),'dated source rejects incompatible inputs');
  fail(validTool(tool,{...good,operation:{kind:'delivery',reference_capture_artifact:'sha256:'+'a'.repeat(64)}}),'dated delivery');
  fail(validTool(tool,{...good,operation:{kind:'dataset',reference_capture_artifact:'sha256:'+'a'.repeat(64),timeframe_ms:60000,start_ms:60000,end_ms:120000}}),'dated dataset');
 }
 if(tool==='research'&&good.action===DATED_BACKTEST_ACTION){
  const badStudy=(update:(study:any)=>void)=>{const bad=JSON.parse(JSON.stringify(good));update(bad.study);return bad;};
  negative.push(badStudy(study=>{study.dated_legs=[];}));
  negative.push(badStudy(study=>{study.dated_legs.push(study.dated_legs[0]);}));
  negative.push(badStudy(study=>{study.dated_legs[0].instrument='BTC-USDT-SWAP';}));
  negative.push(badStudy(study=>{study.dated_legs[0].dataset_artifact=study.swap_legs[0].experiment_artifact;}));
  negative.push(badStudy(study=>{study.dated_legs[0].end_ms+=60000;}));
  negative.push(badStudy(study=>{study.dated_legs[0].maintenance_margin_bps=3000;}));
  negative.push(badStudy(study=>{study.dated_legs[0].settlement_fee_bps=10001;}));
  negative.push(badStudy(study=>{study.dated_legs[0].graph.steps[0].op='forward_return_label';}));
  negative.push(badStudy(study=>{study.costs.funding_mode='zero_assumption';}));
  negative.push({...good,data_mode:'historical_observed'});
  for(const bad of negative)fail(!validTool(tool,bad),'dated backtest rejects incompatible inputs');
  const usd=badStudy(study=>{
   study.capital.currency='USD';study.dated_legs[0].instrument='BTC-USD_UM-261225';
   study.swap_legs=[];study.spot_legs=[];study.costs.funding_mode='zero_assumption';
  });
  fail(validTool(tool,usd),'real USD_UM dated instrument admits exact USD cash');
  fail(!validTool(tool,{...usd,study:{...usd.study,capital:{...usd.study.capital,currency:'USDT'}}}),
   'USD_UM never aliases USDT cash');
 }
 payloadFixtures.push({tool,action:good.action,positive:good,negative});
 if(tool==='research'&&good.action===HYPOTHESIS_STUDY_ACTION){
  const {dataset,graph}=good.study.condition;
  const positive={...good,idempotency_key:'hypothesis_multi_fixture',study:{...good.study,
   condition:{kind:'multivariate',study:{version:'okx.research.multivariate/v1',decision_timeframe_ms:60000,
    decision_start_ms:0,decision_end_ms:60*60000,
    ports:[{name:'btc',dataset,graph,join:{kind:'exact_closed'}},
     {name:'eth',dataset:good.study.outcome_dataset,graph,join:{kind:'exact_closed'}}],
    graph:{version:graph.version,steps:[{id:'event',op:'and',input:'btc',other:'eth'}],result_steps:['event']}}}}};
  const wrong=(update:(study:any)=>void)=>{const bad=JSON.parse(JSON.stringify(positive));update(bad.study.condition.study);return bad;};
  const bad=[{...positive,raw_rpc:'forbidden'},wrong(study=>{study.ports[1].name='btc';}),
   wrong(study=>{study.decision_end_ms+=60000;}),wrong(study=>{study.graph.result_steps=['event','other'];}),
   wrong(study=>{study.ports[0].graph.steps[0].op='forward_return_label';})];
  fail(validTool(tool,positive),'multivariate causal hypothesis is strict');
  for(const invalid of bad)fail(!validTool(tool,invalid),'multivariate hypothesis negative');
  payloadFixtures.push({tool,action:HYPOTHESIS_STUDY_ACTION+'_multivariate',positive,negative:bad});
 }
}
// MCP can explain common malformed nested Research inputs without leaking
// caller-controlled values or unrecognized property names into its response.
const graphGridDiagnosticFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid')!.positive;
const costDiagnosticFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid_cost_stress')!.positive;
const diagnosticCases:[any,{reason_code:string;field_path:string;expected:string;next_action:string}][]=[
 [{...costDiagnosticFixture,scenarios:undefined},
  {reason_code:'INVALID_FIELD_TYPE',field_path:'scenarios',expected:'array matching declared item constraints',next_action:'correct_field_type'}],
 [{...costDiagnosticFixture,source:{...costDiagnosticFixture.source,job_id:'BAD'}},
  {reason_code:'INVALID_FIELD_VALUE',field_path:'source.job_id',expected:'64 lowercase hex chars',next_action:'respect_field_constraints'}],
 [{...costDiagnosticFixture,source:{...costDiagnosticFixture.source,client_token:'secret-value'}},
  {reason_code:'UNRECOGNIZED_FIELD',field_path:'source',expected:'declared fields only',next_action:'remove_unrecognized_field'}],
 [{...graphGridDiagnosticFixture,graph_signal:'secret-value'},
  {reason_code:'INVALID_FIELD_TYPE',field_path:'graph_signal',expected:'object with declared fields',next_action:'correct_field_type'}],
 [{...graphGridDiagnosticFixture,graph_signal:{...graphGridDiagnosticFixture.graph_signal,
   graph:{...graphGridDiagnosticFixture.graph_signal.graph,steps:[
    {...graphGridDiagnosticFixture.graph_signal.graph.steps[0],period:'secret-value'},
    ...graphGridDiagnosticFixture.graph_signal.graph.steps.slice(1)]}}},
  {reason_code:'INVALID_FIELD_TYPE',field_path:'graph_signal.graph.steps[0].period',expected:'integer in [1, 1000]',next_action:'correct_field_type'}],
 [{action:'secret-value'},
  {reason_code:'UNSUPPORTED_ACTION',field_path:'action',expected:'declared tool action',next_action:'use_declared_action'}],
];
for(const [invalid,want]of diagnosticCases){
 fail(!validTool('research',invalid),'Research diagnostic fixture is rejected');
 const actual=invalidToolDiagnostic('research',invalid);
 fail(JSON.stringify(actual)===JSON.stringify(want),
  `Research diagnostic is schema-owned and precise: ${JSON.stringify(actual)} versus ${JSON.stringify(want)}`);
 fail(JSON.stringify(actual).length<=320,'Research diagnostic has bounded response footprint');
 fail(!JSON.stringify(actual).includes('secret-value'),'Research diagnostic never echoes input values');
}
fail(invalidToolDiagnostic('research',graphGridDiagnosticFixture)===null,
 'Research diagnostic never flags a valid native payload');
fail(invalidToolDiagnostic('research',{action:'graph_grid',client_token:'secret-value'})?.field_path==='idempotency_key',
 'Missing required fields take precedence over unknown caller-controlled keys');
const missingScenario={...costDiagnosticFixture};delete missingScenario.scenarios;
fail(invalidToolDiagnostic('research',missingScenario)?.field_path==='scenarios',
 'Research diagnostics identify a required array omitted by the caller');
const resultFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='result')!.positive;
const invalidView=invalidToolDiagnostic('research',{...resultFixture,view:'SECRET'});
fail(invalidView?.reason_code==='INVALID_FIELD_VALUE'&&invalidView.field_path==='view'&&
 invalidView.next_action==='choose_allowed_value'&&
 JSON.stringify(invalidView.allowed)===JSON.stringify(['summary','trades','equity','variants','export']),
 'Small schema-owned enum provides actionable finite allowed values');
const shortScenarios=invalidToolDiagnostic('research',{...costDiagnosticFixture,scenarios:[]});
fail(shortScenarios?.reason_code==='INVALID_FIELD_VALUE'&&
 shortScenarios.field_path==='scenarios'&&shortScenarios.expected==='array length 1..4'&&
 shortScenarios.next_action==='respect_field_constraints',
 'Bounded array cardinality failure reports exact schema-owned limits');
for(const name of ['constructor','toString','__proto__']){
 fail(!validTool(name,{})&&invalidToolDiagnostic(name,{})===null,
  `Inherited tool-registry name ${name} never resolves to a public schema`);
 // JSON.parse creates literal own keys; object literals treat __proto__ as a
 // prototype setter and cannot exercise this user-controlled wire boundary.
 for(const action of ['capabilities','graph_grid_cost_stress']){
  const value=action==='capabilities'?JSON.parse('{"action":"capabilities"}'):
   JSON.parse(JSON.stringify(costDiagnosticFixture));
  const nested=action==='capabilities'?value:value.source;
  Object.defineProperty(nested,name,{value:'PRIVATE_ACCESS_TOKEN_SHOULD_NOT_APPEAR',
   enumerable:true,configurable:true});
  fail(!validTool('research',value),`Prototype-name own key ${name} is never admitted`);
  const explanation=invalidToolDiagnostic('research',value);
  fail(explanation?.reason_code==='UNRECOGNIZED_FIELD'&&
   explanation?.field_path===(action==='capabilities'?'$':'source'),
   `Prototype-name own key ${name} fails with bounded schema-owned diagnostic`);
  fail(!JSON.stringify(explanation).includes('PRIVATE_ACCESS_TOKEN_SHOULD_NOT_APPEAR'),
   `Prototype-name own key ${name} cannot echo secrets`);
 }
}
for(const fixture of payloadFixtures)for(const invalid of fixture.negative){
 const explanation=invalidToolDiagnostic(fixture.tool,invalid);
 fail(!!explanation&&JSON.stringify(explanation).length<=320,
  `Every ${fixture.tool}.${fixture.action} schema rejection receives a bounded diagnostic`);
}
// A deterministic negative corpus spans nested shapes, union alternatives,
// unexpected names, and malformed patterns. A caller's secrets, property
// names, and raw schema regexes must never become diagnostic text.
const secret='PRIVATE_ACCESS_TOKEN_SHOULD_NOT_APPEAR';
const diagnosticAdversaries=[
 {...graphGridDiagnosticFixture,graph_signal:{...graphGridDiagnosticFixture.graph_signal,
  graph:{...graphGridDiagnosticFixture.graph_signal.graph,steps:[
   {...graphGridDiagnosticFixture.graph_signal.graph.steps[0],op:secret},
   ...graphGridDiagnosticFixture.graph_signal.graph.steps.slice(1)]}}},
 {...graphGridDiagnosticFixture,input:{kind:'pinned_dataset',artifact_id:secret}},
 {...graphGridDiagnosticFixture,input:{kind:secret,artifact_id:'sha256:'+'a'.repeat(64)}},
 {...graphGridDiagnosticFixture,input:{kind:'pinned_dataset',artifact_id:'sha256:'+'a'.repeat(64),
  [secret]:'bad'}},
 {...graphGridDiagnosticFixture,graph_signal:{...graphGridDiagnosticFixture.graph_signal,
  graph:{...graphGridDiagnosticFixture.graph_signal.graph,[secret]:1}}},
 {...costDiagnosticFixture,scenarios:[{...costDiagnosticFixture.scenarios[0],
  taker_fee_delta_bps:secret}]},
 {...costDiagnosticFixture,scenarios:[{...costDiagnosticFixture.scenarios[0],
  [secret]:secret}]},
 {...costDiagnosticFixture,source:{job_id:secret,result_id:secret}},
 {...costDiagnosticFixture,[secret]:secret},
 {...costDiagnosticFixture,source:{...costDiagnosticFixture.source,[secret]:secret}},
 {...costDiagnosticFixture,scenarios:[]},
 {...costDiagnosticFixture,scenarios:new Array(9).fill(costDiagnosticFixture.scenarios[0])},
 {action:'retention',operation:{type:'inspect',job_id:secret}},
 {action:'retention',operation:{type:secret}},
 {action:secret},
 null,[],true,123,
];
for(const invalid of diagnosticAdversaries){
 fail(!validTool('research',invalid),'Diagnostic adversary must be invalid');
 const explanation=invalidToolDiagnostic('research',invalid);
 fail(!!explanation,'Diagnostic must never throw or omit the invalid-request fallback');
 const encoded=JSON.stringify(explanation);
 fail(encoded.length<=320&&!encoded.includes(secret)&&
  !encoded.includes('^sha256')&&!encoded.includes('\\d')&&!encoded.includes('(?'),
  'Diagnostic has bounded, schema-owned path and expectation without leaked values or raw patterns');
}
const economic=payloadFixtures.find(x=>x.tool==='research'&&x.action==='economics')!.positive;
const pinDatasetFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='pin_dataset')!;
const pinDataset=pinDatasetFixture.positive;
// Source transforms are optional explicit, versioned Research inputs. They
// do not create another action or widen native range and bar limits.
const aggregationCase=JSON.parse(JSON.stringify(payloadFixtures.find(x=>
 x.tool==='research'&&x.action===MULTIVARIATE_STUDY_ACTION)!.positive));
aggregationCase.study.decision_timeframe_ms=180000;
for(const port of aggregationCase.study.ports)port.aggregation={
 version:'okx.research.closed-ohlcv/v1',timeframe_ms:180000};
fail(validTool('research',aggregationCase),'complete closed OHLCV aggregation accepted');
const multiProduct=JSON.parse(JSON.stringify(aggregationCase));
multiProduct.study.ports[1].dataset.instrument='ETH-USDT-SWAP';
multiProduct.study.ports[2].dataset.instrument='BTC-USD_UM-261225';
fail(validTool('research',multiProduct),'verified source descriptors support all three analytical products');
for(const symbol of ['BTC-BTC-SWAP','USD-USD_UM-261225','BTC-USD_UM_XPERP-310404']){
 const bad=JSON.parse(JSON.stringify(multiProduct));
 bad.study.ports[2].dataset.instrument=symbol;
 fail(!validTool('research',bad),'malformed analytical product rejected');
}
const derivativeHypothesis=JSON.parse(JSON.stringify(payloadFixtures.find(x=>
 x.tool==='research'&&x.action===HYPOTHESIS_STUDY_ACTION)!.positive));
derivativeHypothesis.study.condition.dataset.instrument='BTC-USDT-SWAP';
derivativeHypothesis.study.outcome_dataset.instrument='BTC-USD_UM-261225';
fail(validTool('research',derivativeHypothesis),'hypothesis supports independent derivative sources');
for(const action of [HYPOTHESIS_STUDY_ACTION,HYPOTHESIS_FAMILY_ACTION]){
 const base=payloadFixtures.find(x=>x.tool==='research'&&x.action===action)!.positive;
 for(const count of [2,3,4]){
  const candidate=structuredClone(base);
  candidate.study.outcome.holdout_periods=count;
  fail(validTool('research',candidate),'frozen holdout period count admitted');
  candidate.study.outcome.horizon_bars=15;
  fail(!validTool('research',candidate),'period without full horizon refused');
 }
 for(const count of [0,1,5,2.5,null,'3']){
  const candidate=structuredClone(base);
  candidate.study.outcome.holdout_periods=count;
  fail(!validTool('research',candidate),'invalid period count refused');
 }
 const effect=structuredClone(base);
 effect.study.outcome.minimum_effect_bps=25;
 fail(validTool('research',effect),'frozen practical effect admitted');
 effect.study.outcome.outcome={kind:'first_level_crossing',direction:'up',threshold_bps:25};
 effect.study.outcome.minimum_effect_bps=10001;
 fail(!validTool('research',effect),'probability contrast cannot exceed one');
 for(const bps of [0,-1,1.5,null,'25',4294967296]){
  const candidate=structuredClone(base);
  candidate.study.outcome.minimum_effect_bps=bps;
  fail(!validTool('research',candidate),'invalid practical threshold refused');
 }
}
for(const [version,tf,start] of [
 ['okx.research.closed-ohlcv/v2',180000,0],
 ['okx.research.closed-ohlcv/v1',60000,0],
 ['okx.research.closed-ohlcv/v1',180000,60000],
] as const){
 const invalid=JSON.parse(JSON.stringify(aggregationCase));
 invalid.study.ports[0].aggregation={version,timeframe_ms:tf};
 invalid.study.ports[0].dataset.start_ms=start;
 fail(!validTool('research',invalid),'unsupported or partial aggregation rejected');
}
const horizonFamily=structuredClone(payloadFixtures.find(x=>x.tool==='research'&&x.action===HYPOTHESIS_FAMILY_ACTION)!.positive);
horizonFamily.study.members[1].condition=structuredClone(horizonFamily.study.members[0].condition);
horizonFamily.study.members[1].horizon_bars=4;
fail(validTool('research',horizonFamily),'same causal condition at distinct frozen horizons admitted');
for(const horizon of [0,2,30,1001,null,2.5]){
 const invalid=structuredClone(horizonFamily);
 invalid.study.members[1].horizon_bars=horizon;
 fail(!validTool('research',invalid),'duplicate or invalid effective horizon refused');
}
const capabilitySections=['overview','pin_dataset','dated_source','named_historical','retention','strategy_ids','graph_backtest',
 'graph_grid','graph_grid_proof','graph_grid_cost_stress','graph_grid_oos_cost_stress',
 'graph_grid_oos_temporal_attribution','graph_grid_oos_multi_period_robustness',
 'graph_grid_anchor_transfer','compare_results','event_study','multivariate_study','hypothesis_study','hypothesis_family','basket_backtest','linear_backtest','mixed_backtest','dated_backtest','joint_analysis','joint_graph_study',
 'portfolio_backtest','joint_gate_portfolio_backtest','portfolio_anchor_transfer','pair_residual_study',
 'strategy_compositions','strategy_definitions','supported_data_modes',
 'unavailable_data_modes','timeframes_ms','limits','resource_proof',
 'ipc_isolation','result_views','decisions','oos','economics','source_evidence'];
const capabilitiesBranch=ACTION_SCHEMAS.research.find((branch:any)=>
 branch.properties?.action?.const==='capabilities');
fail(new Set(capabilitySections).size===capabilitySections.length&&
 JSON.stringify(capabilitiesBranch?.properties?.section?.enum)===JSON.stringify(capabilitySections),
 'Exact typed on-demand Research sections plus overview, no duplicate or unlisted names');
const deepGraphSections=['graph_grid_proof','graph_grid_cost_stress','graph_grid_oos_cost_stress',
 'graph_grid_oos_temporal_attribution','graph_grid_oos_multi_period_robustness',
 'graph_grid_anchor_transfer'];
for(const section of deepGraphSections){
 fail(ACTION_SCHEMAS.research.some((branch:any)=>branch.properties?.action?.const===section),
  `${section} discovery must describe an executable strict native action`);
 fail(validTool('research',{action:'capabilities',section})&&
  !validTool('research',{action:'capabilities',section,idempotency_key:'frozen123'}),
  `${section} on-demand capability is read-only and cannot accept mutation arguments`);
}
const scopedStudyTools=(PUBLIC_TOOLS as any[]).filter(tool=>tool.name.startsWith('research.'));
const scopedActions=ACTION_SCHEMAS.research.filter(schema=>isScopedResearchAction(schema.properties.action.const))
 .map(schema=>'research.'+schema.properties.action.const);
fail(JSON.stringify(scopedStudyTools.map(tool=>tool.name))===JSON.stringify(scopedActions)&&
 scopedActions.includes('research.'+MULTIVARIATE_STUDY_ACTION)&&scopedActions.includes('research.'+HYPOTHESIS_STUDY_ACTION)&&scopedActions.includes('research.'+HYPOTHESIS_FAMILY_ACTION)&&
 scopedActions.includes('research.'+BASKET_BACKTEST_ACTION)&&scopedActions.includes('research.'+LINEAR_BACKTEST_ACTION)&&scopedActions.includes('research.'+MIXED_BACKTEST_ACTION)&&scopedActions.includes('research.'+DATED_SOURCE_ACTION)&&scopedActions.includes('research.'+DATED_BACKTEST_ACTION)&&
 new Set(scopedActions).size===scopedActions.length,
 'Every scoped Research action is published exactly once');
fail(validTool('research',{action:'capabilities'}),
 'Legacy full Research capabilities remains valid');
for(const section of capabilitySections)fail(
 validTool('research',{action:'capabilities',section}),
 `Named Research capabilities section ${section} accepted`);
for(const bad of [
 {action:'capabilities',section:'all'},
 {action:'capabilities',section:'graph_grid_cost_stress_export'},
 {action:'capabilities',section:'GRAPH_GRID_OOS_COST_STRESS'},
 {action:'capabilities',section:'graph_grid_anchor_transfer/../../finance'},
 {action:'capabilities',section:'../source_evidence'},
 {action:'capabilities',section:12},
 {action:'capabilities',section:null},
 {action:'capabilities',section:'overview',cursor:'not-supported'},
 ])fail(!validTool('research',bad),
 'Research capabilities rejects unknown sections and extra pagination fields');
const retentionId='b'.repeat(64);
for(const type of ['inspect','pin','unpin'] as const){
 const request={action:'retention',operation:{type,job_id:retentionId}};
 fail(validTool('research',request),`P1-E1 typed ${type} accepted`);
 for(const invalid of [
  {...request,operation:{...request.operation,job_id:'B'.repeat(64)}},
  {...request,operation:{...request.operation,job_id:'sha256:'+retentionId}},
  {...request,operation:{...request.operation,job_id:'../research-catalog.sqlite'}},
  {...request,operation:{...request.operation,artifact_id:'sha256:'+retentionId}},
  {...request,operation:{...request.operation,account:'live'}},
  {...request,operation:{...request.operation,now_ms:9999999999999}},
 ])fail(!validTool('research',invalid),`P1-E1 ${type} rejects untrusted identity/provenance`);
}
const collect={action:'retention',operation:{type:'collect',limit:128,dry_run:true}};
for(const request of [collect,
 {action:'retention',operation:{type:'collect',limit:1}},
 {action:'retention',operation:{type:'collect',limit:8,dry_run:false}},
])fail(validTool('research',request),'P1-E1 bounded collect supports dry-run default and explicit execution');
for(const invalid of [
 {...collect,operation:{...collect.operation,limit:0}},
 {...collect,operation:{...collect.operation,limit:129}},
 {...collect,operation:{...collect.operation,limit:1.5}},
 {...collect,operation:{...collect.operation,limit:'16'}},
 {...collect,operation:{...collect.operation,dry_run:'false'}},
 {...collect,operation:{...collect.operation,dry_run:false,files:['../../engine.sqlite']}},
 {...collect,operation:{...collect.operation,dry_run:false,force:true}},
 {...collect,operation:{...collect.operation,dry_run:false,created_before_ms:1}},
 {...collect,operation:{...collect.operation,dry_run:false,job_id:retentionId}},
 {action:'retention',operation:{type:'erase',job_id:retentionId}},
 {action:'retention',operation:null},
 {action:'retention',operation:{type:'inspect'}},
])fail(!validTool('research',invalid),'P1-E1 retention rejects unbounded or destructive input');
fail(isExecutionMutation('research','retention'),
 'P1-E1 retention includes controlled mutations and must use the guarded Research lane');
fail(executionProfilePermitsOperation('research',{type:'research',request:collect}),
 'P1-E1 retention routed to Research owner');
fail(!executionProfilePermitsOperation('research',{type:'trade',request:collect}),
 'P1-E1 retention cannot enter the trading owner');
fail(validTool('research',pinDataset),'Research pin_dataset admits strict confirmed SPOT source window');
fail(validTool('research',{...pinDataset,instrument:'BTC-USDT-SWAP'}),
 'Research pin_dataset admits SWAP candidate; native reference determines linear eligibility');
fail(isExecutionMutation('research','pin_dataset'),
 'pin_dataset creates immutable Research evidence and must not use a read-only execution lane');
for(const [index,bad] of [
 {...pinDataset, instrument:'BTC-USDT-261225'},
 {...pinDataset, instrument:'BTC-BTC-SWAP'},
 {...pinDataset, instrument:'BTC-BTC'},
 {...pinDataset, instrument:'btc-usdt'},
 {...pinDataset, timeframe_ms:120000},
 {...pinDataset, start_ms:1},
 {...pinDataset, end_ms:30*60000+1},
 {...pinDataset, end_ms:29*60000},
 {...pinDataset, end_ms:8193*60000},
 {...pinDataset, start_ms:30*60000},
 {...pinDataset, end_ms:30*60000-60000},
 {...pinDataset, start_ms:60000.5},
 {...pinDataset, idempotency_key:'short'},
 {...pinDataset, bars:[{close:1}]},
 {...pinDataset, account:'live'},
 {...pinDataset, market_source:'arbitrary'},
 {...pinDataset, product:'SWAP'},
 ].entries())fail(!validTool('research',bad),`pin_dataset rejects malformed source input ${index}`);
// Boundaries retain the same acceptance predicate and explain its first
// refusal without echoing any caller values.
for(const count of [30,8192]){
 const request={...pinDataset,end_ms:count*60000};
 fail(validTool('research',request)&&invalidToolDiagnostic('research',request)===null,
  `pin_dataset accepts aligned boundary ${count}`);
}
for(const [request,field,expected] of [
 [{...pinDataset,end_ms:24*60000},'end_ms','30..8192 candles between start_ms and end_ms'],
 [{...pinDataset,end_ms:8193*60000},'end_ms','30..8192 candles between start_ms and end_ms'],
 [{...pinDataset,start_ms:1},'start_ms','aligned to timeframe_ms'],
 [{...pinDataset,end_ms:30*60000+1},'end_ms','aligned to timeframe_ms'],
 [{...pinDataset,instrument:'BTC-BTC'},'instrument','distinct base and quote currencies'],
] as const){
 const issue=invalidToolDiagnostic('research',request);
 fail(!validTool('research',request)&&issue?.field_path===field&&
  issue.expected===expected,`pin_dataset explains refusal at ${field}`);
}
const costStressFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid_cost_stress')!;
const costStress=costStressFixture.positive;
const costStressScenario=costStress.scenarios[0];
const oosCostStressFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid_oos_cost_stress')!;
const oosCostStress=oosCostStressFixture.positive;
const temporalFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid_oos_temporal_attribution')!;
const temporal=temporalFixture.positive;
fail(validTool('research',temporal),'OOS temporal attribution accepts exact completed OOS stress identity');
fail(isExecutionMutation('research','graph_grid_oos_temporal_attribution'),
 'OOS temporal attribution persists an independent asynchronous Research job');
for(const [index,bad] of [
 {...temporal,source:{...temporal.source,job_id:'bad'}},
 {...temporal,source:{...temporal.source,job_id:'A'.repeat(64)}},
 {...temporal,source:{...temporal.source,result_id:'sha256:'+'B'.repeat(64)}},
 {...temporal,source:{...temporal.source,raw_rpc:'forbidden'}},
 {...temporal,idempotency_key:'short'},
 {...temporal,idempotency_key:'invalid key'},
 {...temporal,segment_count:2},
 {...temporal,segments:[0,8]},
 {...temporal,scenarios:[{id:'chosen_after_oos',taker_fee_delta_bps:5,slippage_delta_bps:0}]},
 {...temporal,variants:[]},
 {...temporal,costs:{taker_fee_bps:0}},
 {...temporal,graph_signal:{}},
 {...temporal,selected_variant_id:'chosen_after_holdout'},
].entries()){
 fail(!validTool('research',bad),`OOS attribution forbids mutable split/selection/cost/source ${index}`);
 temporalFixture.negative.push(bad);
}
const multiOosFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid_oos_multi_period_robustness')!;
const multiOos=multiOosFixture.positive;
fail(validTool('research',multiOos),'multi-period OOS robustness accepts immutable temporal source references');
fail(isExecutionMutation('research','graph_grid_oos_multi_period_robustness'),
 'multi-period robustness persists a separate asynchronous Research job');
const eightSources=Array.from({length:8},(_,i)=>({
 job_id:String(i).repeat(64),result_id:'sha256:'+String(i).repeat(64),
}));
fail(validTool('research',{...multiOos,sources:eightSources}),
 'multi-period OOS accepts eight independent immutable source refs');
for(const [index,bad] of [
 {...multiOos,sources:[]},
 {...multiOos,sources:multiOos.sources.slice(0,1)},
 {...multiOos,sources:[...eightSources,eightSources[0]]},
 {...multiOos,sources:[multiOos.sources[0],multiOos.sources[0]]},
 {...multiOos,sources:[multiOos.sources[0],{...multiOos.sources[1],job_id:multiOos.sources[0].job_id}]},
 {...multiOos,sources:[multiOos.sources[0],{...multiOos.sources[1],result_id:multiOos.sources[0].result_id}]},
 {...multiOos,sources:[{...multiOos.sources[0],job_id:'bad'},multiOos.sources[1]]},
 {...multiOos,sources:[{...multiOos.sources[0],job_id:'A'.repeat(64)},multiOos.sources[1]]},
 {...multiOos,sources:[{...multiOos.sources[0],result_id:'sha256:'+'B'.repeat(64)},multiOos.sources[1]]},
 {...multiOos,sources:[{...multiOos.sources[0],raw_rpc:'forbidden'},multiOos.sources[1]]},
 {...multiOos,idempotency_key:'short'},
 {...multiOos,idempotency_key:'invalid key'},
 {...multiOos,weights:[0.5,0.5]},
 {...multiOos,segments:[0,20]},
 {...multiOos,variants:[]},
 {...multiOos,scenarios:[{id:'retuned'}]},
 {...multiOos,selected_variant_id:'oos_best'},
 {...multiOos,costs:{taker_fee_bps:0}},
 {...multiOos,data_mode:'historical_observed'},
 {...multiOos,account:'private'},
].entries()){
 fail(!validTool('research',bad),`multi-period OOS rejects duplicated/malformed source and retrospective controls ${index}`);
 multiOosFixture.negative.push(bad);
}
const transferFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid_anchor_transfer')!;
const transfer=transferFixture.positive;
fail(validTool('research',transfer),'anchor transfer accepts only a frozen train source and pinned targets');
fail(isExecutionMutation('research','graph_grid_anchor_transfer'),
 'anchor transfer is asynchronous Research work, not a read-only result lookup');
// P1-C2 direct paired datasets are independent future periods. Research owns
// proof that the completed P1-C1 anchor precedes these periods; Edge can
// reject inconsistent target grids and retrospective caller overrides now.
const portfolioTransferFixture=payloadFixtures.find(x=>x.tool==='research'&&
 x.action==='portfolio_anchor_transfer')!;
const portfolioTransfer=portfolioTransferFixture.positive;
const pairedTarget=(start:number,end:number,left:string,right:string)=>{
 const primary={...portfolioTransfer.targets[0].primary,start_ms:start*60000,
  end_ms:end*60000,artifact_id:'sha256:'+left.repeat(64)};
 return {primary,secondary:{...primary,instrument:'ETH-USDT',
  artifact_id:'sha256:'+right.repeat(64)}};
};
const fourPairs=[pairedTarget(320,440,'c','d'),pairedTarget(440,560,'e','f'),
 pairedTarget(680,800,'1','2'),pairedTarget(920,1040,'3','4')];
fail(validTool('research',portfolioTransfer)&&
 validTool('research',{...portfolioTransfer,targets:fourPairs}),
 'P1-C2 accepts two to four non-overlapping pinned same-grid paired SPOT periods');
fail(isExecutionMutation('research','portfolio_anchor_transfer'),
 'P1-C2 is an asynchronous native Research operation, never a trading command');
const transferResultRead=payloadFixtures.find(x=>x.tool==='research'&&x.action==='result')!.positive;
for(const view of ['summary','trades','equity','export']){
 fail(validTool('research',{...transferResultRead,view}),
  `P1-C2 detailed readback reuses existing typed research.result ${view}`);
}
fail(!isExecutionMutation('research','result')&&
 !validTool('research',{...transferResultRead,view:'target_orders'})&&
 !validTool('research',{...transferResultRead,target_index:0}),
 'P1-C2 result paging remains read-only with existing signed native cursor and no target override');
fail(validTool('research',{...portfolioTransfer,
  targets:[pairedTarget(320,350,'c','d'),pairedTarget(350,380,'e','f')]}),
 'P1-C2 admits 30 bars per target and immediately adjacent future periods');
const [firstPair,secondPair]=portfolioTransfer.targets;
const invalidPortfolioTransfer=[
 {...portfolioTransfer,targets:[]},
 {...portfolioTransfer,targets:[firstPair]},
 {...portfolioTransfer,targets:[...fourPairs,pairedTarget(1100,1200,'5','6')]},
 {...portfolioTransfer,targets:[firstPair,firstPair]},
 {...portfolioTransfer,targets:[firstPair,{...secondPair,primary:{...secondPair.primary,
  artifact_id:firstPair.primary.artifact_id}}]},
 {...portfolioTransfer,targets:[firstPair,{...secondPair,secondary:{...secondPair.secondary,
  artifact_id:firstPair.secondary.artifact_id}}]},
 {...portfolioTransfer,targets:[firstPair,pairedTarget(439,559,'e','f')]},
 {...portfolioTransfer,targets:[secondPair,firstPair]},
 {...portfolioTransfer,targets:[firstPair,{...secondPair,primary:{...secondPair.primary,
  start_ms:secondPair.primary.start_ms+60000}}]},
 {...portfolioTransfer,targets:[firstPair,{...secondPair,secondary:{...secondPair.secondary,
  end_ms:secondPair.secondary.end_ms-60000}}]},
 {...portfolioTransfer,targets:[firstPair,{...secondPair,secondary:{...secondPair.secondary,
  timeframe_ms:300000}}]},
 {...portfolioTransfer,targets:[firstPair,{...secondPair,secondary:{...secondPair.secondary,
  instrument:'ETH-USDC'}}]},
 {...portfolioTransfer,targets:[firstPair,{...secondPair,secondary:{...secondPair.secondary,
  instrument:'BTC-USDT'}}]},
 {...portfolioTransfer,targets:[firstPair,{...secondPair,primary:{...secondPair.primary,
  instrument:'SOL-USDT'}}]},
 {...portfolioTransfer,targets:[firstPair,{...secondPair,primary:{...secondPair.primary,
  start_ms:secondPair.primary.start_ms+1},secondary:{...secondPair.secondary,
  start_ms:secondPair.secondary.start_ms+1}}]},
 {...portfolioTransfer,targets:[pairedTarget(320,349,'c','d'),secondPair]},
 {...portfolioTransfer,targets:[pairedTarget(320,320+8193,'c','d'),
  pairedTarget(320+8193,320+8193+100,'e','f')]},
 {...portfolioTransfer,targets:[firstPair,{...secondPair,primary:{...secondPair.primary,
  artifact_id:'sha256:'+'Z'.repeat(64)}}]},
 {...portfolioTransfer,targets:[{...firstPair,selection:{candidate_id:'future_winner'}},secondPair]},
 {...portfolioTransfer,targets:[{...firstPair,primary:{...firstPair.primary,
  raw_exchange_orders:true}},secondPair]},
 {...portfolioTransfer,anchor:{...portfolioTransfer.anchor,job_id:'A'.repeat(64)}},
 {...portfolioTransfer,anchor:{...portfolioTransfer.anchor,result_id:'sha256:'+'B'.repeat(64)}},
 {...portfolioTransfer,anchor:{...portfolioTransfer.anchor,reselect:true}},
 {...portfolioTransfer,selected_candidate_id:'post_hoc_winner'},
 {...portfolioTransfer,weights:{primary_bps:10000,secondary_bps:0}},
 {...portfolioTransfer,primary_graph:{signal_step:'future'}},
 {...portfolioTransfer,costs:{taker_fee_bps:0}},
 {...portfolioTransfer,validation:{kind:'expanding_walk_forward'}},
 {...portfolioTransfer,data_mode:'historical_observed'},
 {...portfolioTransfer,account:'private'},
 {...portfolioTransfer,idempotency_key:'short'},
];
for(const [index,bad] of invalidPortfolioTransfer.entries()){
 fail(!validTool('research',bad),`P1-C2 strict pinned transfer forbids invalid source/overrides ${index}`);
}
portfolioTransferFixture.negative.push(...invalidPortfolioTransfer.slice(2,6),
 invalidPortfolioTransfer[8],invalidPortfolioTransfer[16],invalidPortfolioTransfer[23]);
const eightTargets=Array.from({length:8},(_,i)=>({
 job_id:String(i).repeat(64),result_id:'sha256:'+String(i).repeat(64),
}));
fail(validTool('research',{...transfer,targets:eightTargets}),
 'anchor transfer supports eight immutable distinct targets');
for(const [index,bad] of [
 {...transfer,targets:[]},
 {...transfer,targets:[...eightTargets,eightTargets[0]]},
 {...transfer,targets:[transfer.anchor]},
 {...transfer,targets:[{...transfer.targets[0],job_id:transfer.anchor.job_id}]},
 {...transfer,targets:[{...transfer.targets[0],result_id:transfer.anchor.result_id}]},
 {...transfer,targets:[transfer.targets[0],transfer.targets[0]]},
 {...transfer,targets:[{...transfer.targets[0],job_id:'bad'}]},
 {...transfer,targets:[{...transfer.targets[0],result_id:'sha256:'+'D'.repeat(64)}]},
 {...transfer,anchor:{...transfer.anchor,job_id:'A'.repeat(64)}},
 {...transfer,anchor:{...transfer.anchor,raw_rpc:'forbidden'}},
 {...transfer,targets:[{...transfer.targets[0],raw_rpc:'forbidden'}]},
 {...transfer,idempotency_key:'short'},
 {...transfer,idempotency_key:'invalid key'},
 {...transfer,graph_signal:{}},
 {...transfer,selected_variant_id:'retuned'},
 {...transfer,variants:[]},
 {...transfer,scenarios:[]},
 {...transfer,costs:{taker_fee_bps:0}},
 {...transfer,data_mode:'historical_observed'},
 {...transfer,account:'private'},
 {...transfer,weights:[1.0]},
].entries()){
 fail(!validTool('research',bad),`anchor transfer rejects malformed refs or selection/cost controls ${index}`);
 transferFixture.negative.push(bad);
}
const proofFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid_proof')!;
const proof=proofFixture.positive;
fail(validTool('research',proof),'full grid proof accepts an immutable exact source reference');
fail(isExecutionMutation('research','graph_grid_proof'),'full grid proof is a durable Research job');
for(const [index,bad] of [
 {...proof,source:{...proof.source,job_id:'bad'}},
 {...proof,source:{...proof.source,job_id:'A'.repeat(64)}},
 {...proof,source:{...proof.source,result_id:'sha256:'+'B'.repeat(64)}},
 {...proof,source:{...proof.source,raw_rpc:'forbidden'}},
 {...proof,idempotency_key:'short'},
 {...proof,idempotency_key:'invalid key'},
 {...proof,variants:[]},
 {...proof,costs:{taker_fee_bps:0}},
 {...proof,graph_signal:{}},
 {...proof,selected_variant_id:'arbitrary'},
 {...proof,budget:1000000000},
 {...proof,trading_authority:true},
].entries()){
 fail(!validTool('research',bad),`grid proof forbids source, roster or budget substitution ${index}`);
 proofFixture.negative.push(bad);
}
fail(validTool('research',oosCostStress),'OOS cost-stress accepts a canonical completed cost-stress result reference');
fail(isExecutionMutation('research','graph_grid_oos_cost_stress'),
 'derived OOS replay remains an independent async Research job');
for(const [index,bad] of [
 {...oosCostStress,source:{...oosCostStress.source,job_id:'bad'}},
 {...oosCostStress,source:{...oosCostStress.source,job_id:'A'.repeat(64)}},
 {...oosCostStress,source:{...oosCostStress.source,result_id:'sha256:'+'B'.repeat(64)}},
 {...oosCostStress,source:{...oosCostStress.source,raw_rpc:'forbidden'}},
 {...oosCostStress,idempotency_key:'short'},
 {...oosCostStress,idempotency_key:'invalid key'},
 {...oosCostStress,scenarios:[{id:'chosen_on_oos',taker_fee_delta_bps:1,slippage_delta_bps:0}]},
 {...oosCostStress,variants:[]},
 {...oosCostStress,costs:{maker_fee_bps:0,taker_fee_bps:0,slippage_bps:0}},
 {...oosCostStress,graph_signal:{}},
 {...oosCostStress,selected_variant_id:'arbitrary'},
].entries()){
 fail(!validTool('research',bad),`OOS cost-stress forbids mutable scenario/winner/source fields ${index}`);
 oosCostStressFixture.negative.push(bad);
}
fail(validTool('research',{...costStress,scenarios:[
 {id:'max_fee',taker_fee_delta_bps:1000,slippage_delta_bps:0},
 {id:'max_slip',taker_fee_delta_bps:0,slippage_delta_bps:1000},
 {id:'combined',taker_fee_delta_bps:1000,slippage_delta_bps:1000},
 {id:'small',taker_fee_delta_bps:1,slippage_delta_bps:1}
]}),'cost-stress supports four unique nonzero adverse delta pairs including inclusive maximum');
fail(isExecutionMutation('research','graph_grid_cost_stress'),
 'new cost-stress research action is a durable asynchronous mutation, not a read-only result');
for(const [index,bad] of [
 {...costStress,scenarios:[]},
 {...costStress,scenarios:Array.from({length:5},(_,i)=>({id:`scenario_${i}`,taker_fee_delta_bps:i+1,slippage_delta_bps:0}))},
 {...costStress,scenarios:[{...costStressScenario,taker_fee_delta_bps:0}]},
 {...costStress,scenarios:[costStressScenario,{...costStressScenario}]},
 {...costStress,scenarios:[costStressScenario,{...costStressScenario,id:'other'}]},
 {...costStress,scenarios:[{...costStressScenario,id:'CAPS'}]},
 {...costStress,scenarios:[{...costStressScenario,id:'a'.repeat(33)}]},
 {...costStress,scenarios:[{...costStressScenario,taker_fee_delta_bps:1001}]},
 {...costStress,scenarios:[{...costStressScenario,slippage_delta_bps:1001}]},
 {...costStress,scenarios:[{...costStressScenario,taker_fee_delta_bps:-1}]},
 {...costStress,scenarios:[{...costStressScenario,taker_fee_delta_bps:2.5}]},
 {...costStress,scenarios:[{...costStressScenario,maker_fee_delta_bps:1}]},
 {...costStress,source:{...costStress.source,raw_rpc:'forbidden'}},
 {...costStress,source:{...costStress.source,job_id:'bad'}},
 {...costStress,source:{...costStress.source,result_id:'a'.repeat(64)}},
 {...costStress,source:{...costStress.source,result_id:'sha256:'+'A'.repeat(64)}},
 {...costStress,idempotency_key:'bad key'},
 {...costStress,idempotency_key:'short'},
 {...costStress,graph_signal:{version:'okx.graph-signal/v1'}},
 {...costStress,costs:{maker_fee_bps:0,taker_fee_bps:0,slippage_bps:0,funding_mode:'zero_assumption'}},
 {...costStress,variants:[]},
 ].entries()){
 fail(!validTool('research',bad),`cost-stress fails closed for scenario/source/authority mutation ${index}`);
 costStressFixture.negative.push(bad);
}
const baseEconomic=economic.cases[0];
fail(validTool('research',{...economic,cases:[{...baseEconomic,instrument:'BTC-USDT-SWAP',product:'linear_swap',contract_type:'linear',contract_value:'0.1',contract_value_currency:'BTC',settle_currency:'USDT'}]}),'T02/T09 explicit linear contract unit is accepted');
for(const invalid of [
 {...economic,cases:[]},
 {...economic,cases:Array.from({length:9},()=>({...baseEconomic}))},
 {...economic,cases:[{...baseEconomic,quantity:'BTC'}]},
 {...economic,cases:[{...baseEconomic,fees:{...baseEconomic.fees,amount:'NaN'}}]},
 {...economic,cases:[{...baseEconomic,product:'unknown'}]},
 {...economic,cases:[{...baseEconomic,side:'both'}]},
 {...economic,cases:[{...baseEconomic,raw_rpc:'forbidden'}]},
])fail(!validTool('research',invalid),'T02/T09 rejects malformed economics input at MCP boundary');
fail(!isExecutionMutation('research','economics'),'pure economics cannot acquire research mutation authority');
for(const action of ['preview','status','capabilities','preflight'])
 fail(!isExecutionMutation('trade',action),`read-only trade.${action} must not be an uncertain mutation`);
for(const action of ['execute','cancel','close'])
 fail(isExecutionMutation('trade',action),`real trade.${action} must remain a mutation`);
const screen=payloadFixtures.find(x=>x.tool==='market'&&x.action==='screen')!.positive;
fail(validTool('market',{...screen,action:'compare'}),'shared strict screen/compare schema');
fail(!validTool('market',{...screen,action:'compare',raw_rpc:'forbidden'}),'compare rejects unknown fields');
const summary=payloadFixtures.find(x=>x.tool==='portfolio'&&x.action==='summary')!.positive;
fail(validTool('portfolio',{...summary,action:'history'}),'shared portfolio history schema');
fail(!validTool('portfolio',{...summary,action:'history',raw_rpc:'forbidden'}),'strict history schema');
for(const action of ['summary','history']){
 const empty={...summary,action,accounts:[]};
 const issue=invalidToolDiagnostic('portfolio',empty);
 fail(!validTool('portfolio',empty)&&issue?.reason_code==='INVALID_FIELD_VALUE'&&
  issue.field_path==='accounts'&&issue.expected==='array length 1..32',
  `portfolio.${action} requires a nonempty account scope as Native does`);
 fail(validTool('portfolio',{...summary,action,accounts:['fixture']}),'single account scope remains valid');
 fail(validTool('portfolio',{...summary,action,accounts:Array.from({length:32},(_,i)=>'fixture-'+i)}),
  'maximum native account scope remains valid');
 fail(!validTool('portfolio',{...summary,action,accounts:Array.from({length:33},(_,i)=>'fixture-'+i)}),
  'oversize account scope remains invalid');
}
const marketScreen=payloadFixtures.find(x=>x.tool==='market'&&x.action==='screen')!.positive;
const backtest=payloadFixtures.find(x=>x.tool==='research'&&x.action==='backtest')!.positive;
const strategyCreate=payloadFixtures.find(x=>x.tool==='strategies'&&x.action==='create')!.positive;
const publicTimeframe=JSON.stringify({enum:[...SUPPORTED_CANDLE_TIMEFRAMES_MS]});
for(const name of ['market','research','strategies'])
 fail(JSON.stringify(PUBLIC_TOOLS.find((tool:any)=>tool.name===name)).includes(publicTimeframe),
  `${name} publishes Native timeframe enum, not just internal validation`);
for(const ms of SUPPORTED_CANDLE_TIMEFRAMES_MS){
 fail(validTool('market',{...marketScreen,timeframe_ms:ms}),`market supports Native closed-bar timeframe ${ms}`);
 fail(validTool('research',{...backtest,timeframe_ms:ms}),`research supports Native closed-bar timeframe ${ms}`);
 fail(validTool('strategies',{...strategyCreate,timeframe_ms:ms}),`strategy supports Native live timeframe ${ms}`);
}
for(const ms of [1000,2678400000]){
 fail(!validTool('market',{...marketScreen,timeframe_ms:ms}),`market rejects unsupported ${ms}`);
 fail(!validTool('research',{...backtest,timeframe_ms:ms}),`research rejects unsupported ${ms}`);
 fail(!validTool('strategies',{...strategyCreate,timeframe_ms:ms}),`strategy rejects unsupported ${ms}`);
}
fail(validTool('market',{...marketScreen,start_ms:0}),'Native market range permits Unix epoch zero');
fail(validTool('research',{...backtest,start_ms:0}),'Native research range permits Unix epoch zero');
const {instruments:unused,...withoutList}=marketScreen;
fail(validTool('market',{...withoutList,universe:{instrument_type:'SWAP'}}),'market universe is a strict schema');
fail(!validTool('market',{...withoutList,fields:[],universe:{instrument_type:'SWAP'}}),'empty market fields rejected before native dispatch');
fail(!validTool('market',{...marketScreen,fields:[]}), 'explicit market screen requires at least one operator');
const operatorNames=[...MARKET_OPERATORS];
fail(operatorNames.length===16&&new Set(operatorNames).size===16,'T01 unique sixteen public operators');
for(const id of operatorNames){
 fail(validTool('market',{...marketScreen,fields:[id]}),`T01 accepted known operator ${id}`);
 fail(!validTool('market',{...marketScreen,fields:[id+'_unknown']}),`T01 rejected unknown operator ${id}`);
}
fail(!validTool('market',{...marketScreen,fields:['unknown_operator']}),'T01 rejects an arbitrary public operator');
fail(!validTool('market',{...marketScreen,filters:[{field:'unknown_operator',min:0,max:1}]}),'T01 rejects unknown filter operator');
fail(!validTool('market',{...marketScreen,sort:{field:'unknown_operator',descending:false}}),'T01 rejects unknown sort operator');
const publicMarket=(PUBLIC_TOOLS.find((tool:any)=>tool.name==='market') as any).inputSchema;
const publicMarketScreen=publicMarket.oneOf.find((schema:any)=>schema.properties?.fields);
fail(publicMarketScreen?.properties.fields.items.$ref==='#/$defs/s','T01 compact public operator IDs');
fail(!('o' in (publicMarket.$defs??{})),'T01 catalog stays on demand, not in tools/list');
fail(validTool('market',{...marketScreen,filters:[{field:'returns',min:0,max:1}],sort:{field:'returns',descending:false}}),'T01 registered filter and sort accepted');
fail(validTool('market',{...marketScreen,filters:[{field:'returns'}],sort:{field:'returns'}}),'T01 optional filter bounds and default sort direction match Native');
fail(!validTool('market',{...marketScreen,filters:[{field:'unknown_operator'}]}),'T01 unbounded unknown filter ID rejected');
fail(!validTool('market',{...marketScreen,sort:{field:'unknown_operator'}}),'T01 default-direction unknown sort ID rejected');
fail(validTool('market',{...marketScreen,fields:operatorNames.slice(0,14)}),'T01 fourteen known operators pass public boundary');
fail(!validTool('market',{...marketScreen,fields:operatorNames.slice(0,15)}),'T01 fifteen operators rejected by public boundary');
fail(!validTool('market',{...marketScreen,fields:operatorNames}),'T01 sixteen operators rejected by public boundary');
const composed={version:'okx.market.composition/v1',steps:[
 {id:'r1',op:'returns_series',input:'close'},
 {id:'w1',op:'rolling_mean',input:'r1',period:2},
],result_steps:['w1']};
fail(validTool('market',{...marketScreen,composition:composed}), 'versioned market composition accepted');
const bollinger={version:'okx.market.composition/v1',steps:[
 {id:'mean',op:'rolling_mean',input:'close',period:20},
 {id:'stddev',op:'rolling_stddev',input:'close',period:20},
 {id:'twice',op:'scale_series',input:'stddev',factor:2},
 {id:'upper',op:'add_series',input:'mean',other:'twice'},
 {id:'fast',op:'ema_series',input:'close',period:9},
 {id:'slow',op:'ema_series',input:'close',period:21},
 {id:'cross',op:'greater_than_series',input:'fast',other:'slow'},
],result_steps:['upper','cross']};
fail(validTool('market',{...marketScreen,composition:bollinger}),'typed series algebra can be submitted through existing market schema');
fail(!validTool('market',{...marketScreen,composition:{...bollinger,steps:bollinger.steps.map(s=>s.id==='twice'?{id:s.id,op:s.op,input:s.input}:s)}}),'scale requires an explicit multiplier');
fail(!validTool('market',{...marketScreen,composition:{...bollinger,steps:bollinger.steps.map(s=>s.id==='twice'?{...s,factor:'2'}:s)}}),'scale rejects a non-numeric multiplier');
fail(!validTool('market',{...marketScreen,composition:{...bollinger,steps:bollinger.steps.map(s=>s.id==='mean'?{...s,factor:2}:s)}}),'other operations reject unexpected multiplier');
// P0-C reuses the existing step ports: input, other and when. The Rust
// compiler proves their units and requires the operation-specific operands.
const logicGraph={version:'okx.market.composition/v1',steps:[
 {id:'level',op:'greater_than',input:'close',threshold:100},
 {id:'negated',op:'not',input:'level'},
 {id:'chosen',op:'if_else',input:'close',other:'open',when:'negated'},
 {id:'edge',op:'rising_edge',input:'level'},
 {id:'gated',op:'cooldown',input:'edge',period:3},
],result_steps:['chosen','gated']};
fail(validTool('market',{...marketScreen,composition:logicGraph}),'P0-C typed logic has one strict public graph contract');
for(const [index,field] of [[2,'other'],[2,'when'],[4,'period']] as const){
 const steps=logicGraph.steps.map((step,at)=>{
  if(at!==index)return step;
  const copy:Record<string,unknown>={...step};delete copy[field];return copy;
 });
 fail(!validTool('market',{...marketScreen,composition:{...logicGraph,steps}}),
  `P0-C required ${field} must fail before Research dispatch`);
}
for(const [index,change] of [
 [1,{op:'unsupported_not'}],
 [2,{when:42}],
 [3,{condition:'level'}],
 [4,{period:0}],
] as const){
 const steps=logicGraph.steps.map((step,at)=>at===index?{...step,...change}:step);
 fail(!validTool('market',{...marketScreen,composition:{...logicGraph,steps}}),
   'P0-C rejects unregistered operators, invalid port values and extra fields');
}
fail(!validTool('market',{...marketScreen,action:'compare',composition:composed}), 'composition limited to screen');
fail(!validTool('market',{...marketScreen,composition:{...composed,version:'unknown'}}), 'composition version rejected');
fail(!validTool('market',{...marketScreen,composition:{...composed,steps:[{id:'r1',op:'rolling_mean',input:'close'}]}}), 'window must specify period');
fail(!validTool('market',{...marketScreen,composition:{...composed,steps:[{id:'r1',op:'returns_series',input:'close',period:2}]}}), 'returns does not accept window period');
const logReturnGraph={...composed,steps:[
 {id:'log_return',op:'log_returns_series',input:'close'},
 {id:'mean',op:'rolling_mean',input:'log_return',period:2},
],result_steps:['mean']};
fail(validTool('market',{...marketScreen,composition:logReturnGraph}),
 'log returns compose through the existing strict market graph');
for(const extra of [{period:2},{factor:2},{other:'open'},{threshold:0},{when:'condition'}])
 fail(!validTool('market',{...marketScreen,composition:{...logReturnGraph,
  steps:[{...logReturnGraph.steps[0],...extra},logReturnGraph.steps[1]]}}),
  'log returns reject unrelated parameters');
for(const op of ['rolling_sum','wilder_series']){
 const step={id:'window',op,input:'close',period:2};
 fail(validTool('market',{...marketScreen,composition:{...composed,
  steps:[step],result_steps:['window']}}),'typed window accepted');
 for(const change of [{period:undefined},{period:0},{period:1001},{factor:2},{other:'open'}]){
  fail(!validTool('market',{...marketScreen,composition:{...composed,
   steps:[{...step,...change}],result_steps:['window']}}),'typed window rejects invalid fields');
 }
}
const pointwiseGraph={...composed,steps:[
 {id:'ratio',op:'divide_series',input:'close',other:'open'},
 {id:'weighted',op:'multiply_series',input:'close',other:'ratio'},
 {id:'ln',op:'log_series',input:'ratio'},
 {id:'exp',op:'exp_series',input:'ln'},
 {id:'sqrt',op:'sqrt_series',input:'ratio'},
 {id:'abs',op:'abs_series',input:'weighted'},
 {id:'sign',op:'sign_series',input:'abs'},
],result_steps:['weighted','ln','exp','sqrt','abs','sign']};
fail(validTool('market',{...marketScreen,composition:pointwiseGraph}),
 'dimensioned pointwise arithmetic shares the public graph contract');
for(const change of [{other:undefined},{period:2},{factor:2},{threshold:0}]){
 const steps=pointwiseGraph.steps.map(step=>step.id==='weighted'?{...step,...change}:step);
 fail(!validTool('market',{...marketScreen,composition:{...pointwiseGraph,steps}}),
  'multiply requires its second input and no unrelated fields');
}
for(const op of ['abs_series','sign_series','log_series','exp_series','sqrt_series']){
 for(const extra of [{other:'close'},{period:2},{factor:2},{threshold:0},{when:'condition'}]){
  fail(!validTool('market',{...marketScreen,composition:{...composed,
   steps:[{id:'probe',op,input:'close',...extra}],result_steps:['probe']}}),
   'unary pointwise operation rejects unrelated fields');
 }
}
const betaGraph={...composed,steps:[
 {id:'ret',op:'log_returns_series',input:'close'},
 {id:'lagged',op:'lag',input:'ret',period:1},
 {id:'beta',op:'rolling_beta',input:'ret',other:'lagged',period:30},
],result_steps:['beta']};
fail(validTool('market',{...marketScreen,composition:betaGraph}),
 'rolling beta is admitted as a strict bivariate window');
for(const change of [{period:29},{period:1001},{other:undefined},{threshold:0},{factor:2}]){
 const steps=betaGraph.steps.map(step=>step.id==='beta'?{...step,...change}:step);
 fail(!validTool('market',{...marketScreen,composition:{...betaGraph,steps}}),
  'rolling beta requires two series, bounded period and no unrelated fields');
}
const extremaGraph={...composed,steps:[
 {id:'upper',op:'rolling_max',input:'close',period:20},
 {id:'lower',op:'rolling_min',input:'close',period:20},
],result_steps:['upper','lower']};
fail(validTool('market',{...marketScreen,composition:extremaGraph}),'typed causal extrema share one public request');
const rangeExtension={...composed,steps:[
 {id:'width',op:'rolling_range',input:'close',period:3},
 {id:'wide',op:'greater_than',input:'width',threshold:5},
 {id:'entry',op:'rising_edge',input:'wide'},
 {id:'smoothed',op:'rolling_mean',input:'width',period:2},
],result_steps:['width','entry','smoothed']};
fail(validTool('market',{...marketScreen,composition:rangeExtension}),
 'T15 new pure range operator and user-defined causal branching share existing market screen');
fail(validTool('market',{...marketScreen,composition:{...rangeExtension,steps:[
 ...rangeExtension.steps.slice(0,1),{...rangeExtension.steps[1],threshold:20},...rangeExtension.steps.slice(2)
]}}),'T15 user can change graph parameters without an API route change');
for(const malformed of [
 {id:'width',op:'rolling_range',input:'close'},
 {id:'width',op:'rolling_range',input:'close',period:1},
 {id:'width',op:'rolling_range',input:'close',period:1001},
 {id:'width',op:'rolling_range',input:'close',period:3,threshold:0},
 {id:'width',op:'rolling_range',input:'close',period:3,other:'open'},
])fail(!validTool('market',{...marketScreen,composition:{...rangeExtension,steps:[malformed],result_steps:['width']}}),
 'T15 extension rejects illegal windows and unrelated parameters at MCP');
// RollingQuantile v1 is one bounded closed-bar primitive. Two independent
// quantiles compose an IQR; neither the market nor Research route gains a job
// type, significance claim, or a financial side effect from the operator.
const quantileGraph={...composed,steps:[
 {id:'median',op:'rolling_quantile',input:'close',period:5,quantile_bps:5000},
 {id:'q25',op:'rolling_quantile',input:'close',period:5,quantile_bps:2500},
 {id:'q75',op:'rolling_quantile',input:'close',period:5,quantile_bps:7500},
 {id:'negative_q25',op:'scale_series',input:'q25',factor:-1},
 {id:'iqr',op:'add_series',input:'q75',other:'negative_q25'},
],result_steps:['median','iqr']};
fail(validTool('market',{...marketScreen,composition:quantileGraph}),
 'RollingQuantile median and IQR composition accepted through existing market.screen');
payloadFixtures.push({tool:'market',action:'rolling_quantile_composition',
 positive:{...marketScreen,composition:quantileGraph},negative:[{...marketScreen,
  composition:{...quantileGraph,steps:quantileGraph.steps.map(step=>step.id==='median'
   ?{...step,quantile_bps:10001}:step)}}]});
for(const bps of [0,1,5000,9999,10000]){
 const steps=[{id:'quantile',op:'rolling_quantile',input:'volume',period:2,quantile_bps:bps}];
 fail(validTool('market',{...marketScreen,composition:{...composed,steps,result_steps:['quantile']}}),
  `RollingQuantile accepts boundary/integer quantile ${bps}`);
}
for(const malformed of [
 {id:'quantile',op:'rolling_quantile',input:'close',period:5},
 {id:'quantile',op:'rolling_quantile',input:'close',quantile_bps:5000},
 {id:'quantile',op:'rolling_quantile',input:'close',period:1,quantile_bps:5000},
 {id:'quantile',op:'rolling_quantile',input:'close',period:1001,quantile_bps:5000},
 ...[-1,10001,2500.5,'5000',null,NaN,Infinity].map(value=>
  ({id:'quantile',op:'rolling_quantile',input:'close',period:5,quantile_bps:value})),
 {id:'quantile',op:'rolling_quantile',input:'close',period:5,quantile_bps:5000,threshold:1},
 {id:'quantile',op:'rolling_quantile',input:'close',period:5,quantile_bps:5000,other:'open'},
 {id:'quantile',op:'rolling_quantile',input:'close',period:5,quantile_bps:5000,raw_rpc:'forbidden'},
 {id:'not_quantile',op:'rolling_mean',input:'close',period:5,quantile_bps:5000},
])fail(!validTool('market',{...marketScreen,composition:{...composed,steps:[malformed],result_steps:[malformed.id]}}),
 'RollingQuantile rejects missing/invalid quantile, invalid period and extraneous fields pre-dispatch');
const zscoreGraph={...composed,steps:[
 {id:'standard',op:'rolling_zscore',input:'close',period:20},
 {id:'high',op:'greater_than',input:'standard',threshold:1.5},
],result_steps:['standard','high']};
fail(validTool('market',{...marketScreen,composition:zscoreGraph}),
 'T15 typed causal zscore is public without a new route');
const twoSidedRisk={...composed,steps:[
 {id:'fast',op:'rolling_mean',input:'close',period:2},
 {id:'slow',op:'rolling_mean',input:'close',period:3},
 {id:'below',op:'less_than_series',input:'fast',other:'slow'},
 {id:'exit',op:'falling_edge',input:'below'},
 {id:'risk',op:'rolling_stddev',input:'close',period:2},
 {id:'quiet',op:'less_than',input:'risk',threshold:4},
],result_steps:['exit','risk','quiet']};
fail(validTool('market',{...marketScreen,composition:twoSidedRisk}),
 'T07/T15 symmetric typed exit and causal population volatility use the existing route');
for(const bad of [
 {id:'risk',op:'rolling_stddev',input:'close'},
 {id:'risk',op:'rolling_stddev',input:'close',period:1},
 {id:'risk',op:'rolling_stddev',input:'close',period:2,threshold:1},
 {id:'risk',op:'rolling_stddev',input:'close',period:2,other:'close'},
])fail(!validTool('market',{...marketScreen,composition:{...twoSidedRisk,steps:[bad],result_steps:['risk']}}),
 'T02/T03 stddev rejects invalid period or unrelated parameters');
for(const bad of [
 {id:'below',op:'less_than_series',input:'fast'},
 {id:'below',op:'less_than_series',input:'fast',other:'slow',threshold:0},
 {id:'below',op:'less_than_series',input:'fast',other:'slow',period:2},
 {id:'quiet',op:'less_than',input:'close'},
 {id:'quiet',op:'less_than',input:'close',threshold:0,other:'open'},
 {id:'exit',op:'falling_edge',input:'below',period:2},
])fail(!validTool('market',{...marketScreen,composition:{...twoSidedRisk,
 steps:[...twoSidedRisk.steps.slice(0,2),bad],result_steps:[bad.id]}}),
 'T02/T03 symmetric thresholds and edge reject malformed arguments');
const fundingZscore={...composed,steps:[
 {id:'standard',op:'rolling_zscore',input:'funding_rate',period:2},
],result_steps:['standard']};
fail(validTool('market',{...marketScreen,instruments:['BTC-USDT-SWAP'],composition:fundingZscore}),
 'funding normalization available for swap research');
fail(!validTool('market',{...marketScreen,instruments:['BTC-USDT'],composition:fundingZscore}),
 'funding normalization rejects spot before venue reads');
for(const bad of [
 {id:'standard',op:'rolling_zscore',input:'close'},
 {id:'standard',op:'rolling_zscore',input:'close',period:1},
 {id:'standard',op:'rolling_zscore',input:'close',period:1001},
 {id:'standard',op:'rolling_zscore',input:'close',period:20,threshold:1},
 {id:'standard',op:'rolling_zscore',input:'close',period:20,other:'close'},
]){
 fail(!validTool('market',{...marketScreen,composition:{...zscoreGraph,steps:[bad],result_steps:['standard']}}),
  'rolling_zscore rejects malformed period and extraneous arguments');
}
const joinedGraph={...composed,steps:[
 {id:'price_return',op:'returns_series',input:'close'},
 {id:'oi_return',op:'returns_series',input:'open_interest'},
 {id:'combined',op:'add_series',input:'price_return',other:'oi_return'},
],result_steps:['combined']};
fail(validTool('market',{...marketScreen,instruments:['BTC-USDT-SWAP'],composition:joinedGraph}),
 'two dimensionless series combine in one public composition');
const divergenceGraph={...joinedGraph,steps:[
 ...joinedGraph.steps.slice(0,2),
 {id:'difference',op:'subtract_series',input:'price_return',other:'oi_return'},
 {id:'relative',op:'divide_series',input:'price_return',other:'oi_return'},
],result_steps:['difference','relative']};
fail(validTool('market',{...marketScreen,instruments:['BTC-USDT-SWAP'],composition:divergenceGraph}),
 'T02/T05/T15 typed difference and division share the registered market route');
const correlationGraph={...joinedGraph,steps:[
 ...joinedGraph.steps.slice(0,2),
 {id:'relationship',op:'rolling_pearson',input:'price_return',other:'oi_return',period:30},
],result_steps:['relationship']};
fail(validTool('market',{...marketScreen,instruments:['BTC-USDT-SWAP'],composition:correlationGraph}),
 'T06 exact cross-source 30-pair Pearson uses the existing market screen route');
for(const bad of [
 {id:'relationship',op:'rolling_pearson',input:'price_return',period:30},
 {id:'relationship',op:'rolling_pearson',input:'price_return',other:'oi_return',period:29},
 {id:'relationship',op:'rolling_pearson',input:'price_return',other:'oi_return',period:1001},
 {id:'relationship',op:'rolling_pearson',input:'price_return',other:'oi_return',period:30,threshold:0.9},
]){
 fail(!validTool('market',{...marketScreen,instruments:['BTC-USDT-SWAP'],composition:{...correlationGraph,steps:[...correlationGraph.steps.slice(0,2),bad]}}),
  'rolling_pearson rejects missing source, undersized window and unrelated parameters');
}
for(const op of ['subtract_series','divide_series']){
 for(const bad of [
  {id:'difference',op,input:'price_return'},
  {id:'difference',op,input:'price_return',other:'oi_return',period:2},
  {id:'difference',op,input:'price_return',other:'oi_return',threshold:0},
 ]){
  fail(!validTool('market',{...marketScreen,instruments:['BTC-USDT-SWAP'],composition:{...divergenceGraph,steps:[...divergenceGraph.steps.slice(0,2),bad]}}),
   `${op} rejects missing other and unrelated parameters`);
 }
}
for(const bad of [
 {id:'combined',op:'add_series',input:'price_return'},
 {id:'combined',op:'add_series',input:'price_return',other:'oi_return',period:2},
 {id:'combined',op:'returns_series',input:'price_return',other:'oi_return'},
]){
 fail(!validTool('market',{...marketScreen,instruments:['BTC-USDT-SWAP'],composition:{...joinedGraph,steps:[...joinedGraph.steps.slice(0,2),bad]}}),
  'add_series rejects malformed parameters');
}
for(const op of ['rolling_max','rolling_min']){
 for(const bad of [{id:'upper',op,input:'close'},{id:'upper',op,input:'close',period:1001},{id:'upper',op,input:'close',period:2,threshold:3}]){
  fail(!validTool('market',{...marketScreen,composition:{...extremaGraph,steps:[bad]}}),`${op} rejects absent, excessive and unrelated parameters`);
 }
}
const causalSteps=[
 {id:'returns',op:'returns_series',input:'close'},
 {id:'positive',op:'greater_than',input:'returns',threshold:0},
 {id:'event',op:'rising_edge',input:'positive'},
 {id:'prior',op:'lag',input:'close',period:1},
 {id:'outcome',op:'forward_return_label',input:'close',period:2,when:'event'},
];
const causalGraph={...composed,steps:causalSteps,result_steps:['positive','event','prior','outcome']};
fail(validTool('market',{...marketScreen,composition:causalGraph}), 'bounded event and future label graph passes strict public schema');
const priceCrossGraph={...composed,steps:[
 {id:'fast',op:'rolling_mean',input:'close',period:5},
 {id:'slow',op:'rolling_mean',input:'close',period:20},
 {id:'above',op:'greater_than_series',input:'fast',other:'slow'},
 {id:'cross',op:'rising_edge',input:'above'},
],result_steps:['above','cross']};
fail(validTool('market',{...marketScreen,composition:priceCrossGraph}),
 'T03/T15 independently parametrized price windows compose into a crossing event');
const ohlcGraph={...composed,steps:[
 {id:'body',op:'greater_than_series',input:'close',other:'open'},
 {id:'range',op:'greater_than_series',input:'high',other:'low'},
 {id:'confirmed',op:'and',input:'body',other:'range'},
],result_steps:['confirmed']};
fail(validTool('market',{...marketScreen,composition:ohlcGraph}),
 'T02/T04 four closed-candle inputs can compose into a typed signal');
const volumeGraph={...composed,steps:[
 {id:'fast_volume',op:'rolling_mean',input:'volume',period:2},
 {id:'slow_volume',op:'rolling_mean',input:'volume',period:3},
 {id:'lift',op:'greater_than_series',input:'fast_volume',other:'slow_volume'},
 {id:'entry',op:'rising_edge',input:'lift'},
 {id:'volume_change',op:'returns_series',input:'volume'},
],result_steps:['fast_volume','lift','entry','volume_change']};
fail(validTool('market',{...marketScreen,composition:volumeGraph}),
 'T02/T07 venue-native volume can feed causal typed series composition');
for(const bad of [
 {id:'above',op:'greater_than_series',input:'fast'},
 {id:'above',op:'greater_than_series',input:'fast',other:'slow',period:2},
 {id:'above',op:'greater_than_series',input:'fast',other:'slow',threshold:0},
])fail(!validTool('market',{...marketScreen,composition:{...priceCrossGraph,
 steps:[...priceCrossGraph.steps.slice(0,2),bad],result_steps:['above']}}),
 'T02/T03 invalid binary price comparison rejected by public schema');
const booleanGraph={...composed,steps:[
 {id:'returns',op:'returns_series',input:'close'},
 {id:'positive',op:'greater_than',input:'returns',threshold:0},
 {id:'prior',op:'lag',input:'positive',period:1},
 {id:'both',op:'and',input:'positive',other:'prior'},
 {id:'either',op:'or',input:'positive',other:'prior'},
 {id:'event',op:'rising_edge',input:'both'},
],result_steps:['both','either','event']};
fail(validTool('market',{...marketScreen,composition:booleanGraph}),
 'T07/T15 boolean conjunction and disjunction accepted through public market schema');
for(const op of ['and','or']){
 for(const bad of [
  {id:'both',op,input:'positive'},
  {id:'both',op,input:'positive',other:'prior',period:2},
  {id:'both',op,input:'positive',other:'prior',threshold:1},
 ]){
  fail(!validTool('market',{...marketScreen,composition:{...booleanGraph,steps:[...booleanGraph.steps.slice(0,3),bad]}}),
   `${op} rejects missing other or unrelated parameter`);
 }
}
for(const invalid of [
 {...causalSteps[1],threshold:undefined},
 {...causalSteps[1],threshold:Infinity},
 {...causalSteps[2],period:1},
 {...causalSteps[3],period:0},
 {...causalSteps[4],when:undefined},
 {...causalSteps[4],threshold:0},
]){
 const altered=[...causalSteps];
 const pos=causalSteps.findIndex(s=>s.id===invalid.id);
 altered[pos]=invalid as any;
 fail(!validTool('market',{...marketScreen,composition:{...causalGraph,steps:altered}}),
  `causal graph rejects unexpected or invalid parameter ${invalid.id}`);
}
fail(!validTool('market',{...marketScreen,fields:Array.from({length:14},(_,i)=>`field_${i}`),composition:composed}), 'combined projection count bounded');
fail(!validTool('market',{...marketScreen,universe:{instrument_type:'SWAP'}}),'ambiguous universe rejected');
fail(!validTool('market',{...withoutList,action:'compare',universe:{instrument_type:'SWAP'}}),'compare requires explicit instruments');
fail(validTool('market',{...withoutList,universe:{instrument_type:'SWAP',reference_generation:'generation-a',after_instrument:'BTC-USDT-SWAP'}}),'generation-fenced native market universe wire');
fail(!validTool('market',{...withoutList,universe:{instrument_type:'SWAP',reference_generation:''}}),'empty generation rejected');
const pause=payloadFixtures.find(x=>x.tool==='accounts'&&x.action==='pause')!.positive;
fail(validTool('accounts',{...pause,action:'resume'}),'resume shares strict typed account schema');
fail(!validTool('accounts',{...pause,action:'resume',raw_rpc:'forbidden'}),'resume rejects raw RPC');
const run=payloadFixtures.find(x=>x.tool==='research'&&x.action==='backtest')!.positive;
const {parameters:unusedRunParams,...gridBase}=run;
const gridPayload={...gridBase,action:'grid',variants:[{fast:9,slow:21}]};
fail(validTool('research',gridPayload),'grid shares typed research-run schema');
fail(!validTool('research',{...gridPayload,parameters:{fast:9,slow:21}}),'grid cannot also provide backtest parameters');
fail(!validTool('research',{...run,variants:[{fast:9,slow:21}]}),'backtest cannot also provide grid variants');
fail(!validTool('research',{...gridBase,action:'grid'}),'grid variants are mandatory');
fail(!validTool('research',{...gridPayload,raw_rpc:'forbidden'}),'grid remains strictly typed');
payloadFixtures.push({tool:'research',action:'grid',positive:gridPayload,negative:[{...gridPayload,raw_rpc:'forbidden'}]});
const {strategy_id:_graphStrategy,parameters:_graphParameters,...graphBase}=run;
const graphSignal={version:'okx.graph-signal/v1',graph:{version:'okx.market.composition/v1',steps:[
 {id:'change',op:'returns_series',input:'close'},
 {id:'up',op:'greater_than',input:'change',threshold:0},
],result_steps:['up']},signal_step:'up',target_if_true:1,target_if_false:0,missing:'hold'};
const graphPayload={...graphBase,action:'graph_backtest',graph_signal:graphSignal};
fail(validTool('research',graphPayload),'research graph backtest is a typed causal operation');
fail(validTool('research',{...graphPayload,graph_signal:{...graphSignal,graph:logicGraph,signal_step:'gated'}}),
 'P0-C event logic uses the existing Research graph-backtest request');
fail(isExecutionMutation('research','graph_backtest'),'graph research jobs are correctly marked mutations');
const graphInvalid=[
 {...graphPayload,strategy_id:'ema_cross_v1'},
 {...graphPayload,graph_signal:{...graphSignal,version:'unknown'}},
 {...graphPayload,graph_signal:{...graphSignal,target_if_true:2}},
 {...graphPayload,graph_signal:{...graphSignal,signal_step:'missing'}},
 {...graphPayload,graph_signal:{...graphSignal,missing:'buy'}},
 {...graphPayload,graph_signal:{...graphSignal,raw_source:'not_typed'}},
 {...graphPayload,graph_signal:{...graphSignal,graph:{...graphSignal.graph,steps:[...graphSignal.graph.steps,{id:'future',op:'forward_return_label',input:'close',period:3,when:'up'}]}}},
 {...graphPayload,graph_signal:{...graphSignal,graph:{...graphSignal.graph,steps:[{id:'change',op:'returns_series',input:'close',period:2},graphSignal.graph.steps[1]]}}},
 {...graphPayload,raw_rpc:'forbidden'},
];
for(const bad of graphInvalid)
 fail(!validTool('research',bad),'research graph rejects malformed or noncausal input before native dispatch');
payloadFixtures.push({tool:'research',action:'graph_backtest_causal',positive:graphPayload,negative:graphInvalid});
const pinnedInput={kind:'pinned_dataset',artifact_id:'sha256:'+'f'.repeat(64)};
const pinnedGraph={...graphPayload,input:pinnedInput,costs:{...graphPayload.costs,funding_mode:'zero_assumption'},data_mode:'counterfactual',instruments:['ETH-USDT']};
fail(validTool('research',pinnedGraph),'pinned OHLCV graph is callable through MCP');
for(const bad of [
 {...pinnedGraph,input:{...pinnedInput,artifact_id:'sha256:'+'F'.repeat(64)}},
 {...pinnedGraph,input:{...pinnedInput,from_account:'private'}},
 {...pinnedGraph,input:{kind:'unknown',artifact_id:pinnedInput.artifact_id}},
 {...pinnedGraph,instruments:['ETH-USDT','BTC-USDT']},
 {...pinnedGraph,costs:{...pinnedGraph.costs,funding_mode:'observed'}},
 {...pinnedGraph,data_mode:'historical_observed'},
])fail(!validTool('research',bad),'pinned graph rejects unverified or malformed source');
const gridSeed=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid')!.positive;
const quantileGraphSignal={...gridSeed.graph_signal,graph:{...quantileGraph,
 steps:[quantileGraph.steps[0],
  {id:'above_median',op:'greater_than_series',input:'close',other:'median'}],
 result_steps:['above_median']},signal_step:'above_median'};
const quantileGrid={...gridSeed,graph_signal:quantileGraphSignal,
 variants:[
  {id:'low',overrides:[{step_id:'median',parameter:{kind:'quantile_bps',value:0}}]},
  {id:'high',overrides:[{step_id:'median',parameter:{kind:'quantile_bps',value:10000}}]},
 ]};
fail(validTool('research',quantileGrid),
 'GraphGrid accepts typed 0 and 10000 quantile-bps overrides on the pinned graph');
payloadFixtures.push({tool:'research',action:'graph_grid_quantile_override',positive:quantileGrid,
 negative:[{...quantileGrid,variants:[{id:'bad',overrides:[
  {step_id:'median',parameter:{kind:'quantile_bps',value:10001}}]}]}]});
fail(validTool('research',{...pinnedGraph,graph_signal:quantileGraphSignal}),
 'Research graph_backtest accepts RollingQuantile via the unchanged causal graph route');
for(const invalid of [
 {...quantileGraph.steps[0],quantile_bps:10001},
 {...quantileGraph.steps[0],quantile_bps:5000.5},
 {...quantileGraph.steps[0],period:1},
 {id:'median',op:'rolling_mean',input:'close',period:5,quantile_bps:5000},
])fail(!validTool('research',{...pinnedGraph,graph_signal:{...quantileGraphSignal,
 graph:{...quantileGraphSignal.graph,steps:[invalid,quantileGraphSignal.graph.steps[1]]}}}),
 'Research graph_backtest rejects malformed quantile before native dispatch');
for(const override of [
 {step_id:'median',parameter:{kind:'quantile_bps',value:-1}},
 {step_id:'median',parameter:{kind:'quantile_bps',value:10001}},
 {step_id:'median',parameter:{kind:'quantile_bps',value:5000.5}},
 {step_id:'median',parameter:{kind:'quantile_bps',value:'5000'}},
 {step_id:'median',parameter:{kind:'quantile_bps',value:null}},
 {step_id:'median',parameter:{kind:'quantile_bps',value:NaN}},
 {step_id:'median',parameter:{kind:'quantile_bps',value:5000,raw_rpc:'forbidden'}},
 {step_id:'median',parameter:{kind:'period',value:1}},
 {step_id:'above_median',parameter:{kind:'quantile_bps',value:5000}},
 {step_id:'median',parameter:{kind:'quantile_bps_wrong',value:5000}},
 ])fail(!validTool('research',{...quantileGrid,variants:[{id:'bad',overrides:[override]}]}),
 'GraphGrid rejects out-of-range/non-integer quantiles and invalid override targets');
fail(!validTool('research',{...quantileGrid,variants:[
 {id:'first',overrides:[{step_id:'median',parameter:{kind:'quantile_bps',value:5000}}]},
 {id:'same_value',overrides:[{step_id:'median',parameter:{kind:'quantile_bps',value:5000}}]},
 ]}),'GraphGrid semantic fingerprint must include the typed quantile and reject duplicates');
const hundredVariants=Array.from({length:100},(_,i)=>({id:'candidate_'+i,
 overrides:[{step_id:'above',parameter:{kind:'threshold',value:i}}]}));
const hundredGraphGrid={...gridSeed,variants:hundredVariants};
fail(validTool('research',hundredGraphGrid),'100 finite typed graph variants accepted on one pinned source');
fail(isExecutionMutation('research','graph_grid'),'GraphGrid persists a job and must be an execution mutation');
fail(!isExecutionMutation('research','compare_results'),'comparing immutable results is strictly read-only');
const researchWire=(PUBLIC_TOOLS.find((tool:any)=>tool.name==='research') as any).inputSchema;
const researchPublished=resolvePublicSchema(researchWire,researchWire.$defs??{});
const hasRequired=(schema:any,field:string):boolean=>schema.required?.includes(field)===true||
 (schema.additionalProperties===false&&schema.minProperties===Object.keys(schema.properties??{}).length&&
  Object.hasOwn(schema.properties,field));
const publishedGraphGrid=researchPublished.oneOf.find((branch:any)=>branch.properties.action.const==='graph_grid');
const publishedCostStress=researchPublished.oneOf.find((branch:any)=>branch.properties.action.const==='graph_grid_cost_stress');
const publishedOosCostStress=researchPublished.oneOf.find((branch:any)=>branch.properties.action.const==='graph_grid_oos_cost_stress'||branch.properties.action.enum?.includes('graph_grid_oos_cost_stress'));
const publishedOosTemporal=researchPublished.oneOf.find((branch:any)=>branch.properties.action.const==='graph_grid_oos_temporal_attribution'||branch.properties.action.enum?.includes('graph_grid_oos_temporal_attribution'));
const publishedMultiOos=researchPublished.oneOf.find((branch:any)=>branch.properties.action.const==='graph_grid_oos_multi_period_robustness');
const publishedTransfer=researchPublished.oneOf.find((branch:any)=>branch.properties.action.const==='graph_grid_anchor_transfer');
const publishedPortfolioTransfer=researchPublished.oneOf.find((branch:any)=>
 branch.properties.action.const==='portfolio_anchor_transfer');
const publishedCompare=researchPublished.oneOf.find((branch:any)=>branch.properties.action.const==='compare_results');
// The published Research grid page deliberately compacts nested variants to
// fit tools/list; its exact native-dispatch schema remains strict and typed.
const strictGrid=ACTION_SCHEMAS.research.find((branch:any)=>branch.properties.action.const==='graph_grid')!;
const strictGridParameters=strictGrid.properties.variants.items.properties.overrides.items.properties.parameter.oneOf;
fail(strictGridParameters.some((branch:any)=>branch.properties.kind.const==='quantile_bps'&&
 branch.properties.value.type==='integer'&&branch.properties.value.minimum===0&&branch.properties.value.maximum===10000),
 'MCP admission schema includes bounded integer QuantileBps override');
fail(hasRequired(publishedGraphGrid,'input')&&hasRequired(publishedGraphGrid,'variants')&&
 publishedGraphGrid.properties.variants.type==='array'&&publishedGraphGrid.properties.variants.maxItems===100&&
 publishedCompare.properties.results.type==='array'&&publishedCompare.properties.results.maxItems===8,
 'published finite Grid and comparison envelopes retain required source and count bounds');
const strictPortfolioTransfer=ACTION_SCHEMAS.research.find((branch:any)=>
 branch.properties.action.const==='portfolio_anchor_transfer')!;
const strictTarget=strictPortfolioTransfer.properties.targets.items;
fail(hasRequired(publishedPortfolioTransfer,'anchor')&&
 hasRequired(publishedPortfolioTransfer,'targets')&&
 publishedPortfolioTransfer.properties.targets.minItems===2&&
 publishedPortfolioTransfer.properties.targets.maxItems===4&&
 strictPortfolioTransfer.additionalProperties===false&&
 strictPortfolioTransfer.properties.anchor.additionalProperties===false&&
 strictTarget.additionalProperties===false&&strictTarget.properties.primary.additionalProperties===false&&
 strictTarget.properties.secondary.additionalProperties===false&&
 strictTarget.properties.primary.properties.artifact_id.pattern==='^sha256:[0-9a-f]{64}$',
 'P1-C2 public two-to-four target envelope and native strict SHA-bound two-port schema');
fail(hasRequired(publishedCostStress,'idempotency_key')&&
 hasRequired(publishedCostStress,'source')&&
 hasRequired(publishedCostStress,'scenarios')&&
 publishedCostStress.properties.scenarios.type==='array'&&
 publishedCostStress.properties.scenarios.minItems===1&&
 publishedCostStress.properties.scenarios.maxItems===4,
 'published cost-stress request requires immutable source and four-scenario maximum');
fail(hasRequired(publishedOosCostStress,'idempotency_key')&&
 hasRequired(publishedOosCostStress,'source')&&
 !('scenarios' in publishedOosCostStress.properties)&&
 !('variants' in publishedOosCostStress.properties)&&
 !('costs' in publishedOosCostStress.properties),
 'published OOS cost-stress source-only request cannot tune holdout or costs');
fail(hasRequired(publishedOosTemporal,'idempotency_key')&&
 hasRequired(publishedOosTemporal,'source')&&
 !('segment_count' in publishedOosTemporal.properties)&&
 !('segments' in publishedOosTemporal.properties)&&
 !('scenarios' in publishedOosTemporal.properties)&&
 !('variants' in publishedOosTemporal.properties)&&
 !('costs' in publishedOosTemporal.properties)&&
 !('graph_signal' in publishedOosTemporal.properties),
 'published OOS temporal attribution has a fixed native policy and frozen source-only request');
fail(hasRequired(publishedMultiOos,'idempotency_key')&&
 hasRequired(publishedMultiOos,'sources')&&
 publishedMultiOos.properties.sources.type==='array'&&
 publishedMultiOos.properties.sources.minItems===2&&
 publishedMultiOos.properties.sources.maxItems===8&&
 !('weights' in publishedMultiOos.properties)&&
 !('segments' in publishedMultiOos.properties)&&
 !('variants' in publishedMultiOos.properties)&&
 !('scenarios' in publishedMultiOos.properties)&&
 !('costs' in publishedMultiOos.properties)&&
 !('selected_variant_id' in publishedMultiOos.properties),
 'published OOS multi-period contract accepts only SHA-bound sources, no post-hoc optimisation');
fail(hasRequired(publishedTransfer,'idempotency_key')&&
 hasRequired(publishedTransfer,'anchor')&&
 hasRequired(publishedTransfer,'targets')&&
 publishedTransfer.properties.anchor.type==='object'&&
 publishedTransfer.properties.targets.type==='array'&&
 publishedTransfer.properties.targets.minItems===1&&
 publishedTransfer.properties.targets.maxItems===8&&
 !('graph_signal' in publishedTransfer.properties)&&
 !('variants' in publishedTransfer.properties)&&
 !('scenarios' in publishedTransfer.properties)&&
 !('costs' in publishedTransfer.properties)&&
 !('selected_variant_id' in publishedTransfer.properties),
 'published anchor-transfer contract accepts only immutable source identities');
const fragmentStep=gridSeed.graph_signal.graph.steps[0];
const fragment={version:'okx.graph-fragment/v1',content_sha256:'sha256:'+'c'.repeat(64),steps:[fragmentStep]};
fail(validTool('research',{...gridSeed,fragment}),
 'versioned and source-compatible fragment can be used in a pinned graph grid');
const malformedGraphGrid=[
 {...gridSeed,input:undefined},
 {...gridSeed,input:{kind:'live_closed_candles'}},
 {...gridSeed,instruments:['ETH-USDT','BTC-USDT']},
 {...gridSeed,data_mode:'historical_observed'},
 {...gridSeed,costs:{...gridSeed.costs,funding_mode:'observed'}},
 {...gridSeed,variants:[]},
 {...hundredGraphGrid,variants:[...hundredVariants,hundredVariants[0]]},
 {...gridSeed,variants:[{id:'duplicate',overrides:gridSeed.variants[0].overrides},
   {id:'duplicate',overrides:[{step_id:'above',parameter:{kind:'threshold',value:1}}]}]},
 {...gridSeed,variants:[{id:'second',overrides:gridSeed.variants[0].overrides},gridSeed.variants[0]]},
 {...gridSeed,variants:[{id:'zero',overrides:[]}]},
 {...gridSeed,variants:[{id:'too_many',overrides:Array.from({length:9},(_,i)=>({step_id:'above',parameter:{kind:'threshold',value:i}}))}]},
 {...gridSeed,variants:[{id:'unknown_step',overrides:[{step_id:'missing',parameter:{kind:'period',value:3}}]}]},
 {...gridSeed,variants:[{id:'wrong_field',overrides:[{step_id:'above',parameter:{kind:'period',value:3}}]}]},
 {...gridSeed,variants:[{id:'forbidden',overrides:[{step_id:'average',parameter:{kind:'other',value:'close'}}]}]},
 {...gridSeed,variants:[{id:'zero_period',overrides:[{step_id:'average',parameter:{kind:'period',value:0}}]}]},
 {...gridSeed,variants:[{id:'str_threshold',overrides:[{step_id:'above',parameter:{kind:'threshold',value:'1'}}]}]},
 {...gridSeed,variants:[{id:'unknown_json',overrides:[{step_id:'average',parameter:{kind:'period',value:3,raw_rpc:'forbidden'}}]}]},
 {...gridSeed,variants:[{id:'twice',overrides:[{step_id:'average',parameter:{kind:'period',value:3}},
   {step_id:'average',parameter:{kind:'period',value:4}}]}]},
 {...gridSeed,graph_signal:{...gridSeed.graph_signal,graph:{...gridSeed.graph_signal.graph,
  steps:[...gridSeed.graph_signal.graph.steps,{id:'future',op:'forward_return_label',input:'close',period:2,when:'above'}]}}},
 {...gridSeed,fragment:{...fragment,version:'future'}},
 {...gridSeed,fragment:{...fragment,content_sha256:'sha256:'+'F'.repeat(64)}},
 {...gridSeed,fragment:{...fragment,steps:[{...fragmentStep,period:3}]}},
 {...gridSeed,fragment:{...fragment,steps:[fragmentStep,fragmentStep]}},
 {...hundredGraphGrid,end_ms:60000*1000000},
 {...gridSeed,raw_rpc:'forbidden'},
];
for(const [i,bad] of malformedGraphGrid.entries())
 fail(!validTool('research',bad),`pinned GraphGrid rejects malformed source/fragment/typed override case ${i}`);
const compareSeed=payloadFixtures.find(x=>x.tool==='research'&&x.action==='compare_results')!.positive;
fail(validTool('research',compareSeed),'two immutable results are comparable through strict MCP schema');
for(const [i,bad] of [
 {...compareSeed,results:[]},
 {...compareSeed,results:compareSeed.results.slice(0,1)},
 {...compareSeed,results:Array.from({length:9},(_,i)=>({job_id:String(i).repeat(64),result_id:'sha256:'+String(i).repeat(64)}))},
 {...compareSeed,results:[compareSeed.results[0],compareSeed.results[0]]},
 {...compareSeed,results:[{...compareSeed.results[0],job_id:'invalid'},compareSeed.results[1]]},
 {...compareSeed,results:[{...compareSeed.results[0],result_id:'sha256:'+'F'.repeat(64)},compareSeed.results[1]]},
 {...compareSeed,results:[{...compareSeed.results[0],account:'private'},compareSeed.results[1]]},
 {...compareSeed,idempotency_key:'forbidden'},
].entries())fail(!validTool('research',bad),`CompareResults rejects untyped or duplicate references ${i}`);
const eventStudyFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='event_study')!;
const eventStudyRequest=eventStudyFixture.positive;
const compactResearch=PUBLIC_TOOLS.find((tool:any)=>tool.name==='research') as any;
const sharedStudyBranch=compactResearch.inputSchema.oneOf.find((branch:any)=>
 branch.properties.action.enum?.includes('graph_grid_oos_temporal_attribution'));
fail(sharedStudyBranch?.properties.action.enum.includes('graph_grid_oos_cost_stress')&&
 sharedStudyBranch.additionalProperties===false&&sharedStudyBranch.minProperties===3,
 'identical closed Research argument contracts share one discriminator union');
fail(isExecutionMutation('research','event_study'),'independent event study uses existing durable job admission');
for(const instrument of ['BTC-USDT-SWAP','BTC-USD_UM-261225'])
 fail(validTool('research',{...eventStudyRequest,dataset:{...eventStudyRequest.dataset,instrument}}),
  'event study uses the shared analytical product contract');
for(const change of [
 {data_mode:'historical_observed'},
 {account:'forbidden'},
 {dataset:{...eventStudyRequest.dataset,instrument:'BTC-BTC-SWAP'}},
 {dataset:{...eventStudyRequest.dataset,end_ms:100001}},
 {dataset:{...eventStudyRequest.dataset,end_ms:10001*3600000}},
 {study:{...eventStudyRequest.study,horizon_bars:0}},
 {study:{...eventStudyRequest.study,target_if_true:1}},
 {study:{...eventStudyRequest.study,graph:{...eventStudyRequest.study.graph,result_steps:['ratio','event']}}},
 {study:{...eventStudyRequest.study,graph:{...eventStudyRequest.study.graph,steps:[
  ...eventStudyRequest.study.graph.steps,{id:'future',op:'forward_return_label',input:'close',when:'event',period:1}
 ]}}},
 {study:{...eventStudyRequest.study,graph:{...eventStudyRequest.study.graph,steps:[
  {id:'invalid',op:'lag',input:'close'}
 ]}}},
])fail(!validTool('research',{...eventStudyRequest,...change}),'event study rejects untyped or noncausal request');
const joint=payloadFixtures.find(x=>x.tool==='research'&&x.action==='joint_analysis')!.positive;
fail(validTool('research',joint),'P1-A joint descriptive study is strictly typed');
fail(isExecutionMutation('research','joint_analysis'),'durable joint study is a Research job');
const modified=(port:any,change:Record<string,unknown>)=>({...port,...change});
for(const bad of [
 {...joint,primary:modified(joint.primary,{instrument:'BTC-USDT-SWAP'})},
 {...joint,primary:modified(joint.primary,{instrument:'BTC-BTC'})},
 {...joint,secondary:modified(joint.secondary,{instrument:'ETH-USDC'})},
 {...joint,primary:modified(joint.primary,{artifact_id:'sha256:'+'A'.repeat(64)})},
 {...joint,primary:modified(joint.primary,{end_ms:100001})},
 {...joint,primary:modified(joint.primary,{timeframe_ms:1})},
 {...joint,primary:modified(joint.primary,{private_account:'invalid'})},
 {...joint,join:{kind:'last_completed',max_age_ms:0}},
 {...joint,join:{kind:'last_completed',max_age_ms:604800001}},
 {...joint,join:{kind:'last_completed',max_age_ms:60000,forward_fill:true}},
 {...joint,data_mode:'historical_observed'},
])fail(!validTool('research',bad),'joint port rejects unsupported product, unit, availability or source');
fail(validTool('research',{...joint,join:{kind:'last_completed',max_age_ms:60000}}),
 'bounded asof accepts explicit freshness');
// P1-A2: two distinct native OHLCV grids each run the SAME typed graph
// machinery, after which only an explicit Boolean/Event output may cross
// the closed-time boundary. A target position is never accepted as a predicate.
const jointStudyFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='joint_graph_study')!;
const nativeSecondaryGraph={...graphSignal,graph:{version:'okx.market.composition/v1',steps:[
 {id:'native_ema',op:'ema_series',input:'close',period:2},
 {id:'native_trend',op:'greater_than_series',input:'close',other:'native_ema'},
],result_steps:['native_trend']},signal_step:'native_trend'};
const jointGraphStudy={...jointStudyFixture.positive,
 primary:{...joint.primary,instrument:'ETH-USDT',timeframe_ms:300000,end_ms:10500000},
 secondary:{...joint.secondary,instrument:'BTC-USDT',timeframe_ms:3600000,end_ms:10800000},
 join:{kind:'last_completed',max_age_ms:600000},
 primary_graph:graphSignal,secondary_graph:nativeSecondaryGraph,
 gate:'and',data_mode:'counterfactual'};
fail(validTool('research',jointGraphStudy),'P1-A2 strict native source graph pair accepted');
fail(validTool('research',{...jointGraphStudy,gate:'or',join:{kind:'exact_closed'}}),
 'P1-A2 exact join and strictly typed OR accepted');
fail(isExecutionMutation('research','joint_graph_study'),
 'durable P1-A2 graph study uses the existing Research job authority');
const badJointGraph=[
 {...jointGraphStudy,primary_graph:{...graphSignal,target_if_true:-1}},
 {...jointGraphStudy,secondary_graph:{...nativeSecondaryGraph,target_if_false:-1}},
 {...jointGraphStudy,secondary_graph:{...nativeSecondaryGraph,missing:'flat'}},
 {...jointGraphStudy,primary_graph:{...graphSignal,signal_step:'missing'}},
 {...jointGraphStudy,primary_graph:{...graphSignal,raw_rpc:'opaque'}},
 {...jointGraphStudy,secondary_graph:{...nativeSecondaryGraph,graph:{...nativeSecondaryGraph.graph,
  steps:[...nativeSecondaryGraph.graph.steps,{id:'future',op:'forward_return_label',input:'close',period:1,when:'native_trend'}]}}},
 {...jointGraphStudy,secondary:{...jointGraphStudy.secondary,instrument:'BTC-USDC'}},
 {...jointGraphStudy,secondary:{...jointGraphStudy.secondary,instrument:'BTC-USDT-SWAP'}},
 {...jointGraphStudy,secondary:{...jointGraphStudy.secondary,end_ms:10800001}},
 {...jointGraphStudy,primary:{...jointGraphStudy.primary,artifact_id:'sha256:'+'F'.repeat(64)}},
 {...jointGraphStudy,join:{kind:'last_completed',max_age_ms:0}},
 {...jointGraphStudy,gate:'multiply_prices'},
 {...jointGraphStudy,data_mode:'historical_observed'},
 {...jointGraphStudy,account:'forbidden'},
];
for(const [index,bad] of badJointGraph.entries())
 fail(!validTool('research',bad),`P1-A2 rejects unverified, noncausal or untyped graph/source case ${index}`);
jointStudyFixture.positive=jointGraphStudy;
// The richer refusals run above; keep the golden fixture compact with its
// three standard negative cases instead of serializing fourteen full graphs.
// P1-B1 shares the pinned SPOT cash ledger and cannot silently borrow, short,
// trade on an unknown signal, read future bars or spend OOS to fit weights.
const portfolioFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='portfolio_backtest')!;
const portfolioBacktest=portfolioFixture.positive;
const gatePortfolioFixture=payloadFixtures.find(x=>x.tool==='research'&&
 x.action==='joint_gate_portfolio_backtest')!;
const gatePortfolio=gatePortfolioFixture.positive;
fail(validTool('research',gatePortfolio),
 'P1-D1 one causal gate controls two shared-cash SPOT allocations');
fail(isExecutionMutation('research','joint_gate_portfolio_backtest'),
 'P1-D1 models immutable Research-only portfolio evidence');
fail(validTool('research',{...gatePortfolio,gate:'or',
 targets:{on_true:{primary_bps:0,secondary_bps:0},
  on_false:{primary_bps:5000,secondary_bps:5000}}}),
 'P1-D1 supports OR, all-cash gate true and fully invested gate false');
const gatePortfolioInvalid=[
 {...gatePortfolio,gate:'xor'},
 {...gatePortfolio,gate:'and',join:{kind:'exact_closed'}},
 {...gatePortfolio,targets:{...gatePortfolio.targets,
  on_true:{primary_bps:7000,secondary_bps:3001}}},
 {...gatePortfolio,targets:{...gatePortfolio.targets,
  on_false:{primary_bps:2500.5,secondary_bps:2500}}},
 {...gatePortfolio,targets:{...gatePortfolio.targets,
  on_true:{primary_bps:10001,secondary_bps:0}}},
 {...gatePortfolio,targets:{...gatePortfolio.targets,
  on_false:{primary_bps:-1,secondary_bps:0}}},
 {...gatePortfolio,targets:{on_true:{primary_bps:5000,secondary_bps:4000}}},
 {...gatePortfolio,targets:{...gatePortfolio.targets,on_true:{...gatePortfolio.targets.on_true,
  quote_cash_bps:0}}},
 {...gatePortfolio,primary:{...gatePortfolio.primary,
  artifact_id:gatePortfolio.secondary.artifact_id}},
 {...gatePortfolio,primary:gatePortfolio.secondary},
 {...gatePortfolio,secondary:{...gatePortfolio.secondary,instrument:'ETH-USDC'}},
 {...gatePortfolio,secondary:{...gatePortfolio.secondary,instrument:'ETH-USDT-SWAP'}},
 {...gatePortfolio,secondary:{...gatePortfolio.secondary,timeframe_ms:300000}},
 {...gatePortfolio,secondary:{...gatePortfolio.secondary,start_ms:60000}},
 {...gatePortfolio,secondary:{...gatePortfolio.secondary,end_ms:121*60000}},
 {...gatePortfolio,primary:{...gatePortfolio.primary,end_ms:8193*60000},
  secondary:{...gatePortfolio.secondary,end_ms:8193*60000}},
 {...gatePortfolio,primary_graph:{...gatePortfolio.primary_graph,target_if_true:-1}},
 {...gatePortfolio,secondary_graph:{...gatePortfolio.secondary_graph,missing:'flat'}},
 {...gatePortfolio,secondary_graph:{...gatePortfolio.secondary_graph,
  graph:{...gatePortfolio.secondary_graph.graph,
   steps:[{id:'future',op:'forward_return_label',input:'close',period:1,when:'above'}]}}},
 {...gatePortfolio,rules:{...gatePortfolio.rules,secondary_lot_size:'0'}},
 {...gatePortfolio,costs:{...gatePortfolio.costs,maker_fee_bps:1}},
 {...gatePortfolio,costs:{...gatePortfolio.costs,slippage_bps:10000}},
 {...gatePortfolio,costs:{...gatePortfolio.costs,funding_mode:'observed'}},
 {...gatePortfolio,data_mode:'historical_observed'},
 {...gatePortfolio,account:'live_account'},
 {...gatePortfolio,real_order:true},
];
for(const [index,bad] of gatePortfolioInvalid.entries())
 fail(!validTool('research',bad),
  `P1-D1 rejects invalid causal gate, pinned port, cash weight or finance authority ${index}`);
// The semantic negatives execute above; persist only the three standard
// request-shape denials in the reproducible cross-language golden fixture.
fail(validTool('research',portfolioBacktest),'P1-B1 two pinned sources and bounded quote-cash weights admitted');
fail(isExecutionMutation('research','portfolio_backtest'),'P1-B1 enqueues a Research-only job');
const fullPortfolio={...portfolioBacktest,
 primary_weights:{on_true_bps:7000,on_false_bps:4000},
 secondary_weights:{on_true_bps:3000,on_false_bps:3000}};
fail(validTool('research',fullPortfolio),'P1-B1 permits exact fully allocated cash budget');
fail(validTool('research',{...portfolioBacktest,costs:{...portfolioBacktest.costs,
 maker_fee_bps:0,taker_fee_bps:10000,slippage_bps:9999}}),
 'P1-B1 permits checked positive sell price and bounded full-fee stress');
for(const [index,bad] of [
 {...portfolioBacktest,primary:portfolioBacktest.secondary},
 {...portfolioBacktest,secondary:{...portfolioBacktest.secondary,instrument:'ETH-USDC'}},
 {...portfolioBacktest,secondary:{...portfolioBacktest.secondary,instrument:'ETH-USDT-SWAP'}},
 {...portfolioBacktest,secondary:{...portfolioBacktest.secondary,timeframe_ms:300000}},
 {...portfolioBacktest,secondary:{...portfolioBacktest.secondary,start_ms:60000}},
 {...portfolioBacktest,secondary:{...portfolioBacktest.secondary,end_ms:7140000}},
 {...portfolioBacktest,primary:{...portfolioBacktest.primary,end_ms:8193*60000},
  secondary:{...portfolioBacktest.secondary,end_ms:8193*60000}},
 {...portfolioBacktest,primary_weights:{on_true_bps:7001,on_false_bps:0},
  secondary_weights:{on_true_bps:3000,on_false_bps:0}},
 {...portfolioBacktest,primary_weights:{on_true_bps:10001,on_false_bps:0}},
 {...portfolioBacktest,secondary_weights:{on_true_bps:0,on_false_bps:-1}},
 {...portfolioBacktest,primary_graph:{...portfolioBacktest.primary_graph,target_if_true:-1}},
 {...portfolioBacktest,primary_graph:{...portfolioBacktest.primary_graph,missing:'flat'}},
 {...portfolioBacktest,primary_graph:{...portfolioBacktest.primary_graph,graph:{...portfolioBacktest.primary_graph.graph,
  steps:[{id:'future',op:'forward_return_label',input:'close',period:1,when:'above'}]}}},
 {...portfolioBacktest,rules:{...portfolioBacktest.rules,primary_lot_size:'0'}},
 {...portfolioBacktest,rules:{...portfolioBacktest.rules,min_notional_quote:'-1'}},
 {...portfolioBacktest,rules:{...portfolioBacktest.rules,secondary_lot_size:'1e-3'}},
 {...portfolioBacktest,rules:{...portfolioBacktest.rules,minimum_fee:'0.01'}},
 {...portfolioBacktest,costs:{...portfolioBacktest.costs,funding_mode:'observed'}},
 {...portfolioBacktest,costs:{...portfolioBacktest.costs,slippage_bps:10000}},
 {...portfolioBacktest,costs:{...portfolioBacktest.costs,taker_fee_bps:10000.001}},
 {...portfolioBacktest,costs:{...portfolioBacktest.costs,maker_fee_bps:1}},
 {...portfolioBacktest,costs:{...portfolioBacktest.costs,maker_fee_bps:10001}},
 {...portfolioBacktest,data_mode:'historical_observed'},
 {...portfolioBacktest,account:'private'},
 {...portfolioBacktest,real_order:true},
].entries())fail(!validTool('research',bad),`P1-B1 strict model/source/weights/resources negative ${index}`);
// P1-C1 is an opt-in expanding validation of exactly the same immutable
// two-source SPOT ledger. The original request remains valid unchanged;
// candidates vary only target weights, not sources, causal graph or costs.
const portfolioValidation={...portfolioBacktest,
 primary:{...portfolioBacktest.primary,end_ms:300*60000},
 secondary:{...portfolioBacktest.secondary,end_ms:300*60000},
 validation:{kind:'expanding_walk_forward',train_fraction_bps:7000,folds:3,
  candidates:[{id:'eth-bias',primary_weights:{on_true_bps:3000,on_false_bps:0},
   secondary_weights:{on_true_bps:6000,on_false_bps:0}}]}};
fail(validTool('research',portfolioValidation),'P1-C1 native weight-selection plus chronological folds admitted');
fail(validTool('research',{...portfolioValidation,validation:{...portfolioValidation.validation,
 candidates:[{id:'balanced',primary_weights:{on_true_bps:5000,on_false_bps:0},
 secondary_weights:{on_true_bps:5000,on_false_bps:0}}]}}),
 'P1-C1 accepts an exactly 100% allocated candidate');
const otherCandidate={id:'cash-more',primary_weights:{on_true_bps:2000,on_false_bps:0},
 secondary_weights:{on_true_bps:2000,on_false_bps:0}};
const validationNegative=[
 {...portfolioValidation,validation:{...portfolioValidation.validation,kind:'rolling_in_sample'}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,train_fraction_bps:4999}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,train_fraction_bps:9001}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,folds:1}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,folds:5}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,candidates:[]}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,
  candidates:Array(8).fill(otherCandidate)}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,
  candidates:[{...otherCandidate,id:'base'}]}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,
  candidates:[{...otherCandidate,id:'Uppercase'}]}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,
  candidates:[otherCandidate,{...otherCandidate}]}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,
  candidates:[otherCandidate,{...otherCandidate,id:'same-weights'}]}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,
  candidates:[{...otherCandidate,id:'same-as-base',
   primary_weights:portfolioValidation.primary_weights,
   secondary_weights:portfolioValidation.secondary_weights}]}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,
  candidates:[{...otherCandidate,primary_weights:{on_true_bps:9000,on_false_bps:0},
   secondary_weights:{on_true_bps:9000,on_false_bps:0}}]}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,
  candidates:[{...otherCandidate,primary_weights:{on_true_bps:10001,on_false_bps:0}}]}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,account:'forbidden'}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,
  candidates:[{...otherCandidate,trade:true}]}},
 {...portfolioValidation,primary:{...portfolioValidation.primary,end_ms:120*60000},
  secondary:{...portfolioValidation.secondary,end_ms:120*60000}},
 {...portfolioValidation,costs:{...portfolioValidation.costs,taker_fee_bps:9995}},
 {...portfolioValidation,costs:{...portfolioValidation.costs,slippage_bps:9995}},
 {...portfolioValidation,validation:{...portfolioValidation.validation,
  candidates:[otherCandidate],future_label_horizon_bars:2}},
];
for(const [index,bad] of validationNegative.entries())
 fail(!validTool('research',bad),`P1-C1 rejects lookahead, selection abuse, duplicate or unsafe budget ${index}`);
payloadFixtures.push({tool:'research',action:'portfolio_backtest_expanding_walk_forward',
 positive:portfolioValidation,negative:[validationNegative[0],validationNegative[9],validationNegative[16]]});
// Edge admits the raw chronological grid at the minimum; Research then checks
// that at least 60 *effective* training bars survive native graph warmup and
// returns a typed semantic error if they do not. That distinction is intentional.
fail(validTool('research',{...portfolioValidation,
 primary:{...portfolioValidation.primary,end_ms:120*60000},
 secondary:{...portfolioValidation.secondary,end_ms:120*60000},
 validation:{...portfolioValidation.validation,train_fraction_bps:5000,folds:2}}),
 'P1-C1 Edge syntax admits 60 raw train bars; native graph warmup is checked separately');
// P1-A3: a return residual is a descriptive dimensionless Ratio, not a BTC
// price minus an ETH price, fitted OLS beta, or a tradable two-leg portfolio.
const pairFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='pair_residual_study')!;
const pairResidual={...pairFixture.positive,
 primary:{...joint.primary,instrument:'ETH-USDT',timeframe_ms:300000,end_ms:10500000},
 secondary:{...joint.secondary,instrument:'BTC-USDT',timeframe_ms:300000,end_ms:10500000},
 model:{kind:'fixed_return_beta',beta:2},data_mode:'counterfactual'};
fail(validTool('research',pairResidual),'P1-A3 explicit dimensionless fixed-beta native return residual is callable');
fail(isExecutionMutation('research','pair_residual_study'),'P1-A3 native job is durable Research only');
for(const [index,bad] of [
 {...pairResidual,secondary:modified(pairResidual.secondary,{timeframe_ms:3600000,end_ms:10800000})},
 {...pairResidual,secondary:modified(pairResidual.secondary,{instrument:'BTC-USDC'})},
 {...pairResidual,secondary:modified(pairResidual.secondary,{instrument:'BTC-USDT-SWAP'})},
 {...pairResidual,secondary:modified(pairResidual.secondary,{artifact_id:'sha256:'+'F'.repeat(64)})},
 {...pairResidual,secondary:modified(pairResidual.secondary,{start_ms:1})},
 {...pairResidual,primary:modified(pairResidual.primary,{end_ms:10500001})},
 {...pairResidual,model:{kind:'ols_in_sample',beta:2}},
 {...pairResidual,model:{kind:'fixed_return_beta',beta:1001}},
 {...pairResidual,model:{kind:'fixed_return_beta',beta:-1001}},
 {...pairResidual,model:{kind:'fixed_return_beta',beta:Number.NaN}},
 {...pairResidual,model:{kind:'fixed_return_beta',beta:Infinity}},
 {...pairResidual,model:{kind:'fixed_return_beta',beta:'2'}},
 {...pairResidual,model:{kind:'fixed_return_beta',beta:2,price_spread:true}},
 {...pairResidual,join:{kind:'last_completed',max_age_ms:60000}},
 {...pairResidual,join:{kind:'exact_closed'}},
 {...pairResidual,data_mode:'historical_observed'},
 {...pairResidual,trading_authority:true},
].entries())fail(!validTool('research',bad),`P1-A3 refuses invalid pair/model/availability/price join ${index}`);
fail(validTool('research',{...pairResidual,model:{kind:'fixed_return_beta',beta:0}}),
 'P1-A3 accepts explicit zero-beta primary-return baseline');
fail(validTool('research',{...pairResidual,secondary:modified(pairResidual.secondary,{start_ms:300000})}),
 'P1-A3 allows shifted native overlap but refuses non-exact joins');
pairFixture.positive=pairResidual;
// P1-A3b is the same Research action with an explicitly versioned, causal
// train-prefix model; the native service performs the numerical fit.
const trainPrefixPair={...pairResidual,
 primary:{...pairResidual.primary,end_ms:21_600_000},
 secondary:{...pairResidual.secondary,end_ms:21_600_000},
 model:{kind:'train_prefix_return_ols_v1',train_fraction_bps:7000}};
for(const fraction of [5000,7000,9000])
 fail(validTool('research',{...trainPrefixPair,model:{...trainPrefixPair.model,train_fraction_bps:fraction}}),
  `P1-A3b admits explicit train-only fraction ${fraction}`);
const badTrainPrefixPairs=[
 {...trainPrefixPair,model:{...trainPrefixPair.model,train_fraction_bps:4999}},
 {...trainPrefixPair,model:{...trainPrefixPair.model,train_fraction_bps:9001}},
 {...trainPrefixPair,model:{...trainPrefixPair.model,train_fraction_bps:7000.5}},
 {...trainPrefixPair,model:{...trainPrefixPair.model,train_fraction_bps:'7000'}},
 {...trainPrefixPair,model:{...trainPrefixPair.model,beta:1}},
 {...trainPrefixPair,model:{kind:'train_prefix_return_ols_v1'}},
 {...trainPrefixPair,primary:{...trainPrefixPair.primary,end_ms:12_000_000},
   secondary:{...trainPrefixPair.secondary,end_ms:12_000_000},
   model:{...trainPrefixPair.model,train_fraction_bps:5000}},
 {...trainPrefixPair,model:{kind:'price_spread_ols',train_fraction_bps:7000}},
];
for(const [index,bad] of badTrainPrefixPairs.entries())
 fail(!validTool('research',bad),`P1-A3b refuses untyped, impossible or future-leaking fit ${index}`);
payloadFixtures.push({tool:'research',action:'pair_residual_study_train_prefix_ols_v1',
 positive:trainPrefixPair,negative:badTrainPrefixPairs.slice(0,3)});
// P1-A3c: diagnostics are opt-in and have a distinct versioned result.
// The preexisting train-prefix payload is unchanged, and this strict model
// cannot request a full-sample refit, price cointegration or trade execution.
const diagnosticsPair={...trainPrefixPair,
 model:{kind:'train_prefix_return_ols_diagnostics_v1',train_fraction_bps:7000}};
for(const fraction of [5000,7000,9000])
 fail(validTool('research',{...diagnosticsPair,model:{...diagnosticsPair.model,train_fraction_bps:fraction}}),
  `P1-A3c admits explicit diagnostic train-only fraction ${fraction}`);
const badDiagnosticPairs=[
 {...diagnosticsPair,model:{...diagnosticsPair.model,train_fraction_bps:4999}},
 {...diagnosticsPair,model:{...diagnosticsPair.model,train_fraction_bps:9001}},
 {...diagnosticsPair,model:{...diagnosticsPair.model,train_fraction_bps:7000.5}},
 {...diagnosticsPair,model:{...diagnosticsPair.model,train_fraction_bps:'7000'}},
 {...diagnosticsPair,model:{...diagnosticsPair.model,price_cointegration:true}},
 {...diagnosticsPair,model:{kind:'train_prefix_return_ols_diagnostics_v1'}},
 {...diagnosticsPair,primary:{...diagnosticsPair.primary,end_ms:12_000_000},
   secondary:{...diagnosticsPair.secondary,end_ms:12_000_000},
   model:{...diagnosticsPair.model,train_fraction_bps:5000}},
 {...diagnosticsPair,model:{kind:'train_prefix_return_ols_diagnostics_full_sample_v1',train_fraction_bps:7000}},
 {...diagnosticsPair,trading_authority:true},
];
for(const [index,bad] of badDiagnosticPairs.entries())
 fail(!validTool('research',bad),`P1-A3c rejects invalid, untyped, impossible or trading diagnostic ${index}`);
payloadFixtures.push({tool:'research',action:'pair_residual_study_train_prefix_ols_diagnostics_v1',
 positive:diagnosticsPair,negative:badDiagnosticPairs.slice(0,3)});
// P1-A3c2: time-ordered, expanding OLS re-fits. Each later fold may learn
// from earlier holdout history, never from its own or subsequent rows.
// This remains contemporaneous return explanation, not a pre-close signal.
const walkForwardPair={...trainPrefixPair,
 primary:{...trainPrefixPair.primary,end_ms:360_000_000},
 secondary:{...trainPrefixPair.secondary,end_ms:360_000_000},
 model:{kind:'expanding_walk_forward_return_ols_v1',train_fraction_bps:7000,folds:4}};
for(const fraction of [5000,7000,9000])for(const folds of [2,3,4])
 fail(validTool('research',{...walkForwardPair,model:{...walkForwardPair.model,train_fraction_bps:fraction,folds}}),
  `P1-A3c2 admits native chronological bps=${fraction}, folds=${folds}`);
const badWalkForwardPairs=[
 {...walkForwardPair,model:{...walkForwardPair.model,train_fraction_bps:4999}},
 {...walkForwardPair,model:{...walkForwardPair.model,train_fraction_bps:9001}},
 {...walkForwardPair,model:{...walkForwardPair.model,folds:5}},
 {...walkForwardPair,model:{...walkForwardPair.model,folds:1}},
 {...walkForwardPair,model:{...walkForwardPair.model,folds:'4'}},
 {...walkForwardPair,model:{...walkForwardPair.model,folds:2.5}},
 {...walkForwardPair,model:{...walkForwardPair.model,folds:4,trade:true}},
 {...walkForwardPair,primary:{...walkForwardPair.primary,end_ms:12_000_000},
   secondary:{...walkForwardPair.secondary,end_ms:12_000_000},
   model:{...walkForwardPair.model,train_fraction_bps:5000,folds:2}},
 {...walkForwardPair,primary:{...walkForwardPair.primary,end_ms:24_000_000},
   secondary:{...walkForwardPair.secondary,end_ms:24_000_000},
   model:{...walkForwardPair.model,train_fraction_bps:7000,folds:2}},
 {...walkForwardPair,model:{kind:'expanding_walk_forward_return_ols_v1',train_fraction_bps:7000}},
 {...walkForwardPair,join:{kind:'last_completed',max_age_ms:300000}},
 {...walkForwardPair,trading_authority:true},
];
for(const [index,bad] of badWalkForwardPairs.entries())
 fail(!validTool('research',bad),`P1-A3c2 refuses untyped, impossible or trading fold ${index}`);
payloadFixtures.push({tool:'research',action:'pair_residual_study_expanding_walk_forward_v1',
 positive:walkForwardPair,negative:[badWalkForwardPairs[2],badWalkForwardPairs[7],badWalkForwardPairs[8]]});
// P1-A3c3: strict fraction-major / fold-minor sensitivity matrix. Only the
// immutable native Research owner evaluates the eight-or-fewer configurations.
const sensitivityPair={...walkForwardPair,model:{kind:'sensitivity_walk_forward_v1',
 fraction_start_bps:6000,fraction_step_bps:1000,fraction_count:2,folds_start:2,folds_count:2}};
fail(validTool('research',sensitivityPair),'P1-A3c3 bounded 2x2 sensitivity grid accepted');
for(const config of [
 {fraction_start_bps:5000,fraction_step_bps:0,fraction_count:1,folds_start:2,folds_count:1},
 {fraction_start_bps:6000,fraction_step_bps:500,fraction_count:3,folds_start:2,folds_count:2},
 {fraction_start_bps:5000,fraction_step_bps:500,fraction_count:4,folds_start:2,folds_count:2},
])fail(validTool('research',{...sensitivityPair,model:{kind:'sensitivity_walk_forward_v1',...config}}),
 'P1-A3c3 accepts deterministic typed grids with 1..8 configurations');
const sensitivityNegatives=[
 {...sensitivityPair,model:{...sensitivityPair.model,fraction_count:0}},
 {...sensitivityPair,model:{...sensitivityPair.model,fraction_count:5}},
 {...sensitivityPair,model:{...sensitivityPair.model,folds_count:0}},
 {...sensitivityPair,model:{...sensitivityPair.model,fraction_count:3,folds_count:3}},
 {...sensitivityPair,model:{...sensitivityPair.model,fraction_step_bps:0}},
 {...sensitivityPair,model:{...sensitivityPair.model,fraction_count:1}},
 {...sensitivityPair,model:{...sensitivityPair.model,fraction_start_bps:9000}},
 {...sensitivityPair,model:{...sensitivityPair.model,folds_start:4}},
 {...sensitivityPair,model:{...sensitivityPair.model,folds_count:'2'}},
 {...sensitivityPair,model:{...sensitivityPair.model,fraction_start_bps:6000.5}},
 {...sensitivityPair,model:{...sensitivityPair.model,trade:true}},
 {...sensitivityPair,primary:{...sensitivityPair.primary,end_ms:24_000_000},
  secondary:{...sensitivityPair.secondary,end_ms:24_000_000}},
 {...sensitivityPair,primary:{...sensitivityPair.primary,timeframe_ms:60_000,end_ms:30_000_000_000},
  secondary:{...sensitivityPair.secondary,timeframe_ms:60_000,end_ms:30_000_000_000},
  model:{...sensitivityPair.model,fraction_start_bps:5000,fraction_step_bps:500,
   fraction_count:4,folds_start:3,folds_count:2}},
 {...sensitivityPair,data_mode:'historical_observed'},
];
for(const [index,bad] of sensitivityNegatives.entries())
 fail(!validTool('research',bad),`P1-A3c3 rejects noncanonical/impossible/overbudget/untyped sensitivity ${index}`);
payloadFixtures.push({tool:'research',action:'pair_residual_study_sensitivity_walk_forward_v1',
 positive:sensitivityPair,negative:sensitivityNegatives});
// Lag-one return features are known only after the *previous* close; native
// train needs >=33 bars and holdout >=30. No current-close predictor is legal.
const laggedPair={...walkForwardPair,model:{kind:'lagged_return_ols_v1',train_fraction_bps:7000}};
fail(validTool('research',laggedPair),'P1-A3c3 causal lagged-return OLS accepted');
const laggedNegatives=[
 {...laggedPair,model:{kind:'lagged_return_ols_v1'}},
 {...laggedPair,model:{...laggedPair.model,train_fraction_bps:4999}},
 {...laggedPair,model:{...laggedPair.model,train_fraction_bps:9001}},
 {...laggedPair,model:{...laggedPair.model,train_fraction_bps:'7000'}},
 {...laggedPair,model:{...laggedPair.model,predictor_lag_bars:0}},
 {...laggedPair,model:{...laggedPair.model,feature_available_at:'current_close'}},
 {...laggedPair,model:{...laggedPair.model,trade:true}},
 {...laggedPair,primary:{...laggedPair.primary,end_ms:19_200_000},
  secondary:{...laggedPair.secondary,end_ms:19_200_000},
  model:{...laggedPair.model,train_fraction_bps:5000}},
 {...laggedPair,primary:{...laggedPair.primary,end_ms:30_000_000},
  secondary:{...laggedPair.secondary,end_ms:30_000_000},
  model:{...laggedPair.model,train_fraction_bps:9000}},
 {...laggedPair,data_mode:'historical_observed'},
];
for(const [index,bad] of laggedNegatives.entries())
 fail(!validTool('research',bad),`P1-A3c3 refuses invalid/pre-close-leaking lagged model ${index}`);
const minimumLagged={...laggedPair,
 primary:{...laggedPair.primary,end_ms:19_800_000},
 secondary:{...laggedPair.secondary,end_ms:19_800_000},
 model:{kind:'lagged_return_ols_v1',train_fraction_bps:5000}};
fail(validTool('research',minimumLagged),'P1-A3c3 accepts minimum 33 train + 33 holdout native bars');
payloadFixtures.push({tool:'research',action:'pair_residual_study_lagged_return_ols_v1',
 positive:laggedPair,negative:laggedNegatives});
// Public acceptance must not promise unsupported live strategy versions/bounds.
const liveCreate=payloadFixtures.find(x=>x.tool==='strategies'&&x.action==='create')!.positive;
const liveUpdate=payloadFixtures.find(x=>x.tool==='strategies'&&x.action==='update')!.positive;
for(const [action,valid]of [['create',liveCreate],['update',liveUpdate]] as const){
 fail(validTool('strategies',valid),`valid strategy ${action} accepted`);
 fail(!validTool('strategies',{...valid,parameters:{fast:1,slow:1001}}),`strategy ${action} slow upper bound`);
 fail(!validTool('strategies',{...valid,parameters:{fast:1000,slow:1000}}),`strategy ${action} fast upper bound`);
}
fail(!validTool('strategies',{...liveCreate,version:2}),'only live strategy definition v1 supported');
const enginePlan={
 steps:[{op:'close'},{op:'rolling_mean',input:0,period:3},{op:'greater',left:0,right:1}],
 decision:{condition:2,when_true:'long',when_false:'flat'},
};
const planCreate={...liveCreate,definition_id:'closed_price_plan_v1',parameters:enginePlan};
fail(validTool('strategies',planCreate),'typed native closed-price plan create');
fail(validTool('strategies',{...liveUpdate,parameters:enginePlan}),'typed native closed-price plan update');
fail(!validTool('strategies',{...liveCreate,parameters:enginePlan}),'wrong definition must not admit plan');
fail(!validTool('strategies',{...planCreate,parameters:liveCreate.parameters}),'plan requires its own settings');
fail(!validTool('strategies',{...planCreate,parameters:{...enginePlan,steps:[{op:'forward_return_label'}]}}),'no future labels in Engine');
fail(!validTool('strategies',{...planCreate,parameters:{...enginePlan,decision:{...enginePlan.decision,when_true:'execute'}}}),'plan cannot issue a financial action');
const eventPlan={
 steps:[{op:'close'},{op:'return',input:0,bars:6},
  {op:'less_bps',input:1,threshold_bps:-300},{op:'rising_edge',input:2}],
 decision:{condition:3,when_true:'long',when_false:'hold'},
};
const eventCreate={...planCreate,parameters:eventPlan};
const executionPolicy={
 entry_order:'fok',exit_order:'ioc',entry_slippage_bps:3,exit_slippage_bps:7,
 stop_distance_bps:60,expires_in_ms:15000,
};
const configured={rule:eventPlan,execution_policy:executionPolicy};
fail(validTool('strategies',{...eventCreate,parameters:configured}),'explicit native policy with composed rule');
fail(validTool('strategies',{...liveCreate,parameters:{rule:liveCreate.parameters,execution_policy:executionPolicy}}),'explicit native policy with named rule');
fail(validTool('strategies',{...liveUpdate,parameters:configured}),'explicit policy update');
fail(!validTool('strategies',{...liveCreate,parameters:configured}),'explicit rule definition mismatch');
for(const policy of [
 {...executionPolicy,entry_order:'market'},
 {...executionPolicy,exit_order:'fok'},
 {...executionPolicy,entry_slippage_bps:10001},
 {...executionPolicy,exit_slippage_bps:-1},
 {...executionPolicy,stop_distance_bps:0},
 {...executionPolicy,expires_in_ms:30001},
 {...executionPolicy,unsafe_override:true},
])fail(!validTool('strategies',{...eventCreate,parameters:{rule:eventPlan,execution_policy:policy}}),'strict native execution policy rejects invalid constraints');
fail(!validTool('strategies',{...eventCreate,parameters:{rule:eventPlan}}),'explicit policy cannot be omitted from envelope');
const exclusivePlan={
 steps:[{op:'close'},{op:'return',input:0,bars:1},
  {op:'greater_bps',input:1,threshold_bps:300},{op:'less_bps',input:1,threshold_bps:-300},
  {op:'greater_bps',input:1,threshold_bps:-100},{op:'less_bps',input:1,threshold_bps:100},
  {op:'and',left:4,right:5}],
 decision:{long_if:2,short_if:3,flat_if:6},
};
const exclusiveCreate={...planCreate,parameters:exclusivePlan};
fail(validTool('strategies',exclusiveCreate),'native independent target conditions');
fail(validTool('strategies',{...liveUpdate,parameters:exclusivePlan}),'native independent target update');
for(const decision of [
 {long_if:2,short_if:3},
 {long_if:2,short_if:3,flat_if:32},
 {...exclusivePlan.decision,priority:'long'},
 {...exclusivePlan.decision,condition:2,when_true:'long',when_false:'hold'},
])fail(!validTool('strategies',{...exclusiveCreate,parameters:{...exclusivePlan,decision}}),'strict exclusive decision rejects malformed fields');
fail(validTool('strategies',eventCreate),'native return event accepts signed integer bps');
fail(validTool('strategies',{...liveUpdate,parameters:eventPlan}),'native return event update');
for(const invalid of [
 {...eventPlan,steps:[{op:'return',input:0,bars:0}]},
 {...eventPlan,steps:[{op:'less_bps',input:1,threshold_bps:-300.5}]},
 {...eventPlan,steps:[{op:'greater_bps',input:1,threshold_bps:2147483648}]},
 {...eventPlan,steps:[{op:'less_bps',input:1,threshold_bps:'-300'}]},
 {...eventPlan,steps:[{op:'rising_edge',input:2,source:'research'}]},
])fail(!validTool('strategies',{...eventCreate,parameters:invalid}),'strict return event wire rejects malformed fields');
const researchResult=payloadFixtures.find(x=>x.tool==='research'&&x.action==='result')!.positive;
const catalogPage={action:'list',limit:50,cursor:'a'.repeat(64)};
fail(validTool('research',catalogPage),'research list accepts last-seen job ID cursor');
fail(validTool('research',{action:'list',limit:1}),'research list accepts first page without cursor');
fail(!isExecutionMutation('research','list'),'listing research jobs has no mutation authority');
for(const invalid of [
 {...catalogPage,limit:0},{...catalogPage,limit:51},{...catalogPage,limit:1.5},
 {...catalogPage,cursor:'A'.repeat(64)}, {...catalogPage,cursor:'a'.repeat(63)},
 {...catalogPage,cursor:'z'.repeat(64)}, {...catalogPage,cursor:'../catalog'},
 {...catalogPage,cursor:''}, {...catalogPage,account:'foreign'},
 {action:'list',cursor:'a'.repeat(64)},
])fail(!validTool('research',invalid),'research list strict bounds, cursor, no account or extra fields');
for(const view of ['summary','trades','equity','variants'])
 fail(validTool('research',{...researchResult,view}),`research result view ${view} accepted`);
fail(!validTool('research',{...researchResult,view:'unsupported'}),'research view strictly enumerated');
console.log('live_strategy_v1_and_research_views PASS');
const start=payloadFixtures.find(x=>x.tool==='strategies'&&x.action==='start')!.positive;
const {expected_revision,configuration_digest,...stop}=start;
fail(validTool('strategies',{...stop,action:'stop'}),'strategy stop uses instance identity');
fail(!validTool('strategies',{...stop,action:'stop',raw_rpc:'forbidden'}),'strict stop rejects extra');
fail(!validTool('strategies',{...stop,action:'start'}),'start requires revision and digest');
fail(!validTool('strategies',{...start,configuration_digest:'bad'}),'start rejects malformed digest');
const accountLimit=payloadFixtures.find(x=>x.tool==='accounts'&&x.action==='set_limits')!.positive;
fail(validTool('accounts',{...accountLimit,limits:{...accountLimit.limits,max_entry_usd:'10'}}),'typed account USD entry cap via existing CAS management');
fail(!validTool('accounts',{...accountLimit,limits:{...accountLimit.limits,max_entry_usd:'0'}}),'zero account entry cap rejected at tool boundary');
fail(!validTool('accounts',{...accountLimit,limits:{...accountLimit.limits,max_entry_usd:'10e0'}}),'exponential account entry cap rejected at tool boundary');
const trade=payloadFixtures.find(x=>x.tool==='trade'&&x.action==='execute')!.positive;
fail(!validTool('trade',{...trade,sizing:{contracts:'1',max_loss_usd:'5'}}),'sizing exactly one');
fail(validTool('trade',{...trade,sizing:{entry_budget_usd:'10'},order:{...trade.order,max_entry_usd:'10'}}),'fee-inclusive entry-budget wire');
fail(!validTool('trade',{...trade,order:{...trade.order,max_entry_usd:'0'}}),'reject zero entry cap');
fail(!validTool('trade',{...trade,order:{...trade.order,max_entry_usd:'10e0'}}),'reject exponent entry cap');
fail(!validTool('trade',{...trade,sizing:{contracts:'1',entry_budget_usd:'10'}}),'reject mixed quantity and money basis');
fail(!validTool('trade',{...trade,expires_in_ms:30001}),'deadline bounded');
fail(!validTool('trade',{...trade,protection:undefined}),'increase needs protection');
fail(!matches({type:'object',properties:{x:{type:'integer'}},required:['x'],additionalProperties:false},{x:1,y:2}),'strict nested');
console.log(`strict_action_fixtures PASS ${payloadFixtures.length} schema branches`);

for(const action of ['backtest','grid']) {
 const fixture=payloadFixtures.find(x=>x.tool==='research'&&x.action===action)!;
 const two={...fixture.positive,instruments:['BTC-USDT-SWAP','ETH-USDT-SWAP']};
 const tooMany={...two,instruments:Array.from({length:9},(_,i)=>`ASSET${i}-USDT-SWAP`)};
 const duplicate={...two,instruments:['BTC-USDT-SWAP','BTC-USDT-SWAP']};
 fail(validTool('research',JSON.parse(JSON.stringify(two))),'two-asset wire roundtrip');
 for(const bad of [tooMany,duplicate,{...two,instruments:[]}])fail(!validTool('research',bad),'batch instrument bound');
 payloadFixtures.push({tool:'research',action:action+'_batch',positive:two,negative:[tooMany,duplicate,{...two,instruments:[]}]});
}


const capitalAction=payloadFixtures.find(x=>x.tool==='strategies'&&x.action==='capital_assign')!.positive;
const restore=payloadFixtures.find(x=>x.tool==='strategies'&&x.action==='restore_configuration')!;
for(const invalid of [
 {...restore.positive,source_revision:restore.positive.expected_revision},
 {...restore.positive,instance_id:'manual'},
 {...restore.positive,source_instance:'other'},
]){
 fail(!validTool('strategies',invalid),'invalid or foreign strategy restoration must be rejected');
 restore.negative.push(invalid);
}
for(const invalid of [
 {...capitalAction,amount_usd:'0'},
 {...capitalAction,amount_usd:'-10'},
 {...capitalAction,direction:'override'},
 {...capitalAction,expected_authority_revision:0},
])fail(!validTool('strategies',invalid),'P0.2 invalid capital assignment passed schema');
const strategiesTool=PUBLIC_TOOLS.find((t:any)=>t.name==='strategies') as any;
fail(!!strategiesTool?.inputSchema?.$defs?.d,'P0.2 shared public decimal schema missing');
console.log('strategy_capital_schema_strict_and_tools_factored PASS');

const decisionFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='record_decision')!;
const decision=decisionFixture.positive;
const pinnedSelection='sha256:'+'f'.repeat(64);
const publicResearch=(PUBLIC_TOOLS.find((tool:any)=>tool.name==='research') as any)?.inputSchema;
const publicDecision=publicResearch?.oneOf?.find((branch:any)=>branch.properties?.action?.const==='record_decision');
const publicProof=publicDecision?.properties?.selection_artifact;
const proofSchema=publicProof?.$ref=== '#/$defs/a'?publicResearch?.$defs?.a:publicProof;
fail(!!publicDecision?.properties?.selection_artifact&&
 !publicDecision.required?.includes('selection_artifact')&&
 proofSchema?.pattern==='^sha256:[0-9a-f]{64}$',
 'public record_decision must publish an optional canonical selection proof');
fail(TOOL_CONTRACT_VERSION==='okx.mcp.tools/2026-12-03.537',
 'Named capture discovery requires a new model-visible MCP tool contract release marker');
fail(validTool('research',{...decision,selection_artifact:pinnedSelection}),
 'train-only selection artifact is accepted as optional pinned proof');
for(const invalid of ['f'.repeat(64),'sha256:wrong','sha256:'+'F'.repeat(64),'sha256:'+'f'.repeat(65)])
 fail(!validTool('research',{...decision,selection_artifact:invalid}),
  'selection proof rejects malformed or noncanonical SHA references');
for(const status of ['accepted','rejected','deferred'])fail(validTool('research',{...decision,status}),`research annotation ${status}`);
for(const [field,max]of [['name',128],['hypothesis',4096],['reason',2048]]as const){
 const negative=[{...decision,[field]:' '},{...decision,[field]:'x'.repeat(max+1)},{...decision,[field]:'я'.repeat(max)}];
 for(const bad of negative)fail(!validTool('research',bad),`research annotation ${field} bounded`);
 decisionFixture.negative.push(...negative);
}
for(const bad of [{...decision,status:'approved_to_trade'},{...decision,result_id:'a'.repeat(64)},{...decision,expected_decision_id:'wrong'},{...decision,account:'a'}]){
 fail(!validTool('research',bad),'research annotations have strict metadata contract');decisionFixture.negative.push(bad);
}

for(const text of ['\0'.repeat(2000),'"'.repeat(4096),'\\'.repeat(4096)]){
 const bad={...decision,hypothesis:text};fail(!validTool('research',bad),'serialized annotation tuple bounded');decisionFixture.negative.push(bad);
}
fail(validTool('research',{...decision,hypothesis:'я'.repeat(2048),reason:'r'.repeat(1900)}),'maximum UTF-8 annotation respects serialized budget');

// JSON Schema const and a singleton enum admit exactly the same JSON value.
// Canonicalize only that representation for structural equality witnesses;
// retain every other constraint (including multi-value enums).
function canonicalSingletonEnums(node:any):any{
 if(Array.isArray(node))return node.map(canonicalSingletonEnums);
 if(!node||typeof node!=='object')return node;
 const entries=Object.entries(node).map(([key,value]):[string,any]=>
  key==='enum'&&Array.isArray(value)&&value.length===1&&!Object.hasOwn(node,'const')
   ?['const',canonicalSingletonEnums(value[0])]:[key,canonicalSingletonEnums(value)]);
 return Object.fromEntries(entries);
}
function resolvePublicSchema(node:any,defs:Record<string,any>):any{
 if(Array.isArray(node))return node.map(x=>resolvePublicSchema(x,defs));
 if(node&&typeof node==='object'){
  if(node.$ref){const key=String(node.$ref).replace('#/$defs/','');if(!(key in defs))throw Error('unresolved schema ref');return resolvePublicSchema(defs[key],defs);}
  // A closed all-required object uses an exact cardinality constraint in
  // the public catalogue; expand it back to explicit required fields for
  // the existing structural equality witness, without weakening semantics.
  const entries:[string,any][]=[];
  for(const [key,value]of Object.entries(node)){
   if(key==='$defs'||key==='minProperties')continue;
   if(key==='additionalProperties'&&node.minProperties!==undefined){
    const fields=Object.keys(node.properties??{});
    fail(value===false&&node.minProperties===fields.length&&node.required===undefined,
     'only exact closed all-required objects may use cardinality compression');
    entries.push(['required',fields.filter(field=>field!=='action'||node.type==='object')]);
   }
   entries.push([key,resolvePublicSchema(value,defs)]);
  }
  return Object.fromEntries(entries);
 }return node;
}
for(const tool of PUBLIC_TOOLS as any[]){
 if(tool.name.startsWith('trade.'))continue;
 const expanded=resolvePublicSchema(tool.inputSchema,tool.inputSchema.$defs??{});
 if(tool.name.startsWith('research.')){
  const action=tool.name.slice('research.'.length);
  const native=ACTION_SCHEMAS.research.find(schema=>schema.properties.action.const===action);
  fail(!!native&&isScopedResearchAction(action)&&expanded.type==='object'&&expanded.additionalProperties===false&&
    !Object.hasOwn(expanded.properties,'action')&&tool.annotations?.readOnlyHint===false&&
    tool.annotations?.destructiveHint===false&&tool.annotations?.openWorldHint===false,
    'Scoped Research operation stays strict and non-financial');
  const {action:_action,...properties}=native!.properties;
  const expected={...native,type:'object',properties,required:native!.required.filter((key:string)=>key!=='action')};
  const sorted=(value:any):any=>Array.isArray(value)?value.map(sorted):
    value&&typeof value==='object'?Object.fromEntries(Object.keys(value).sort().map(key=>[key,sorted(value[key])])):value;
  fail(JSON.stringify(sorted(expanded))===JSON.stringify(sorted(expected)),
    'Scoped Research tool schema equals its exact native action without selector');
  continue;
 }
 if(tool.name==='accounts'){
  fail(expanded.type==='object' && expanded.required.length===1 && expanded.required[0]==='action'
    && expanded.additionalProperties===false,'linked accounts root is strict object');
  fail(expanded.properties.link_id.pattern==='^link_[a-f0-9]{32}$',
    'host-only linked account selector is bounded');
  fail(expanded.oneOf.length===ACTION_SCHEMAS.accounts.length
    && expanded.oneOf.every((branch:any)=>branch.additionalProperties===false
      && Object.keys(branch.properties?.link_id??{}).length===0
      && (branch.properties?.action?.const||branch.properties?.action?.enum)),
    'every account action retains strict allowed fields');
  fail(!validTool('accounts',{action:'list',link_id:'link_fixture'}),
    'native protocol never accepts host-only link selector');
 }else{
  const strategyBranches=tool.name==='strategies'?expanded.oneOf.flatMap((branch:any)=>
   branch.oneOf?branch.oneOf.map((action:any)=>({
    properties:{action:action.properties.action,...branch.properties,...action.properties},
    required:['action',...branch.required,...action.required.filter((key:string)=>key!=='action')],
   })): [branch]):[];
  // Expand only merged singleton-action branches, leaving the native
  // backtest/grid discriminator union unchanged. Prove each restored action
  // is structurally identical to its own original closed admission schema.
  const researchBranches=tool.name==='research'?expanded.oneOf.flatMap((branch:any)=>{
   const actions=branch.properties.action.enum;
   if(!actions||ACTION_SCHEMAS.research.some(schema=>
     JSON.stringify(schema.properties.action)===JSON.stringify(branch.properties.action)))return [branch];
   return actions.map((action:string)=>({...branch,properties:{...branch.properties,action:{const:action}}}));
  }):[];
  const variants=tool.name==='strategies'?strategyBranches.map((branch:any)=>({
    properties:{action:branch.properties.action,account:expanded.properties.account,...branch.properties},
    required:['action','account',...branch.required.filter((key:string)=>key!=='action')],
    additionalProperties:false,
  })):tool.name==='research'?researchBranches.map((branch:any)=>({
    properties:Object.fromEntries(Object.entries(branch.properties).map(([field,rule])=>
      [field,field==='graph_signal'||(['input','fragment','variants'].includes(field)&&branch.properties.action.const==='graph_grid')||
       (['spec','bars'].includes(field)&&branch.properties.action.const==='evaluate_graph_signal')||
       (field==='spec'&&branch.properties.action.const===EVALUATE_CAPTURED_GRAPH_SIGNAL)||
       (field==='results'&&branch.properties.action.const==='compare_results')||
       (field==='sources'&&branch.properties.action.const==='graph_grid_oos_multi_period_robustness')||
       (['anchor','targets'].includes(field)&&branch.properties.action.const==='graph_grid_anchor_transfer')?
        ACTION_SCHEMAS.research.find((s:any)=>s.properties.action.const===branch.properties.action.const)!.properties[field]:
        (Object.keys(rule as object).length===0?expanded.properties[field]:rule)])),
    // Restore the discriminator required by the public root, including the
    // action-only capabilities branch whose local `required` is omitted.
    required:['action',...(branch.required??[]).filter((field:string)=>field!=='action')],
    ...Object.fromEntries(Object.entries(branch).filter(([key])=>
      key!=='properties'&&key!=='required')),
  })):expanded.oneOf;
  if(tool.name==='strategies')
    fail(expanded.type==='object' && expanded.unevaluatedProperties===false
      && expanded.required.length===1 && expanded.required[0]==='account',
      'factored strategies schema stays strict at the root');
  if(tool.name==='research')
    fail(Object.keys(expanded.properties).length>7&&
      expanded.oneOf.find((branch:any)=>branch.properties.action.const==='graph_backtest')?.properties.graph_signal?.type==='object'&&
      variants.every((branch:any)=>branch.additionalProperties===false),
      'research shared types preserve action-specific closed objects');
  if(tool.name==='research'){
   for(const action of ['evaluate_graph_signal',EVALUATE_CAPTURED_GRAPH_SIGNAL]){
    const branch=expanded.oneOf.find((schema:any)=>schema.properties.action.const===action);
    const legacySpec=ACTION_SCHEMAS.research.find(schema=>schema.properties.action.const===action)!.properties.spec;
    fail(JSON.stringify(canonicalSingletonEnums(branch?.properties.spec))===JSON.stringify(canonicalSingletonEnums({
     type:'object',properties:{...legacySpec.properties,graph:{type:'object'}},required:legacySpec.required,
    })),'legacy v1 published graph spec preserves its exact shallow schema through named discovery');
   }
   const stress=expanded.oneOf.find((branch:any)=>branch.properties.action.const==='graph_grid_cost_stress')!;
   // With two derived GraphGrid actions the public compiler may factor the
   // identical source object to the Research root instead of duplicating it.
   const source=Object.keys(stress.properties.source).length===0?
    expanded.properties.source:stress.properties.source;
   const scenario=stress.properties.scenarios.items;
   fail(stress.additionalProperties===false&&source.type==='object'&&
     source.additionalProperties===false&&
     source.properties.job_id.pattern==='^[0-9a-f]{64}$'&&
     source.properties.result_id.pattern==='^sha256:[0-9a-f]{64}$'&&
     source.required.includes('job_id')&&source.required.includes('result_id')&&
     scenario.type==='object'&&scenario.additionalProperties===false&&
     scenario.required.includes('id')&&scenario.required.includes('taker_fee_delta_bps')&&
     scenario.required.includes('slippage_delta_bps')&&
     scenario.properties.id.pattern==='^[a-z0-9_]{1,32}$'&&
     scenario.properties.taker_fee_delta_bps.type==='integer'&&
     scenario.properties.taker_fee_delta_bps.minimum===0&&
     scenario.properties.taker_fee_delta_bps.maximum===1000&&
     scenario.properties.slippage_delta_bps.type==='integer'&&
     scenario.properties.slippage_delta_bps.minimum===0&&
     scenario.properties.slippage_delta_bps.maximum===1000,
     'published cost-stress source and scenario stay exact closed typed objects');
   const pinned=expanded.oneOf.find((branch:any)=>branch.properties.action.const==='graph_backtest')!.properties.input;
   const joint=expanded.oneOf.find((branch:any)=>branch.properties.action.const==='joint_analysis')!.properties;
   for(const port of ['primary','secondary']){
    const checked=Object.keys(joint[port]).length===0?expanded.properties[port]:joint[port];
    fail(checked.type==='object'&&checked.additionalProperties===false
      &&checked.properties.instrument.pattern==='^[A-Z0-9]{1,32}-[A-Z0-9]{1,32}$'
      &&checked.properties.artifact_id.pattern==='^sha256:[0-9a-f]{64}$',
      'published joint port retains full SPOT and content-digest validation');
   }
   const checkedJoin=Object.keys(joint.join).length===0?expanded.properties.join:joint.join;
   fail(checkedJoin.oneOf.length===2
      &&checkedJoin.oneOf.every((s:any)=>s.additionalProperties===false),
      'published join is strictly discriminated with closed object branches');
   fail(canonicalSingletonEnums(joint.data_mode).const==='counterfactual',
      'published joint mode cannot imply historical availability');
   const rawJointGraph=tool.inputSchema.oneOf.find((branch:any)=>branch.properties.action.const==='joint_graph_study')!;
   const jointGraph=expanded.oneOf.find((branch:any)=>branch.properties.action.const==='joint_graph_study')!;
   const rawPrimary=Object.keys(rawJointGraph.properties.primary_graph).length===0?
     tool.inputSchema.properties.primary_graph:rawJointGraph.properties.primary_graph;
   const rawSecondary=Object.keys(rawJointGraph.properties.secondary_graph).length===0?
     tool.inputSchema.properties.secondary_graph:rawJointGraph.properties.secondary_graph;
   const publishedPredicate=Object.keys(jointGraph.properties.primary_graph).length===0?
     expanded.properties.primary_graph:jointGraph.properties.primary_graph;
   const publishedGate=Object.keys(jointGraph.properties.gate).length===0?
     expanded.properties.gate:jointGraph.properties.gate;
   fail(rawPrimary.$ref==='#/$defs/G'&&
      rawSecondary.$ref==='#/$defs/G'&&
      publishedPredicate.properties.target_if_true.const===1&&
      publishedPredicate.properties.target_if_false.const===0&&
      publishedPredicate.properties.missing.const==='hold'&&
      !publishedPredicate.properties.graph.properties.steps.items.properties.op.enum.includes('forward_return_label')&&
      JSON.stringify(publishedGate.enum)===JSON.stringify(['and','or']),
      'P1-A2 public schema advertises only causal Boolean native graph predicates');
   const portfolio=expanded.oneOf.find((branch:any)=>branch.properties.action.const==='portfolio_backtest')!;
   const pw=portfolio.properties.primary_weights,sw=portfolio.properties.secondary_weights;
   const rules=Object.keys(portfolio.properties.rules).length===0?
     expanded.properties.rules:portfolio.properties.rules;
   const pcosts=portfolio.properties.costs;
   fail(portfolio.additionalProperties===false&&
     ['primary','secondary','primary_graph','secondary_graph','primary_weights',
      'secondary_weights','rules','costs','data_mode'].every(field=>portfolio.required.includes(field))&&
     !portfolio.required.includes('validation')&&
     pw.additionalProperties===false&&sw.additionalProperties===false&&
     pw.properties.on_true_bps.maximum===10000&&
     sw.properties.on_false_bps.maximum===10000&&
     rules.additionalProperties===false&&rules.required.includes('min_notional_quote')&&
     pcosts.additionalProperties===false&&
     pcosts.properties.funding_mode.const==='zero_assumption'&&
     pcosts.properties.maker_fee_bps.const===0&&
     pcosts.properties.slippage_bps.maximum===9999&&
     pcosts.properties.taker_fee_bps.maximum===10000,
     'P1-B1 public schema retains exact cash weights, lot size and positive-fill fee limits');
   const gatePortfolioPublic=expanded.oneOf.find((branch:any)=>
     branch.properties.action.const==='joint_gate_portfolio_backtest')!;
   const gp=gatePortfolioPublic.properties;
   const publicTargets=Object.keys(gp.targets).length===0?
     expanded.properties.targets:gp.targets;
   const publicGate=Object.keys(gp.gate).length===0?expanded.properties.gate:gp.gate;
   const publicGateRules=Object.keys(gp.rules).length===0?expanded.properties.rules:gp.rules;
   const targetTrue=publicTargets.properties.on_true;
   const targetFalse=publicTargets.properties.on_false;
   fail(gatePortfolioPublic.additionalProperties===false&&
     ['idempotency_key','primary','secondary','primary_graph','secondary_graph',
      'gate','targets','rules','costs','data_mode'].every(field=>
       gatePortfolioPublic.required.includes(field))&&
     JSON.stringify(publicGate.enum)===JSON.stringify(['and','or'])&&
     publicTargets.additionalProperties===false&&
     targetTrue.additionalProperties===false&&targetFalse.additionalProperties===false&&
     targetTrue.required.includes('primary_bps')&&
     targetTrue.required.includes('secondary_bps')&&
     targetTrue.properties.primary_bps.type==='integer'&&
     targetTrue.properties.primary_bps.maximum===10000&&
     targetFalse.properties.secondary_bps.minimum===0&&
     targetFalse.properties.secondary_bps.maximum===10000&&
     publicGateRules.additionalProperties===false&&
     !('account'in gp)&&!('order'in gp)&&
     canonicalSingletonEnums(gp.data_mode).const==='counterfactual',
     'P1-D1 public contract advertises only bounded Boolean-gated two-SPOT cash targets');
   const validation=portfolio.properties.validation;
   const candidate=validation.properties.candidates.items;
   fail(validation.additionalProperties===false&&validation.properties.kind.const==='expanding_walk_forward'&&
      validation.properties.train_fraction_bps.minimum===5000&&
      validation.properties.train_fraction_bps.maximum===9000&&
      validation.properties.folds.minimum===2&&validation.properties.folds.maximum===4&&
      validation.properties.candidates.minItems===1&&
      validation.properties.candidates.maxItems===7&&
      candidate.additionalProperties===false&&
      candidate.required.includes('id')&&
      candidate.properties.primary_weights.additionalProperties===false,
      'P1-C1 public schema advertises bounded candidate weights and opt-in causal folds');
   const pair=expanded.oneOf.find((branch:any)=>branch.properties.action.const==='pair_residual_study')!;
   const model=pair.properties.model;
   const [fixed,train,walkForward,sensitivity]=model.oneOf;
   fail(!('join'in pair.properties)&&model.oneOf.length===4&&
      fixed.additionalProperties===false&&fixed.properties.kind.const==='fixed_return_beta'&&
      fixed.properties.beta.type==='number'&&fixed.properties.beta.minimum===-1000&&
      fixed.properties.beta.maximum===1000&&train.additionalProperties===false&&
      JSON.stringify(train.properties.kind.enum)===JSON.stringify([
       'train_prefix_return_ols_v1','train_prefix_return_ols_diagnostics_v1','lagged_return_ols_v1'])&&
      train.properties.train_fraction_bps.type==='integer'&&
      train.properties.train_fraction_bps.minimum===5000&&
      train.properties.train_fraction_bps.maximum===9000&&
       walkForward.additionalProperties===false&&
      walkForward.properties.kind.const==='expanding_walk_forward_return_ols_v1'&&
      walkForward.properties.train_fraction_bps.type==='integer'&&
      walkForward.properties.train_fraction_bps.minimum===5000&&
      walkForward.properties.train_fraction_bps.maximum===9000&&
      walkForward.properties.folds.type==='integer'&&
      walkForward.properties.folds.minimum===2&&
      walkForward.properties.folds.maximum===4&&
      sensitivity.additionalProperties===false&&
      sensitivity.properties.kind.const==='sensitivity_walk_forward_v1'&&
      sensitivity.properties.fraction_start_bps.minimum===5000&&
      sensitivity.properties.fraction_start_bps.maximum===9000&&
      sensitivity.properties.fraction_step_bps.minimum===0&&
      sensitivity.properties.fraction_step_bps.maximum===4000&&
      sensitivity.properties.fraction_count.minimum===1&&
      sensitivity.properties.fraction_count.maximum===8&&
      sensitivity.properties.folds_start.minimum===2&&
      sensitivity.properties.folds_start.maximum===4&&
      sensitivity.properties.folds_count.minimum===1&&
      sensitivity.properties.folds_count.maximum===3&&
       canonicalSingletonEnums(pair.properties.data_mode).const==='counterfactual',
      'P1-A3c3 public schema exposes bounded sensitivity and lagged OLS without trading authority');
   fail(pinned.oneOf?.length===2&&pinned.oneOf.every((s:any)=>s.additionalProperties===false),
      'published GraphBacktest pinned input is a strict discriminated union');
  }
  const comparable=tool.name==='strategies'||tool.name==='research'?{oneOf:variants}:expanded;
  const sorted=(value:any):any=>Array.isArray(value)?value.map(sorted):
   value&&typeof value==='object'?Object.fromEntries(Object.keys(value).sort().map(key=>[key,sorted(value[key])])):value;
  const admitted=tool.name==='research'?ACTION_SCHEMAS.research.filter(schema=>
    !isScopedResearchAction(schema.properties.action.const)):ACTION_SCHEMAS[tool.name];
  fail(JSON.stringify(sorted(canonicalSingletonEnums(comparable)))===JSON.stringify(sorted(canonicalSingletonEnums({oneOf:admitted}))),
    `exact public schema factoring ${tool.name}`);
  for(const fixture of payloadFixtures.filter(x=>x.tool===tool.name))
   for(const input of [fixture.positive,...fixture.negative])
    fail(matches(comparable,input)===matches({oneOf:admitted},input),
      `factored positive/negative semantics ${tool.name}.${fixture.action}`);
 }
}
for(const action of ['backtest','grid','validate']){
 const base=payloadFixtures.find(x=>x.tool==='research'&&x.action===action)!.positive;
 const positive={...base,strategy_id:'ema_momentum_confirm_v1'};
 const negative={...positive,strategy_id:'unregistered_source_code'};
 fail(validTool('research',positive),`registered research composition ${action}`);
 fail(!validTool('research',negative),'unregistered strategy cannot cross research boundary');
 payloadFixtures.push({tool:'research',action:action+'_composition',positive,negative:[negative]});
}

for(const action of ['backtest','grid','validate']){
 const base=payloadFixtures.find(x=>x.tool==='research'&&x.action===action)!.positive;
 const withLookback=(lookback:number)=>action==='grid'
   ?{...base,strategy_id:'close_breakout_v1',variants:[{lookback}]}
   :{...base,strategy_id:'close_breakout_v1',parameters:{lookback}};
 const positive=withLookback(20);
 const wrongType=action==='grid'?{...positive,variants:[{fast:9,slow:21}]}:{...positive,parameters:{fast:9,slow:21}};
 const mismatch=action==='grid'?{...base,variants:[{lookback:20}]}:{...base,parameters:{lookback:20}};
 const invalid=[withLookback(1),withLookback(1001),wrongType,mismatch];
 fail(validTool('research',positive),`research ${action} accepts own breakout parameters`);
 for(const bad of invalid)fail(!validTool('research',bad),`research ${action} rejects malformed or mismatched breakout`);
 payloadFixtures.push({tool:'research',action:action+'_breakout',positive,negative:invalid});
}

for(const action of ['backtest','grid','validate']){
 const base=payloadFixtures.find(x=>x.tool==='research'&&x.action===action)!.positive;
 const withPeriods=(fast:number,slow:number)=>action==='grid'?{...base,variants:[{fast,slow}]}:{...base,parameters:{fast,slow}};
 const positive=withPeriods(999,1000),negative=[withPeriods(999,1001),withPeriods(1000,1000)];
 fail(validTool('research',positive),`research ${action} maximum supported periods`);
 for(const bad of negative)fail(!validTool('research',bad),'research EMA periods match Native bounds');
 payloadFixtures.push({tool:'research',action:action+'_period_bounds',positive,negative});
}

// The Native EmaParameters validator requires fast < slow for both EMA strategies.
for(const action of ['validate','backtest','grid']){
 const base=payloadFixtures.find(x=>x.tool==='research'&&x.action===action)!.positive;
 for(const strategy_id of ['ema_cross_v1','ema_momentum_confirm_v1']){
  for(const [fast,slow] of [[8,3],[8,8],[999,999]]){
   const request=action==='grid'?{...base,strategy_id,variants:[{fast:1,slow:2},{fast,slow}]}:
    {...base,strategy_id,parameters:{fast,slow}};
   const issue=invalidToolDiagnostic('research',request);
   fail(!validTool('research',request)&&issue?.reason_code==='INCOMPATIBLE_FIELDS'&&
    issue.field_path===(action==='grid'?'variants[1].fast':'parameters.fast')&&
    issue.expected==='1 <= fast < slow <= 1000',`EMA relation diagnosed for ${action}: ${JSON.stringify(issue)}`);
  }
  const invalidBound=action==='grid'?{...base,strategy_id,variants:[{fast:1,slow:1}]}:
   {...base,strategy_id,parameters:{fast:1,slow:1}};
  const boundIssue=invalidToolDiagnostic('research',invalidBound);
  fail(!validTool('research',invalidBound)&&boundIssue?.reason_code==='INVALID_FIELD_VALUE'&&
   boundIssue.field_path===(action==='grid'?'variants[0].slow':'parameters.slow')&&
   boundIssue.expected==='integer in [2, 1000]',
   `schema bounds precede EMA relation for ${action}: ${JSON.stringify(boundIssue)}`);
  const valid=action==='grid'?{...base,strategy_id,variants:[{fast:1,slow:2},{fast:999,slow:1000}]}:
   {...base,strategy_id,parameters:{fast:999,slow:1000}};
  fail(validTool('research',valid)&&invalidToolDiagnostic('research',valid)===null,
   `valid EMA boundary remains admitted for ${action}`);
 }
}
console.log('research_ema_period_relation_diagnostic PASS');

const periodStudy=payloadFixtures.find(x=>x.tool==='research'&&x.action===MULTIVARIATE_STUDY_ACTION)!.positive;
for(const op of ['rolling_pearson','rolling_beta']){
 for(const period of [1,29,30,1000]){
  const request={...periodStudy,study:{...periodStudy.study,graph:{...periodStudy.study.graph,
   steps:[{id:'corr',op,input:'btc',other:'eth',period}],result_steps:['corr']}}};
  const issue=invalidToolDiagnostic('research',request);
  fail(period>=30?validTool('research',request)&&issue===null:
   !validTool('research',request)&&issue?.reason_code==='INVALID_FIELD_VALUE'&&
   issue.field_path==='study.graph.steps[0].period'&&issue.expected==='integer in [30, 1000]',
   `multivariate period boundary ${op} ${period}`);
 }
}
const portPeriod=JSON.parse(JSON.stringify(periodStudy));
portPeriod.study.ports[0].graph={version:'okx.market.composition/v1',
 steps:[{id:'ret',op:'rolling_stddev',input:'close',period:1}],result_steps:['ret']};
const portPeriodIssue=invalidToolDiagnostic('research',portPeriod);
fail(!validTool('research',portPeriod)&&portPeriodIssue?.field_path==='study.ports[0].graph.steps[0].period'&&
 portPeriodIssue.expected==='integer in [2, 1000]','native source graph period diagnosed with indexed port');
console.log('multivariate_composition_period_diagnostic PASS');

const graphSignalRead=payloadFixtures.find(x=>x.tool==='research'&&x.action==='evaluate_graph_signal')!.positive;
fail(validTool('research',graphSignalRead),'bounded Research graph signal is a published strict action');
const targetSchema=ACTION_SCHEMAS.research.find(s=>s.properties.action.const==='evaluate_graph_signal')!.properties.spec.properties.target_if_true;
for(const value of [-2,-1,0,1,2,0.5,'1',null,true])
 fail(matches(targetSchema,value)===matches({type:'integer',minimum:-1,maximum:1},value),
  'discrete graph target admits exactly the original integer domain');
fail(!isExecutionMutation('research','evaluate_graph_signal')&&
 !isExecutionMutation('evaluate_graph_signal'),'graph signal evaluation is observation, not a financial or Research mutation');
const {action:_graphAction,...graphWireRequest}=graphSignalRead;
const graphWireOperation={type:'evaluate_graph_signal',request:graphWireRequest};
fail(isResearchNativeOperation(graphWireOperation)&&
 executionProfilePermitsOperation('research',graphWireOperation),
 'evaluate graph signal routes only to independent Research profile');
const graphBarPositive={...graphSignalRead.bars[0]};
const invalidGraphSignalReads=[
 {...graphSignalRead,account:'account_forbidden'},
 {...graphSignalRead,schema:'okx.research.graph-signal-input/v2'},
 {...graphSignalRead,unknown:'surprise'},
 {...graphSignalRead,bars:[]},
 {...graphSignalRead,bars:Array.from({length:257},(_,i)=>({...graphBarPositive,time_ms:(i+1)*60000}))},
 {...graphSignalRead,bars:[graphBarPositive,graphBarPositive]},
 {...graphSignalRead,bars:[{...graphBarPositive,high:98}]},
 {...graphSignalRead,bars:[{...graphBarPositive,low:102}]},
 {...graphSignalRead,bars:[{...graphBarPositive,close:'100'}]},
 {...graphSignalRead,bars:[{...graphBarPositive,open:undefined}]},
 {...graphSignalRead,bars:[{...graphBarPositive,hidden:1}]},
 {...graphSignalRead,available_at_ms:60000},
 // Fixed far-future timestamp: fixtures must remain byte-identical across CI runs.
 {...graphSignalRead,available_at_ms:9007199254740991},
 {...graphSignalRead,spec:{...graphSignalRead.spec,signal_step:'missing'}},
 {...graphSignalRead,spec:{...graphSignalRead.spec,graph:{...graphSignalRead.spec.graph,
   steps:[{id:'future',op:'forward_return_label',input:'close',period:2,when:'close'}],result_steps:['future']},signal_step:'future'}},
];
for(const bad of invalidGraphSignalReads)
 fail(!validTool('research',bad),'strict Research evaluate_graph_signal rejects malformed fields, bars or noncausal graph');
// Semantic refusals use the very same predicate as admission.
for(const [request,field,expected] of [
 [{...graphSignalRead,bars:[graphBarPositive,graphBarPositive]},'bars[1].time_ms','strictly increasing unique timestamps'],
 [{...graphSignalRead,bars:[{...graphBarPositive,time_ms:60001},graphBarPositive]},'bars[1].time_ms','strictly increasing unique timestamps'],
 [{...graphSignalRead,bars:[{...graphBarPositive,high:98}]},'bars[0].high','not below observed open, low or close'],
 [{...graphSignalRead,bars:[{...graphBarPositive,low:102,high:103}]},'bars[0].low','not above observed open, high or close'],
 [{...graphSignalRead,available_at_ms:60000},'available_at_ms','after last observation timestamp'],
 [{...graphSignalRead,available_at_ms:9007199254740991},'available_at_ms','not later than current time'],
 [{...graphSignalRead,spec:{...graphSignalRead.spec,signal_step:'missing'}},'spec','causal graph with declared result signal'],
] as const){
 const issue=invalidToolDiagnostic('research',request);
 fail(!validTool('research',request)&&issue?.field_path===field&&issue.expected===expected&&
  JSON.stringify(issue).length<=320,`graph observation explains refusal at ${field}: ${JSON.stringify(issue)}`);
}
fail(invalidToolDiagnostic('research',graphSignalRead)===null,'valid graph observation has no refusal');
payloadFixtures.push({tool:'research',action:'evaluate_graph_signal_strict',positive:graphSignalRead,
 negative:invalidGraphSignalReads});
console.log('research_evaluate_graph_signal_strict_read_only PASS');

const capturedRead=payloadFixtures.find(x=>x.tool==='research'&&x.action===EVALUATE_CAPTURED_GRAPH_SIGNAL)!.positive;
const {action:_captureAction,...captureRequest}=capturedRead;
fail(validCapturedGraphSignalRequest(captureRequest)&&!validCapturedGraphSignalRequest(capturedRead),
 'captured Research owner receives exactly the read DTO without MCP discriminator');
fail(!isExecutionMutation('research',EVALUATE_CAPTURED_GRAPH_SIGNAL)&&!isExecutionMutation(EVALUATE_CAPTURED_GRAPH_SIGNAL),
 'captured graph is a read at both MCP and native admission');
const invalidCapturedReads=[
 {...capturedRead,schema:'okx.research.graph-signal-input/v1'},
 {...capturedRead,strategy_version:''},
 {...capturedRead,instrument:'btc-usdt'},
 {...capturedRead,timeframe_ms:1000},
 {...capturedRead,limit:0},
 {...capturedRead,limit:1001},
 {...capturedRead,limit:1.5},
 {...capturedRead,bars:[graphBarPositive]},
 {...capturedRead,available_at_ms:120000},
 {...capturedRead,account:'account_forbidden'},
 {...capturedRead,idempotency_key:'command_0001'},
 {...capturedRead,spec:{...capturedRead.spec,hidden:true}},
 {...capturedRead,spec:{...capturedRead.spec,signal_step:'missing'}},
 {...capturedRead,spec:invalidGraphSignalReads.at(-1)!.spec},
];
for(const bad of invalidCapturedReads)
 fail(!validTool('research',bad),'captured graph rejects unknown fields, caller evidence, malformed scope and noncausal graphs');
payloadFixtures.push({tool:'research',action:EVALUATE_CAPTURED_GRAPH_SIGNAL+'_strict',positive:capturedRead,
 negative:invalidCapturedReads});
console.log('research_evaluate_captured_graph_signal_strict_read_only PASS');

const namedRead=payloadFixtures.find(x=>x.tool==='research'&&x.action===EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL)!.positive;
const namedReplay=payloadFixtures.find(x=>x.tool==='research'&&x.action===REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL)!.positive;
const futureNode={type:'step',id:'future',op:'forward_return_label',input:'close',period:2,when:'above'};
const badNamedReads=[
 {...namedRead,bars:[graphBarPositive]},
 {...namedRead,schema:capturedRead.schema},
 {...namedRead,available_at_ms:120000},
 {...namedRead,snapshot:{...namedRead.snapshot,content_sha256:'sha256:invalid'}},
 {...namedRead,snapshot:{...namedRead.snapshot,definitions:Array(33).fill(namedRead.snapshot.definitions[0])}},
 {...namedRead,snapshot:{...namedRead.snapshot,
  definitions:[{...namedRead.snapshot.definitions[0],body:[futureNode]}]}},
 {...namedRead,spec:{...namedRead.spec,signal_step:'hidden'}},
 {...namedRead,spec:{...namedRead.spec,graph:{...namedRead.spec.graph,nodes:[futureNode]}}},
 {...namedRead,spec:{...namedRead.spec,graph:{...namedRead.spec.graph,
  nodes:[{...namedRead.spec.graph.nodes[0],function:{name:'identity',revision:4294967296}}]}}},
 {...namedRead,spec:{...namedRead.spec,graph:{...namedRead.spec.graph,
  nodes:[{...namedRead.spec.graph.nodes[0],arguments:Array(17).fill('close')}]}}},
];
const badNamedReplays=[
 {...namedReplay,artifact_id:'a'.repeat(64)},
 {...namedReplay,account:'account_forbidden'},
 {...namedReplay,snapshot:namedRead.snapshot},
];
const oversizedNamed={...namedRead,snapshot:{...namedRead.snapshot,
 definitions:Array.from({length:32},(_,revision)=>({
  ...namedRead.snapshot.definitions[0],key:{name:'identity',revision},
  body:Array.from({length:28},(_,index)=>({type:'step',id:'step_'+index,op:'scale_series',
   input:'value',factor:1.123456789})),
 }))}};
fail(matches({oneOf:ACTION_SCHEMAS.research},oversizedNamed)&&
 !validTool('research',oversizedNamed),
 'named graph byte cap rejects large definitions even within all structural bounds');
for(const [positive,negative] of [[namedRead,badNamedReads],[namedReplay,badNamedReplays]]){
 const {action,...request}=positive;
 fail(validCapturedNamedGraphSignalRequest(action,request)&&
  !validCapturedNamedGraphSignalRequest(action,positive)&&!isExecutionMutation('research',action),
  'named capture and replay dispatch closed Research-only read DTOs');
 for(const bad of negative)fail(!validTool('research',bad),'malformed named graph request admitted');
 payloadFixtures.push({tool:'research',action:action+'_strict',positive,negative});
}
console.log('research_captured_named_graph_signal_strict_read_only PASS');
