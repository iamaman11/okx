import {mcpApi,operationTrace,projectNativeResponse} from './mcp.js';
import {EVALUATE_CAPTURED_GRAPH_SIGNAL,EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL,REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL,MULTIVARIATE_STUDY_ACTION,HYPOTHESIS_STUDY_ACTION,HYPOTHESIS_FAMILY_ACTION,BASKET_BACKTEST_ACTION,LINEAR_BACKTEST_ACTION,MIXED_BACKTEST_ACTION,DATED_SOURCE_ACTION,DATED_BACKTEST_ACTION,isScopedResearchAction,PUBLIC_TOOLS} from './execution_tools.js';
import {payloadFixtures} from './execution_tools.test.js';
import {CONTROL_ATTEST_DEADLINE_MS,MAX_BODY_BYTES,isObject,type Json} from './shared.js';
const ctx={auth:{scope:['mcp:use']}};
const nativeMetadata={generated_at:'2026-10-23T00:00:00.123456789Z',
 result_schema:'okx.product/v1',quality:'FRESH',warnings:[] as string[],failure:null};
const originJob='a'.repeat(64);
const researchTrace=operationTrace('research','request:req_original_01',{
 request_id:'req_diagnostic_02',status:'partial',data:{schema:'okx.research-job-diagnostics/v1',
  state:'OBSERVED',reason_code:'JOB_SNAPSHOT',job:{id:originJob,state:'completed',
   origin_invocation:'req_original_01',result_ref:'b'.repeat(64)}}
});
if(researchTrace.state!=='OBSERVED'||researchTrace.job_id!==originJob||
 researchTrace.subject?.kind!=='research_job'||researchTrace.subject.job_id!==originJob||
 researchTrace.origin_request_id!=='req_original_01'||
 researchTrace.diagnostic_request_id!=='req_diagnostic_02'||
 researchTrace.next_action!=='research.result'||researchTrace.read_only!==true)
 throw Error('correlated Research job has no readable operation trace');
const forgedTrace=operationTrace('research','request:req_different',{
 request_id:'req_diagnostic_02',status:'partial',data:{schema:'okx.research-job-diagnostics/v1',
  state:'OBSERVED',job:{id:originJob,state:'completed',origin_invocation:'req_original_01'}}
});
if(forgedTrace.state!=='NOT_EVALUATED'||forgedTrace.job_id!==null||forgedTrace.subject!==null)
 throw Error('foreign Research origin incorrectly promoted to observed job');
const nativeIntentTrace=operationTrace('operation','intent:abc',{
 request_id:'req_read',status:'partial',data:{schema:'okx.operation-diagnostics/v1',
  family:'native_intent',reference:'intent:abc',state:'posting',stage:'posting',
  intent:{intent_id:'abc'},
  missing_evidence:['AUTHORITATIVE_ORDER_READBACK'],next_action:'trade.status'}
});
if(nativeIntentTrace.state!=='OBSERVED'||nativeIntentTrace.first_unproven_fact!==
 'AUTHORITATIVE_ORDER_READBACK'||nativeIntentTrace.next_action!=='trade.status'||
 nativeIntentTrace.subject?.kind!=='trade_intent'||nativeIntentTrace.subject.intent_id!=='abc')
 throw Error('Engine native intent stage was lost');
if(operationTrace('operation','intent:wrong',{
 request_id:'req_read',status:'partial',data:{schema:'okx.operation-diagnostics/v1',
 family:'native_intent',reference:'intent:abc',state:'posting',stage:'posting',
 intent:{intent_id:'abc'}}}).state!=='NOT_EVALUATED')
 throw Error('foreign Engine intent incorrectly promoted to observed');
const engineRequestTrace=operationTrace('operation','request:req_initial_trade',{
 request_id:'req_diagnostic',status:'partial',data:{schema:'okx.operation-diagnostics/v1',
 family:'native_intent',reference:'request:req_initial_trade',origin_request_id:'req_initial_trade',
 resolved_intent_reference:'intent:intent_123',state:'POSTING',stage:'POSTING',
 intent:{intent_id:'intent_123'},
 missing_evidence:['AUTHORITATIVE_VENUE_ORDER_READBACK']}
});
if(engineRequestTrace.state!=='OBSERVED'||engineRequestTrace.reference_kind!=='request_id'||
 engineRequestTrace.origin_request_id!=='req_initial_trade'||
 engineRequestTrace.subject?.kind!=='trade_intent'||engineRequestTrace.subject.intent_id!=='intent_123'||
 engineRequestTrace.first_unproven_fact!=='AUTHORITATIVE_VENUE_ORDER_READBACK')
 throw Error('durable Engine request-to-intent correlation not projected');
const forgedEngineTrace=operationTrace('operation','request:req_initial_trade',{
 request_id:'req_diagnostic',status:'partial',data:{schema:'okx.operation-diagnostics/v1',
 family:'native_intent',reference:'request:req_initial_trade',origin_request_id:'req_other',
 resolved_intent_reference:'intent:intent_123',intent:{intent_id:'intent_123'},state:'POSTING'}
});
if(forgedEngineTrace.state!=='NOT_EVALUATED'||forgedEngineTrace.origin_request_id!==null||
 forgedEngineTrace.subject!==null)
 throw Error('foreign Engine request-to-intent binding promoted to observed');
for(const [label,reference,record] of [
 ['wrong intent row','intent:intent_123',{family:'native_intent',intent:{intent_id:'other'}}],
 ['missing request target','request:req_initial_trade',{family:'native_intent',intent:{intent_id:'other'},
   origin_request_id:'req_initial_trade',resolved_intent_reference:'intent:intent_123'}],
 ['unknown intent state','intent:intent_123',{family:'native_intent',intent:{intent_id:'intent_123'},
   state:'REPLAY_WITHOUT_SQL'}],
] as const){
 const trace=operationTrace('operation',reference,{request_id:'req_diagnostic',status:'partial',
  data:{schema:'okx.operation-diagnostics/v1',reference,state:'POSTING',...record}});
 if(trace.state!=='NOT_EVALUATED'||trace.subject!==null||trace.origin_request_id!==null)
  throw Error(`Engine malformed owner subject promoted: ${label}`);
}
const releaseTrace=operationTrace('operation','terminal_release:intent_123',{
 request_id:'req_read',status:'partial',data:{schema:'okx.operation-diagnostics/v1',
 family:'terminal_release',reference:'terminal_release:intent_123',state:'OBSERVED',
 operation:{state:'OBSERVED',required_evidence:'current_governance',
  next_action:'read_trade_status_for_authoritative_result',
  snapshot:{intent_id:'intent_123',stage:'Authority'}}}
});
if(releaseTrace.state!=='OBSERVED'||releaseTrace.subject?.kind!=='terminal_release'||
 releaseTrace.subject.intent_id!=='intent_123'||
 releaseTrace.first_unproven_fact!=='CURRENT_GOVERNANCE'||
 releaseTrace.observed_stage!=='Authority'||
 releaseTrace.next_action!=='read_trade_status_for_authoritative_result')
 throw Error('terminal release owner snapshot lost its exact subject or action');
const wrongRelease=operationTrace('operation','terminal_release:intent_123',{
 request_id:'req_read',status:'partial',data:{schema:'okx.operation-diagnostics/v1',
 family:'terminal_release',reference:'terminal_release:intent_123',state:'OBSERVED',
 operation:{snapshot:{intent_id:'different',stage:'Authority'}}}
});
if(wrongRelease.state!=='NOT_EVALUATED'||wrongRelease.subject!==null)
 throw Error('foreign terminal release intent was promoted');
const protectionTrace=operationTrace('operation','order_client_alias',{
 request_id:'req_read',status:'partial',data:{schema:'okx.operation-diagnostics/v1',
 reference:'order_client_alias',state:'OBSERVED',operation:{
 state:'OBSERVED',current_boundary:'SIGNED_ORDER_READBACK',
 snapshot:{operation_id:'cleanup_123',client_order_id:'order_client_alias',stage:'VERIFIED',
 first_unproven_boundary:'SIGNED_ORDER_READBACK',next_action:'trade.status'}}}
});
if(protectionTrace.state!=='OBSERVED'||protectionTrace.subject?.kind!=='protection_operation'||
 protectionTrace.subject.operation_id!=='cleanup_123'||
 protectionTrace.first_unproven_fact!=='SIGNED_ORDER_READBACK'||
 protectionTrace.next_action!=='trade.status')
 throw Error('protection alias did not resolve to owner operation identity');
const wrongProtection=operationTrace('operation','unrelated_alias',{
 request_id:'req_read',status:'partial',data:{schema:'okx.operation-diagnostics/v1',
 reference:'unrelated_alias',state:'OBSERVED',operation:{
 snapshot:{operation_id:'cleanup_123',client_order_id:'known_order'}}}
});
if(wrongProtection.state!=='NOT_EVALUATED'||wrongProtection.subject!==null)
 throw Error('unrelated protection alias was promoted by outer reference echo');
const accountRefusal=operationTrace('operation','request:req_missing_account',{
 request_id:'req_read',status:'partial',data:{scope:'engine',stage:'operation',
 reason_code:'ACCOUNT_REQUIRED',quality:'partial',retryable:false,blockers:['ACCOUNT_REQUIRED'],
 next_action:'supply an authorized account and operation reference'}
});
if(accountRefusal.state!=='NOT_EVALUATED'||accountRefusal.subject!==null||
 accountRefusal.reason_code!=='ACCOUNT_REQUIRED'||
 accountRefusal.first_unproven_fact!=='AUTHORIZED_ACCOUNT_AND_OPERATION_REFERENCE'||
 accountRefusal.next_action!=='supply_authorized_account_and_operation_reference')
 throw Error('account preflight denial lost its safe next action');
const forgedRefusal=operationTrace('operation','intent:abc',{
 request_id:'req_read',status:'partial',data:{scope:'research',stage:'operation',
 reason_code:'ACCOUNT_REQUIRED',quality:'partial',retryable:false,blockers:['ACCOUNT_REQUIRED']}
});
if(forgedRefusal.reason_code==='ACCOUNT_REQUIRED'||forgedRefusal.state!=='NOT_EVALUATED')
 throw Error('foreign account refusal was accepted');
// Each finance subject is attested by its *own* durable owner identity. A
// local cancel ACK never implies venue terminal state; a replace candidate
// never proves which original order was cancelled.
const financeKey='trade_key_12345678';
const financeSubjectBase={schema:'okx.operation-diagnostics/v1',
 owner:'execution.unified_finance',account:'okx:demo:fixture',installation_id:'okx_v2_fixture',
 reference_kind:'idempotency_key',read_only:true,quality:'partial',history:'UNKNOWN',
 causal_history:'NOT_RECONSTRUCTED'};
const cancelData={...financeSubjectBase,family:'cancel',reference:`cancel:${financeKey}`,
 state:'OBSERVED',observed_stage:'CANCEL_STARTED_SQL_ONLY',
 first_unproven_fact:'CANCEL_VENUE_ACK_AND_FINAL_STATE',
 reason_code:'CANCEL_POSTING_OUTCOME_UNKNOWN',
 next_action:'inspect_original_order_status_do_not_resend',
 operation:{kind:'cancel',operation_id:financeKey,committed_at_ms:1234}};
const cancelTrace=operationTrace('operation',`cancel:${financeKey}`,{
 request_id:'req_read',status:'partial',data:cancelData});
if(cancelTrace.state!=='OBSERVED'||cancelTrace.reference_kind!=='idempotency_key'||
 cancelTrace.subject?.kind!=='cancel_operation'||cancelTrace.subject.operation_id!==financeKey||
 cancelTrace.first_unproven_fact!=='CANCEL_VENUE_ACK_AND_FINAL_STATE'||
 cancelTrace.observed_stage!=='CANCEL_STARTED_SQL_ONLY'||
 cancelTrace.next_action!=='inspect_original_order_status_do_not_resend'||
 cancelTrace.origin_request_id!==null||cancelTrace.quality!=='partial'||cancelTrace.history!=='UNKNOWN')
 throw Error('cancel SQL receipt was converted into a false venue outcome');
const closeData={...financeSubjectBase,family:'close',reference:`close:${financeKey}`,
 state:'OBSERVED',observed_stage:'RESERVED',
 first_unproven_fact:'ORIGINAL_CLOSE_TARGET_AND_CURRENT_VENUE_STATE',
 reason_code:'DURABLE_CLOSE_INTENT_ONLY',next_action:'trade.status',
 intent:{intent_id:'close_intent_42',idempotency_key:financeKey,operation:'close',state:'RESERVED'}};
const closeTrace=operationTrace('operation',`close:${financeKey}`,{
 request_id:'req_read',status:'partial',data:closeData});
if(closeTrace.state!=='OBSERVED'||closeTrace.subject?.kind!=='close_intent'||
 closeTrace.subject.intent_id!=='close_intent_42'||
 closeTrace.first_unproven_fact!=='ORIGINAL_CLOSE_TARGET_AND_CURRENT_VENUE_STATE')
 throw Error('close SQL intent was not bound to its own idempotency identity');
const replaceData={...financeSubjectBase,family:'replace',reference:`replace:${financeKey}`,
 state:'NOT_EVALUATED',observed_stage:'IDEMPOTENCY_KEY_INTENT_OBSERVED',
 first_unproven_fact:'REPLACE_COMMAND_AND_ORIGINAL_REFERENCE_BINDING',
 reason_code:'REPLACE_ORIGIN_UNVERIFIED',next_action:'inspect_original_and_replacement_status_do_not_resend',
 causal_link:'UNVERIFIED',candidate_new_intent:{intent_id:'candidate_42',idempotency_key:financeKey}};
const replaceTrace=operationTrace('operation',`replace:${financeKey}`,{
 request_id:'req_read',status:'partial',data:replaceData});
if(replaceTrace.state!=='NOT_EVALUATED'||replaceTrace.subject!==null||
 replaceTrace.reason_code!=='REPLACE_ORIGIN_UNVERIFIED'||
 replaceTrace.first_unproven_fact!=='REPLACE_COMMAND_AND_ORIGINAL_REFERENCE_BINDING'||
 replaceTrace.next_action!=='inspect_original_and_replacement_status_do_not_resend')
 throw Error('unverified replacement causality was promoted to observed');
for(const [label,reference,changed] of [
 ['wrong cancel receipt',`cancel:${financeKey}`,{operation:{...cancelData.operation,operation_id:'other_key_1234'}}],
 ['wrong cancel kind',`cancel:${financeKey}`,{operation:{...cancelData.operation,kind:'replace'}}],
 ['missing account',`cancel:${financeKey}`,{account:''}],
 ['wrong owner',`cancel:${financeKey}`,{owner:'research'}],
 ['wrong identity kind',`cancel:${financeKey}`,{reference_kind:'request_id'}],
 ['cross family',`close:${financeKey}`,{reference:`close:${financeKey}`}],
] as const){
 const trace=operationTrace('operation',reference,{request_id:'req_read',status:'partial',
  data:{...cancelData,...changed}});
 if(trace.state!=='NOT_EVALUATED'||trace.subject!==null)
  throw Error(`forged cancel operation promoted: ${label}`);
}
for(const [label,changed] of [
 ['wrong close key',{intent:{...closeData.intent,idempotency_key:'different_key_123'}}],
 ['wrong close operation',{intent:{...closeData.intent,operation:'open'}}],
 ['missing installation',{installation_id:''}],
 ['wrong family',{family:'cancel'}],
] as const){
 const trace=operationTrace('operation',`close:${financeKey}`,{request_id:'req_read',
  status:'partial',data:{...closeData,...changed}});
 if(trace.state!=='NOT_EVALUATED'||trace.subject!==null)
  throw Error(`forged close intent promoted: ${label}`);
}
const forgedReplace=operationTrace('operation',`replace:${financeKey}`,{
 request_id:'req_read',status:'partial',data:{...replaceData,state:'OBSERVED',
 intent:{...closeData.intent,operation:'replace'}}});
if(forgedReplace.state!=='NOT_EVALUATED'||forgedReplace.subject!==null)
 throw Error('forged replace outcome promoted without original reference binding');
console.log('read_only_operation_trace_reference_binding PASS');
for(const unauthorized of [{}, {auth:{scope:['research:read']}}, {auth:{scope:[]}}]){
 const forbidden=await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({
  jsonrpc:'2.0',id:101,method:'tools/call',params:{name:'research',arguments:{action:'benchmark',idempotency_key:'test_auth_deny_01'}}
 })}),{RUNTIME:{idFromName:()=>{throw Error('unauthorized request reached Research');}}} as any,unauthorized);
 if(forbidden.status!==403)throw Error('Research MCP request bypassed authenticated mcp:use scope');
}
// A shape that merely implements `.includes()` must not impersonate the
// provider's verified string[] scopes, even in a forged direct handler call.
for(const malformedCtx of [
 {auth:{scope:'mcp:use'}},
 {auth:{scope:{includes:()=>true}}},
] as unknown[]){
 const forbidden=await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({
  jsonrpc:'2.0',id:102,method:'tools/call',params:{name:'research',arguments:{action:'capabilities'}}
 })}),{RUNTIME:{idFromName:()=>{throw Error('forged OAuth scope reached Research');}}} as any,
 malformedCtx as Parameters<typeof mcpApi.fetch>[2]);
 if(forbidden.status!==403)throw Error('forged OAuth scope was accepted as verified array');
}
console.log('mcp_provider_scope_shape_fail_closed PASS');
// Model-visible trading operations are separately named and have no caller
// action selector. The legacy test fixtures continue to describe native calls.
const publicArgs=(name:string,args:any)=>{
 if(name!=='trade'&&!(name==='research'&&isScopedResearchAction(args.action)))return {name,arguments:args};
 const {action,...input}=args;
 return {name:name+'.'+action,arguments:input};
};
const call=(method:string,params?:unknown)=>mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:1,method,params})}),{} as any,ctx);
// Parse and bound the actual request before routing. Invalid envelopes must
// remain JSON-RPC errors, never unhandled Worker exceptions or native calls.
for(const malformed of [null,[],42,{method:'tools/list',id:1},
 {jsonrpc:'1.0',method:'tools/list',id:1},
 {jsonrpc:'2.0',method:'tools/list'},
 {jsonrpc:'2.0',method:'tools/list',id:true}]){
 const response=await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify(malformed)}),{} as any,ctx);
 const rpc:any=await response.json();
 if(rpc.error?.code!==-32600)throw Error('malformed JSON-RPC envelope was accepted');
}
const notification=await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({jsonrpc:'2.0',method:'notifications/initialized'})}),{} as any,ctx);
if(notification.status!==202)throw Error('proper JSON-RPC notification was rejected');
const missingParams:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:1,method:'tools/call'})}),{} as any,ctx)).json();
if(missingParams.error?.code!==-32602||
 missingParams.error?.data?.reason_code!=='INVALID_TOOL_CALL_PARAMS'||
 missingParams.error?.data?.field_path!=='params'||
 missingParams.error?.data?.next_action!=='supply_tool_name_and_arguments')
 throw Error('missing tools/call params must explain the rejected shape');
const oversizedRequest=await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:'x'.repeat(MAX_BODY_BYTES+1)}),{} as any,ctx);
if(oversizedRequest.status!==413)throw Error('oversized MCP request was buffered or parsed');
console.log('mcp_bounded_input_and_strict_jsonrpc PASS');
const firstPage:any=await(await call('tools/list')).json();
if(firstPage.error||firstPage.result?.nextCursor!=='v2:p2')
 throw Error('tools/list must publish the fixed second-page cursor');
const secondPage:any=await(await call('tools/list',{cursor:firstPage.result.nextCursor})).json();
if(secondPage.error||secondPage.result?.nextCursor!=='v2:p3')
 throw Error('tools/list must publish the fixed third-page cursor');
const thirdPage:any=await(await call('tools/list',{cursor:secondPage.result.nextCursor})).json();
if(thirdPage.error||thirdPage.result?.nextCursor!=='v2:p4')
 throw Error('tools/list must publish the fourth-page cursor');
const fourthPage:any=await(await call('tools/list',{cursor:thirdPage.result.nextCursor})).json();
if(fourthPage.error||fourthPage.result?.nextCursor!=='v2:p5')
 throw Error('tools/list must publish the fifth-page cursor');
const fifthPage:any=await(await call('tools/list',{cursor:fourthPage.result.nextCursor})).json();
if(fifthPage.error||fifthPage.result?.nextCursor!==undefined)
 throw Error('last tools/list page must terminate without a cursor');
const pageBytes=[firstPage,secondPage,thirdPage,fourthPage,fifthPage].map(
 page=>new TextEncoder().encode(JSON.stringify(page)).byteLength);
const firstTools=firstPage.result.tools,secondTools=secondPage.result.tools,
 thirdTools=thirdPage.result.tools,fourthTools=fourthPage.result.tools,fifthTools=fifthPage.result.tools;
if(!Array.isArray(firstTools)||!Array.isArray(secondTools)||!Array.isArray(thirdTools)||
 JSON.stringify(firstTools.map((tool:any)=>tool.name))!==JSON.stringify(['accounts','strategies','market'])||
 JSON.stringify(secondTools.map((tool:any)=>tool.name))!==JSON.stringify(['research'])||
 JSON.stringify(thirdTools.map((tool:any)=>tool.name))!==JSON.stringify(['research.event_study','research.'+MULTIVARIATE_STUDY_ACTION,'research.'+HYPOTHESIS_STUDY_ACTION,'research.'+HYPOTHESIS_FAMILY_ACTION])||
 !Array.isArray(fourthTools)||JSON.stringify(fourthTools.map((tool:any)=>tool.name))!==JSON.stringify(['research.'+BASKET_BACKTEST_ACTION,'research.'+LINEAR_BACKTEST_ACTION,'research.'+MIXED_BACKTEST_ACTION,'research.'+DATED_SOURCE_ACTION,'research.'+DATED_BACKTEST_ACTION])||
 !Array.isArray(fifthTools)||JSON.stringify(fifthTools.slice(0,2).map((tool:any)=>tool.name))!==JSON.stringify(['portfolio','diagnostics'])||
 fifthTools.slice(2).some((tool:any)=>!tool.name.startsWith('trade.')))
 throw Error('tools/list pagination must preserve five fixed owner partitions');
const body:any={result:{tools:[...firstTools,...secondTools,...thirdTools,...fourthTools,...fifthTools]}};
const publishedNames=PUBLIC_TOOLS.map((tool:any)=>tool.name);
if(new Set(body.result.tools.map((tool:any)=>tool.name)).size!==publishedNames.length||
 JSON.stringify(body.result.tools.map((tool:any)=>tool.name))!==JSON.stringify(publishedNames))
 throw Error('tools/list pagination lost, reordered, or duplicated a strict public tool');
for(const [cursor,page] of [['v2:p2',secondPage],['v2:p3',thirdPage],['v2:p4',fourthPage],['v2:p5',fifthPage]] as const){
 const replay:any=await(await call('tools/list',{cursor})).json();
 if(JSON.stringify(replay.result)!==JSON.stringify(page.result))
  throw Error('tools/list cursor replay must be deterministic and idempotent');
}
for(const params of [null,42,'invalid',{cursor:5},{cursor:''},{cursor:'unknown'},
 {cursor:'okx.mcp.tools.v1:trade'},{cursor:'v2:p1'},{cursor:'v2:p6'},
 {cursor:firstPage.result.nextCursor+'|'+firstPage.result.nextCursor},
 {cursor:firstPage.result.nextCursor,extra:true},
 {cursor:secondPage.result.nextCursor,extra:true}]){
 const malformed:any=await(await call('tools/list',params)).json();
 if(malformed.error?.code!==-32602)
  throw Error('invalid or repeated tools/list cursor must be rejected deterministically');
}

for(const action of ['preview','execute','status','cancel','close','capabilities','preflight']){
 const tool=body.result.tools.find((t:any)=>t.name==='trade.'+action);
 if(!tool||!tool.inputSchema||'action' in tool.inputSchema.properties||
   !tool.annotations||tool.annotations.openWorldHint!==false||
   tool.annotations.readOnlyHint!==['preview','status','capabilities','preflight'].includes(action)||
   tool.annotations.destructiveHint!==['execute','cancel','close'].includes(action))
  throw Error('truthful trade metadata missing '+action);
}
if(body.result.tools.some((t:any)=>t.name==='trade'))throw Error('generic trade must not remain model-callable');
const marketTool=body.result.tools.find((t:any)=>t.name==='market');
if(!marketTool||marketTool.annotations?.readOnlyHint!==false||
 marketTool.annotations?.destructiveHint!==false||
 marketTool.annotations?.openWorldHint!==false||
 !marketTool.description.includes('screen may create job'))
 throw Error('market.screen persists Research jobs; mixed market descriptor must not claim read-only');
const screenSchema=marketTool.inputSchema.oneOf.find((branch:any)=>
 branch.properties?.action?.enum?.includes('screen'));
const rollingStep=screenSchema?.properties?.composition?.properties?.steps?.items;
if(!rollingStep?.properties?.op?.enum?.includes('rolling_quantile')||
 !rollingStep?.properties?.op?.enum?.includes('rolling_frequency')||
 rollingStep.properties.quantile_bps?.type!=='integer'||
 rollingStep.properties.quantile_bps?.minimum!==0||
 rollingStep.properties.quantile_bps?.maximum!==10000)
 throw Error('tools/list must discover bounded quantile and frequency via the existing market composition');

if(body.result.tools.length!==publishedNames.length||pageBytes.some(size=>size>24576-512))
 throw Error(`tools/list strict 512-byte reserve ${pageBytes.join('/')}`);
for(const fixture of payloadFixtures){
 const r:any=await(await call('tools/call',publicArgs(fixture.tool,fixture.negative[0]))).json();
 const data=r.error?.data;
 if(r.error?.code!==-32602||!data||
   !/^[A-Z][A-Z0-9_]+$/.test(data.reason_code)||
   !/^[a-z_.$\[\]0-9]+$/.test(data.field_path)||
   typeof data.expected!=='string'||!data.expected||data.expected.length>96||
   !/^[a-z_]+$/.test(data.next_action)||
   JSON.stringify(data).length>512)
  throw Error(`schema error is not bounded or operator-actionable: ${fixture.tool}.${fixture.action}`);
}
const unconfirmedStart:any=await(await call('tools/call',{name:'strategies',arguments:{
 action:'start',account:'fixture',instance_id:'alpha',idempotency_key:'start_fixture'
}})).json();
if(unconfirmedStart.error?.code!==-32602||!unconfirmedStart.error.message.includes('configuration_digest')||
 unconfirmedStart.error.data.reason_code!=='STRATEGY_CONFIRMATION_REQUIRED'||
 unconfirmedStart.error.data.next_action!=='inspect_strategy_status_then_supply_confirmation')
 throw Error('old strategy start must explain the missing confirmation');
const schemaError=(input:unknown,blockedEnv:unknown)=>mcpApi.fetch(new Request('https://fixture/mcp',{
 method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:23,method:'tools/call',params:input})}),
 blockedEnv as Parameters<typeof mcpApi.fetch>[1],ctx);
const forbiddenDispatch={RUNTIME:{idFromName:()=>{throw Error('INVALID_RPC_DISPATCH_REACHED_NATIVE');}}};
for(const [label,params,reason,next_action] of [
 ['bad name',{name:123,arguments:{}},'INVALID_TOOL_NAME','consult_tools_list'],
 ['no argument object',{name:'research',arguments:null},'INVALID_TOOL_ARGUMENTS','supply_tool_arguments_object'],
 ['unknown tool',{name:'private_token_value',arguments:{}},'UNKNOWN_TOOL','consult_tools_list'],
 ['duplicated trade selector',{name:'trade.status',arguments:{action:'execute'}},
  'FORBIDDEN_ACTION_SELECTOR','omit_action_selector'],
 ['duplicated Research selector',{name:'research.'+MULTIVARIATE_STUDY_ACTION,arguments:{action:'cancel'}},
  'FORBIDDEN_ACTION_SELECTOR','omit_action_selector'],
 ['unpublished generic Research selector',{name:'research',arguments:{action:MULTIVARIATE_STUDY_ACTION}},
  'SCOPED_RESEARCH_TOOL_REQUIRED','consult_tools_list'],
] as const){
 const response:any=await(await schemaError(params,forbiddenDispatch)).json();
 const detail=response.error?.data;
 if(response.error?.code!==-32602||detail?.reason_code!==reason||
    detail?.next_action!==next_action||
    JSON.stringify(response).includes('private_token_value'))
  throw Error(`unpublished or malformed MCP invocation not safely explained: ${label}`);
}
// Own JSON keys and prototype-like names must not exploit inherited schema
// members, mutate the tool descriptor, or route to the native owner.
for(const [label,json] of [
 ['root constructor','{"action":"capabilities","constructor":"PRIVATE_ACCESS_TOKEN"}'],
 ['root toString','{"action":"capabilities","toString":"PRIVATE_ACCESS_TOKEN"}'],
 ['root prototype','{"action":"capabilities","__proto__":"PRIVATE_ACCESS_TOKEN"}'],
 ['nested constructor',`{"action":"retention","operation":{"type":"inspect","job_id":"${'a'.repeat(64)}","constructor":"PRIVATE_ACCESS_TOKEN"}}`],
 ['nested prototype',`{"action":"retention","operation":{"type":"inspect","job_id":"${'a'.repeat(64)}","__proto__":"PRIVATE_ACCESS_TOKEN"}}`],
] as const){
 const response:any=await(await schemaError({name:'research',arguments:JSON.parse(json)},
   forbiddenDispatch)).json();
 if(response.error?.code!==-32602||!response.error?.data?.next_action||
   JSON.stringify(response).includes('PRIVATE_ACCESS_TOKEN'))
  throw Error(`prototype-like field bypassed schema or leaked caller payload: ${label}`);
}
const wrongEnumFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='record_decision')!.positive;
const wrongEnum:any=await(await schemaError({name:'research',arguments:{...wrongEnumFixture,
 status:'PRIVATE_ACCESS_TOKEN'}},forbiddenDispatch)).json();
if(wrongEnum.error?.code!==-32602||wrongEnum.error?.data?.reason_code!=='INVALID_FIELD_VALUE'||
 wrongEnum.error?.data?.field_path!=='status'||
 wrongEnum.error?.data?.next_action!=='choose_allowed_value'||
 !Array.isArray(wrongEnum.error?.data?.allowed)||
 JSON.stringify(wrongEnum).includes('PRIVATE_ACCESS_TOKEN')||
 JSON.stringify(wrongEnum.error.data).length>512)
 throw Error('bounded allowed-values schema hint was missing or echoed caller input');
const portfolioScopeFixture=payloadFixtures.find(x=>x.tool==='portfolio'&&x.action==='summary')!.positive;
for(const action of ['summary','history']){
 const response:any=await(await schemaError({name:'portfolio',arguments:{
  ...portfolioScopeFixture,action,accounts:[]
 }},forbiddenDispatch)).json();
 if(response.error?.code!==-32602||response.error?.data?.reason_code!=='INVALID_FIELD_VALUE'||
  response.error?.data?.field_path!=='accounts'||response.error?.data?.expected!=='array length 1..32')
  throw Error('empty portfolio account scope must be rejected before native dispatch: '+action);
}
console.log('mcp_empty_portfolio_scope_fail_closed PASS');
const emaValidationFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='validate')!.positive;
const reversedEma:any=await(await schemaError({name:'research',arguments:{
 ...emaValidationFixture,parameters:{fast:8,slow:3}
}},forbiddenDispatch)).json();
if(reversedEma.error?.code!==-32602||reversedEma.error?.data?.reason_code!=='INCOMPATIBLE_FIELDS'||
 reversedEma.error?.data?.field_path!=='parameters.fast'||
 reversedEma.error?.data?.expected!=='1 <= fast < slow <= 1000')
 throw Error('reversed EMA periods must be explained before native dispatch');
console.log('mcp_research_ema_period_relation_fail_closed PASS');
const periodFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action===MULTIVARIATE_STUDY_ACTION)!.positive;
const {action:_periodAction,...periodArgs}=periodFixture;
const invalidPeriod:any=await(await schemaError({name:'research.'+MULTIVARIATE_STUDY_ACTION,arguments:{
 ...periodArgs,study:{...periodArgs.study,graph:{...periodArgs.study.graph,
  steps:[{id:'corr',op:'rolling_pearson',input:'btc',other:'eth',period:10}],result_steps:['corr']}}
}},forbiddenDispatch)).json();
if(invalidPeriod.error?.code!==-32602||invalidPeriod.error?.data?.reason_code!=='INVALID_FIELD_VALUE'||
 invalidPeriod.error?.data?.field_path!=='study.graph.steps[0].period'||
 invalidPeriod.error?.data?.expected!=='integer in [30, 1000]')
 throw Error('multivariate correlation window must be explained before native dispatch');
console.log('mcp_multivariate_composition_period_fail_closed PASS');
console.log('mcp_safe_actionable_schema_errors_and_prototype_fail_closed PASS');
console.log(`tools_list_actual_serialized PASS ${publishedNames.length} tools in five pages ${pageBytes.join('/')} bytes`);

const fixture=payloadFixtures.find(x=>x.tool==='trade'&&x.action==='execute')!;
let earlyRequestId='';
const env:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
 earlyRequestId=JSON.parse(String(init.body)).request_id;
 return Response.json({schema:'okx.direct-transport.result/v1',status:'FAILED',
  reason:'MUTATION_OUTCOME_UNKNOWN_RECONCILE_EXACT_INTENT',retryable:false});
}})}};
const unknown:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:2,method:'tools/call',params:publicArgs('trade',fixture.positive)})}),env,ctx)).json();
if(unknown.result.structuredContent.status!=='unknown'||unknown.result.structuredContent.retryable!==false||
 unknown.result.structuredContent.request_id!==earlyRequestId||!unknown.result.structuredContent.as_of_ms)
 throw Error('pre-delivery UNKNOWN lost the exact native request_id');
for(const [tool,args,scope,next] of [
 ['research',{action:'capabilities'},'research','inspect_research_job_or_idempotency_receipt'],
 ['trade',fixture.positive,'engine','inspect_exact_intent']
] as const){
 let sentId='';
 const mismatchEnv:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
  sentId=JSON.parse(String(init.body)).request_id;
  return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:'req_different_native',
   status:'completed',quality:'FRESH',warnings:[],result:{state:'completed'}});
 }})}};
 const actual:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
  body:JSON.stringify({jsonrpc:'2.0',id:3,method:'tools/call',params:publicArgs(tool,args)})}),mismatchEnv,ctx)).json();
 const projected=actual.result?.structuredContent;
 if(projected?.status!=='unknown'||projected?.request_id!==sentId||
   projected?.reason_code!=='RESPONSE_REQUEST_ID_MISMATCH'||projected?.retryable!==false||
   projected?.next_action!==next||projected?.scope!==scope||projected?.data!==null)
  throw Error('mismatched native reply falsely claimed operation success '+tool);
}
console.log('mcp_exact_request_identity_fail_closed PASS');
// /dispatch accepts only exact versioned native success and typed transport
// failure; arbitrary objects, old schemas and contradictory envelopes may not
// become `completed`. A malformed reply after a mutation is UNKNOWN, never
// evidence of a safe retry.
const invalidDoReplies:[string,(requestId:string)=>unknown][]=[
 ['empty object',()=>({})],
 ['junk object',()=>({junk:'ok',execution_outcome:'success'})],
 ['schemaless completed',()=>({status:'completed',data:{ok:true}})],
 ['unknown schema',id=>({schema:'okx.agent.response/v999',request_id:id,
  status:'completed',result:{ok:true}})],
 ['fake typed success',()=>({schema:'okx.direct-transport.result/v1',status:'COMPLETED',
  reason:'SUCCESS',data:{ok:true}})],
 ['direct failure with nested native success',id=>({schema:'okx.direct-transport.result/v1',
  status:'FAILED',reason:'TRANSPORT_FAILURE',data:{schema:'okx.agent.response/v1',...nativeMetadata,
   request_id:id,status:'completed',result:{ok:true}}})],
 ['schemaless failure with nested native success',id=>({status:'FAILED',reason:'TRANSPORT_FAILURE',
  data:{schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,
   status:'completed',quality:'FRESH',warnings:[],result:{ok:true}}})],
 ['schemaless success wrapping native data',id=>({status:'completed',
  data:{schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,status:'completed',result:{ok:true}}})],
 ['schemaless success wrapping native result',id=>({status:'completed',
  result:{schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,status:'completed',result:{ok:true}}})],
 ['native failure with result',id=>({schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,
  status:'rejected',result:{status:'completed',ok:true},
  failure:{code:'ACCOUNT_UNAVAILABLE',message:'private credential',retryable:true}})],
 ['native failure missing retry flag',id=>({schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,
  status:'failed',result:null,failure:{code:'ACCOUNT_UNAVAILABLE',message:'private credential'}})],
 ['native failure extra field',id=>({schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,
  status:'failed',result:null,failure:{code:'ACCOUNT_UNAVAILABLE',message:'private credential',retryable:false,private_token:'secret_engine_token'}})],
 ['native failure root retry override',id=>({schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,
  status:'failed',result:null,retryable:true,failure:{code:'ACCOUNT_UNAVAILABLE',message:'private credential',retryable:false}})],
 ['direct array status',()=>({schema:'okx.direct-transport.result/v1',status:['FAILED'],
  reason:'RUNTIME_OFFLINE',retryable:true})],
 ...[
  ['missing native owner clock',{generated_at:undefined}],
  ['impossible native owner clock',{generated_at:'2026-02-31T00:00:00Z'}],
  ['missing native product schema',{result_schema:undefined}],
  ['foreign native product schema',{result_schema:'okx.product/v999'}],
  ['unknown native quality',{quality:'complete'}],
  ['structured native quality',{quality:{debug_path:'secret_engine_token'}}],
  ['missing native warnings',{warnings:undefined}],
  ['invalid native warning',{warnings:[{private_token:'secret_engine_token'}]}],
  ['missing explicit failure field',{failure:undefined}],
 ].map(([label,change])=>[label,(id:string)=>({schema:'okx.agent.response/v1',
   ...nativeMetadata,request_id:id,status:'completed',result:{ok:true},...change as object})] as
   [string,(id:string)=>unknown]),
 ['native completed plus failure',id=>({schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,
  status:'completed',result:{ok:true},failure:{code:'FAILED',message:'private',retryable:false}})],
 ['native success missing result',id=>({schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,
  status:'completed',quality:'FRESH',warnings:[]})],
 ['native completed without product',id=>({schema:'okx.agent.response/v1',...nativeMetadata,
  request_id:id,status:'completed',result:null})],
 ['native contradictory job identity',id=>({schema:'okx.agent.response/v1',...nativeMetadata,
  request_id:id,status:'completed',result:{id:'job_one',job_id:'job_two',state:'queued'}})],
 ['native invalid job identity',id=>({schema:'okx.agent.response/v1',...nativeMetadata,
  request_id:id,status:'completed',result:{id:'job\nsecret_engine_token',state:'running'}})],
 // A native failure code is an ASCII, upper-case, bounded identifier, never
 // a raw exception, secret, path, terminal control sequence or Unicode text.
 ...[
  ['raw exception','Error: private credential secret_engine_token'],
  ['absolute path','/srv/private/token-store/engine-secret.json'],
  ['oversized code','SECRET_ENGINE_TOKEN'.repeat(8192)],
  ['empty code',''],
  ['terminal escape','ORDER_FAILED\u001b[31msecret'],
  ['Unicode code','РУССКИЙ_ОТКАЗ'],
  ['embedded newline','ACCOUNT_UNAVAILABLE\nprivate'],
 ].map(([label,code])=>[label,(id:string)=>({schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,
    status:'rejected',result:null,quality:'NOT_READY',warnings:[],
    failure:{code,message:'private diagnostic secret_engine_token',retryable:true}})] as
    [string,(id:string)=>unknown]),
 ['non-boolean native retry',id=>({schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,
  status:'rejected',result:null,failure:{code:'ACCOUNT_UNAVAILABLE',retryable:'false'}})],
 ['private direct reason',()=>({schema:'okx.direct-transport.result/v1',status:'FAILED',
  reason:'Bearer private credential not for public logs',retryable:false})],
];
for(const [label,makeReply] of invalidDoReplies){
 for(const [tool,args,mutation,scope,nextAction] of [
  ['research',{action:'capabilities'},false,'research','inspect_diagnostics'],
  ['trade',fixture.positive,true,'engine','inspect_exact_intent'],
 ] as const){
  let sentId='';
  const invalidEnv:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
   sentId=JSON.parse(String(init.body)).request_id;
   return Response.json(makeReply(sentId));
  }})}};
  const actual:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
   body:JSON.stringify({jsonrpc:'2.0',id:313,method:'tools/call',params:publicArgs(tool,args)})}),invalidEnv,ctx)).json();
  const projected=actual.result?.structuredContent;
  if(projected?.status!==(mutation?'unknown':'failed')||
     projected.request_id!==sentId||projected.data!==null||projected.retryable!==false||
     projected.reason_code!==(mutation?'INVALID_RUNTIME_RESULT_OUTCOME_UNKNOWN':'INVALID_RUNTIME_RESULT')||
     projected.scope!==scope||projected.next_action!==nextAction||
     /private credential|secret_engine_token|token-store|\u001b|РУССКИЙ|ORDER_FAILED/.test(JSON.stringify(projected)))
   throw Error(`malformed /dispatch response became trusted: ${label} ${tool}: ${JSON.stringify(projected)}`);
 }
}
const directUnsafeNative=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,
 request_id:'req_unsafe_native',status:'rejected',result:null,
 failure:{code:'Error: /srv/private/secret_engine_token',
  message:'private diagnostic secret_engine_token',retryable:true}});
if(directUnsafeNative.status!=='failed'||directUnsafeNative.reason_code!=='INVALID_NATIVE_ENVELOPE'||
 directUnsafeNative.retryable!==false||directUnsafeNative.data!==null||
 JSON.stringify(directUnsafeNative).includes('secret_engine_token'))
 throw Error('direct native projection exposed an untyped secret-bearing failure code');
for(const [label,makeReply,expectedStatus,expectedReason] of [
 ['matched native',id=>({schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,
  status:'completed',quality:'FRESH',warnings:[],result:{marker:'native_ok'}}),'completed',undefined],
 ['matched direct',id=>({schema:'okx.direct-transport.result/v1',request_id:id,
  status:'FAILED',reason:'RUNTIME_OFFLINE',retryable:false}),'failed','RUNTIME_OFFLINE'],
 ['mismatched direct',()=>({schema:'okx.direct-transport.result/v1',request_id:'req_foreign',
  status:'FAILED',reason:'RUNTIME_OFFLINE',retryable:false}),'unknown','RESPONSE_REQUEST_ID_MISMATCH'],
] as [string,(id:string)=>unknown,string,string|undefined][]){
 let sentId='';
 const matchingEnv:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
  sentId=JSON.parse(String(init.body)).request_id;return Response.json(makeReply(sentId));
 }})}};
 const actual:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
  body:JSON.stringify({jsonrpc:'2.0',id:314,method:'tools/call',
   params:publicArgs('trade',fixture.positive)})}),matchingEnv,ctx)).json();
 const projected=actual.result?.structuredContent;
 if(projected?.status!==expectedStatus||projected.request_id!==sentId||
    (expectedReason!==undefined&&projected.reason_code!==expectedReason)||
    (expectedStatus==='completed'&&projected.data?.marker!=='native_ok'))
  throw Error(`typed dispatch ${label} did not preserve identity/outcome`);
}
const nativeClock=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,
 request_id:'req_native_clock',status:'completed',result:{marker:'owner_clock'}});
if(nativeClock.as_of_ms!==Date.parse(nativeMetadata.generated_at)||
 nativeClock.status!=='completed'||nativeClock.quality!=='FRESH')
 throw Error('native observation clock replaced by Edge clock');
console.log('mcp_native_metadata_exact_owner_clock PASS');
console.log('mcp_dispatch_protocol_fail_closed PASS '+invalidDoReplies.length+' invalid replies × 2 routes, native/direct matched and mismatched');
for(const [tool,args,expectedStatus,expectedReason] of [
 ['trade',fixture.positive,'unknown','MUTATION_OUTCOME_UNKNOWN_RECONCILE_EXACT_INTENT'],
 ['research',{action:'benchmark',idempotency_key:'research_benchmark_01'},'unknown',
  'RESEARCH_MUTATION_OUTCOME_UNKNOWN_CHECK_JOB'],
 ['research',{action:'capabilities'},'failed','EDGE_DISPATCH_UNAVAILABLE']
] as const){
 let sentId='';
 const interrupted:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
  sentId=JSON.parse(String(init.body)).request_id;
  throw Error('private transport detail must not escape');
 }})}};
 const actual:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
  body:JSON.stringify({jsonrpc:'2.0',id:4,method:'tools/call',params:publicArgs(tool,args)})}),interrupted,ctx)).json();
 const projected=actual.result?.structuredContent;
 if(projected?.request_id!==sentId||projected?.status!==expectedStatus||
   projected?.reason_code!==expectedReason||projected?.data!==null||
   JSON.stringify(projected).includes('private transport detail'))
  throw Error('transport exception lost correlation or leaked internals '+tool);
}
for(const action of ['capabilities','preflight'] as const){
 const read=payloadFixtures.find(x=>x.tool==='trade'&&x.action===action)!.positive;
 const unavailable:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async()=>{throw Error('offline');}})}};
 const response:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
  body:JSON.stringify({jsonrpc:'2.0',id:5,method:'tools/call',params:publicArgs('trade',read)})}),unavailable,ctx)).json();
 const result=response.result?.structuredContent;
 if(result?.status!=='failed'||result?.reason_code!=='EDGE_DISPATCH_UNAVAILABLE'||result?.next_action!=='inspect_diagnostics')
  throw Error(`read-only trade.${action} was classified as uncertain mutation`);
}
// A transport exception on inspect or collect(dry_run=true) has no catalog
// write; pin/unpin and real collect must instead reconcile before retry.
for(const [type,extras,mutation] of [
 ['inspect',{job_id:'a'.repeat(64)},false],
 ['collect',{limit:12,dry_run:true},false],
 ['collect',{limit:12},false],
 ['pin',{job_id:'a'.repeat(64)},true],
 ['unpin',{job_id:'a'.repeat(64)},true],
 ['collect',{limit:12,dry_run:false},true],
] as const){
 const originalLog=console.error;
 const logs:string[]=[];
 console.error=(...parts:unknown[])=>{logs.push(parts.map(String).join(' '));};
 let sentId='';
 const unavailable:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
  sentId=JSON.parse(String(init.body)).request_id;
  throw Error('Bearer dangerous_private_token must not appear');
 }})}};
 let projected:any;
 try{
  const response:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
   body:JSON.stringify({jsonrpc:'2.0',id:6,method:'tools/call',params:{name:'research',
    arguments:{action:'retention',operation:{type,...extras}}}})}),unavailable,ctx)).json();
  projected=response.result?.structuredContent;
 }finally{console.error=originalLog;}
 if(projected?.status!==(mutation?'unknown':'failed')||projected?.request_id!==sentId||
    projected?.reason_code!==(mutation?'RESEARCH_RETENTION_OUTCOME_UNKNOWN_RECONCILE_CATALOG':
     'EDGE_DISPATCH_UNAVAILABLE')||projected?.retryable!==!mutation||
    projected?.next_action!==(mutation?'inspect_retention_or_collect_dry_run_before_retry':
     'inspect_diagnostics')||projected?.scope!=='research'||
    JSON.stringify(projected).includes('dangerous_private_token'))
  throw Error(`research.retention ${type} catch classified incorrectly`);
 if(logs.length!==1||logs[0].length>512||logs[0].includes('dangerous_private_token')||
    !logs[0].includes('edge_dispatch_unavailable')||!logs[0].includes(sentId))
  throw Error(`unbounded or private transport diagnostic: ${type}`);
}
console.log('mcp_retention_transport_outcome_and_safe_logging PASS');
console.log('mcp_interrupted_dispatch_tracks_original_request PASS');

const nestedUnknown:any=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,request_id:'req_native_unknown',status:'completed',quality:'FRESH',warnings:['native_warning'],result:{status:'UNKNOWN',reason_code:'POSTING_UNKNOWN',intent_id:'intent_398'}});
if(nestedUnknown.status!=='unknown'||nestedUnknown.reason_code!=='POSTING_UNKNOWN'||
 nestedUnknown.retryable!==false||nestedUnknown.data.intent_id!=='intent_398'||
 nestedUnknown.warnings.length!==0)
 throw Error('nested UNKNOWN must preserve its intent, not raw native warnings or false success');
console.log("mcp_nested_failure_preserves_reason_code PASS");

// Native completed business envelopes can still report an uncertain financial
// outcome. Keep the exact intent for read-only reconciliation, but never echo
// untrusted nested owner exception text into either reason_code or data.
for(const rawReason of [
 'Error: /vault/private/secret_nested_token',
 'ACCOUNT_UNAVAILABLE\nAuthorization: Bearer secret_nested_token',
 'X'.repeat(4096)+'secret_nested_token',
]){
 const result=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,
  request_id:'req_nested_unknown_private',status:'completed',
  quality:'DEGRADED',
  warnings:['Authorization: Bearer secret_nested_token'],
  result:{status:'unknown',reason_code:rawReason,intent_id:'intent_398',
   next_action:'trade.status',retryable:true,
   private_text:'secret_nested_token',
   data:{error_details:{trace:'/vault/private/secret_nested_token'},
    nested_rows:[{raw_exception:'secret_nested_token'}]}}});
 if(result.status!=='unknown'||result.reason_code!=='REQUEST_FAILED'||
    result.retryable!==false||!('data' in result)||
    !result.data||typeof result.data!=='object'||Array.isArray(result.data)||
    (result.data as Record<string,unknown>).intent_id!=='intent_398'||
    JSON.stringify(result).includes('secret_nested_token')||
    JSON.stringify(result).includes('Authorization')||
    JSON.stringify(result).includes('/vault/private/')||
    JSON.stringify(result).includes('error_details')||
    JSON.stringify(result).includes('nested_rows'))
  throw Error('untrusted nested financial UNKNOWN reason escaped or lost the intent');
}
// A failed non-native governance envelope may contain arbitrary raw exception
// details in its data, warning and metadata fields. Only its bounded public
// identity should remain, with no business data or retry advice.
for(const rawReason of [
 'Error: /vault/private/secret_governance_token',
 'STALE_ACCESS_REVISION\nsecret_governance_token',
 'PRIVATE_ACCESS_TOKEN_ABC123',
 'X'.repeat(4096)+'secret_governance_token',
]){
 const result=projectNativeResponse({status:'FAILED',reason_code:rawReason,
  retryable:true,data:{secret:'secret_governance_token',account:'private'},
  warnings:['secret_governance_token'],job_id:'secret_governance_token',
  request_id:'secret_governance_token',scope:'secret_governance_token',
  next_action:'retry_with_secret_governance_token'});
 if(result.status!=='failed'||result.reason_code!=='REQUEST_FAILED'||
    result.retryable!==false||result.data!==null||
    JSON.stringify(result).includes('secret_governance_token')||
    JSON.stringify(result).includes('PRIVATE_ACCESS_TOKEN_ABC123')||
    JSON.stringify(result).includes('/vault/private/')||
    'job_id' in result)
  throw Error('non-native owner failure leaked raw data, reason or retry advice');
}
const boundedOwnerFailure=projectNativeResponse({status:'FAILED',
 reason_code:'STALE_ACCESS_REVISION',retryable:false,
 data:{private_text:'secret_governance_token'}});
if(boundedOwnerFailure.status!=='failed'||
 boundedOwnerFailure.reason_code!=='STALE_ACCESS_REVISION'||
 boundedOwnerFailure.data!==null||boundedOwnerFailure.retryable!==false)
 throw Error('deterministic governance failure lost its safe reason or leaked data');
console.log('native_nested_and_nonnative_failure_details_bounded PASS');

const failedEnvelope:any=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,request_id:'req_native_failed',status:'failed',quality:'NOT_READY',warnings:[],result:null,failure:{code:'RESPONSE_TOO_LARGE',message:'native result bounded',retryable:false}});
if(failedEnvelope.status!=='failed'||failedEnvelope.reason_code!=='RESPONSE_TOO_LARGE'||failedEnvelope.data!==null)throw Error('native envelope failure must keep exact failure code');

// Rust TradeService and Strategies currently return a second, strictly bounded
// completed shell. The public MCP must present only the typed product, with
// native request identity, freshness and failure safety intact.
const completedBusiness={status:'completed',as_of_ms:1780000000000,
 data:{admission:'preview_only',plan:{risk_usd:'1'},quality:'complete'},
 quality:{state:'not_evaluated'},warnings:['service_warning']};
const once:any=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,request_id:'req_preview_once',
 status:'completed',quality:'FRESH',warnings:['native_warning'],result:completedBusiness});
if(once.status!=='completed'||once.request_id!=='req_preview_once'||
 once.as_of_ms!==completedBusiness.as_of_ms||once.data.admission!=='preview_only'||
 'status' in once.data||'data' in once.data||once.quality!=='complete'||
 once.warnings.join(',')!=='native_warning,service_warning')
 throw Error('strict completed business result not projected once');
const strategies:any=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,request_id:'req_strategies_once',
 status:'completed',quality:'FRESH',warnings:[],
 result:{status:'completed',as_of_ms:1780000000001,
         data:{instances:[]},quality:{state:'not_evaluated'},warnings:[]}});
if(strategies.status!=='completed'||!Array.isArray(strategies.data.instances)||
 'status' in strategies.data)throw Error('nested strategy list response');
const fakeExtra:any=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,request_id:'req_extra',
 status:'completed',quality:'FRESH',warnings:[],
 result:{...completedBusiness,extra_untyped:'not_a_completed_shell'}});
if(fakeExtra.data.extra_untyped!=='not_a_completed_shell'||
 fakeExtra.data.data.admission!=='preview_only')
 throw Error('untyped business result was unwrapped by shape');
const stillUnknown:any=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,request_id:'req_trade_unknown',
 status:'completed',quality:'FRESH',warnings:[],
 result:{status:'unknown',reason_code:'EXCHANGE_POST_OUTCOME_UNKNOWN',intent_id:'intent_398'}});
if(stillUnknown.status!=='unknown'||stillUnknown.reason_code!=='EXCHANGE_POST_OUTCOME_UNKNOWN'||
 stillUnknown.retryable!==false||stillUnknown.data.intent_id!=='intent_398')
 throw Error('UNKNOWN outcome erased by completed response projection');
const unresolvedReceipt=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,
 request_id:'req_unresolved_receipt',status:'completed',quality:'DEGRADED',
 result:{status:'unknown',intent_id:'intent_398',reason_code:'POSTING_UNKNOWN',
 scope:'intent',next_action:'trade.status',retryable:false,as_of_ms:1792713600123,
 unsent_resolution:{state:'NOT_PROVEN',reason_code:'UNSENT_RESOLUTION_NOT_PROVEN',send_permission:'NOT_GRANTED'}}});
if(unresolvedReceipt.status!=='unknown'||unresolvedReceipt.scope!=='intent'||
 unresolvedReceipt.as_of_ms!==1792713600123||
 unresolvedReceipt.next_action!=='trade.status'||unresolvedReceipt.retryable!==false||
 !isExactNegativeReceipt(unresolvedReceipt.data))
 throw Error('native negative resolution receipt lost its recovery semantics');
function isExactNegativeReceipt(value:unknown):boolean{
 if(!isObject(value)||!isObject(value.unsent_resolution))return false;
 const resolution=value.unsent_resolution;
 return resolution.state==='NOT_PROVEN'&&
 resolution.reason_code==='UNSENT_RESOLUTION_NOT_PROVEN'&&
 resolution.send_permission==='NOT_GRANTED';
}
const invalidResolutions:Json[]=[
 {state:'NOT_PROVEN',reason_code:'UNSENT_RESOLUTION_NOT_PROVEN',send_permission:'GRANTED'},
 {state:'NOT_PROVEN',reason_code:'private secret_engine_token',send_permission:'NOT_GRANTED'},
 {state:'NOT_PROVEN',reason_code:'UNSENT_RESOLUTION_NOT_PROVEN',send_permission:'NOT_GRANTED',extra:'secret_engine_token'},
];
for(const unsent_resolution of invalidResolutions){
 const result=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,
  request_id:'req_bad_resolution',status:'completed',quality:'DEGRADED',
  result:{status:'unknown',intent_id:'intent_398',reason_code:'POSTING_UNKNOWN',unsent_resolution}});
 if(result.status!=='unknown'||result.retryable!==false||
    (isObject(result.data)&&result.data.unsent_resolution!==undefined)||JSON.stringify(result).includes('secret_engine_token'))
  throw Error('unproved resolution minted authority or leaked fields');
}
console.log('native_completed_business_envelope_once PASS');
console.log('native_unknown_receipt_preserves_negative_resolution_only PASS');

const queuedJob:any=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,request_id:'req_native_job',status:'completed',quality:'FRESH',warnings:[],result:{id:'job_398',state:'queued',progress:0}});
if(queuedJob.status!=='accepted'||queuedJob.job_id!=='job_398'||queuedJob.data.state!=='queued')throw Error('queued job must remain accepted with an id');
console.log("mcp_queued_job_remains_accepted PASS");
const unrelatedState=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,
 request_id:'req_non_job',status:'completed',result:{state:'running',owner:'diagnostics'}});
if(unrelatedState.status!=='completed'||unrelatedState.job_id!==undefined)
 throw Error('non-job state became a Research job acceptance');
const conflictingJob=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,
 request_id:'req_conflicting_job',status:'completed',result:{id:'job_one',job_id:'job_two',state:'queued'}});
if(conflictingJob.status!=='failed'||conflictingJob.data!==null||
 conflictingJob.job_id!==undefined||conflictingJob.retryable!==false||
 conflictingJob.reason_code!=='INVALID_NATIVE_JOB_IDENTITY')
 throw Error('contradictory job identity became successful evidence');

// Candidate counters are native job facts. MCP preserves them without
// upgrading running/interrupted jobs or recalculating their progress.
const candidateProgress={phase:'evaluating_candidates',completed_candidates:1,
 total_candidates:64,completed_work_units:66,total_work_units:193};
for(const [state,status,progress] of [['running','accepted',33],['interrupted','failed',33],['completed','completed',100]] as const){
 const projected:any=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,
  request_id:'req_candidate_progress',status:'completed',quality:'FRESH',warnings:[],
  result:{id:'a'.repeat(64),state,progress,candidate_progress:candidateProgress}});
 if(projected.status!==status||projected.job_id!=='a'.repeat(64)||
    projected.data.progress!==progress||JSON.stringify(projected.data.candidate_progress)!==JSON.stringify(candidateProgress))
  throw Error('MCP lost or reinterpreted native candidate progress');
}
console.log('mcp_native_candidate_progress_preserved PASS');

const partial:any=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,request_id:'req_native_partial',status:'completed',quality:'DEGRADED',warnings:[],result:{rows:[],quality:'partial'}});
if(partial.status!=='partial'||partial.quality!=='partial')throw Error('partial native quality must remain partial');

// P0.2: manual is an account-capital attribution label, not a second
// independently funded strategy. Its empty non-additive row must not degrade
// a verified account, but genuinely missing capital must stay partial.
const manualWindow={scope_id:'strategy:manual',currency:'USD',coverage:'NOT_APPLICABLE',
 opening_equity:null,current_equity:null,flows:null,pnl:null,
 opening_as_of:null,current_as_of:null};
const manualRow={kind:'nav',capital_scope:'account',additive_with_account_nav:false,
 coverage_reason:'MANUAL_USES_ACCOUNT_CAPITAL',window:manualWindow};
const accountRow={kind:'nav',capital_scope:'account',additive_with_account_nav:false,
 coverage_reason:null,window:{scope_id:'account',currency:'USD',coverage:'COMPLETE',
 opening_equity:'100',current_equity:'100',flows:'0',pnl:'0',
 opening_as_of:1,current_as_of:2}};
const portfolioEnvelope=(rows:any[],quality='complete')=>projectNativeResponse({
 schema:'okx.agent.response/v1',...nativeMetadata,request_id:'req_finance_p02',status:'completed',
 quality:'FRESH',warnings:[],result:{rows,quality,diagnostics:[]}});
const manualSummary:any=portfolioEnvelope([accountRow,manualRow]);
if(manualSummary.status!=='completed'||manualSummary.quality!=='complete'||
 manualSummary.data.rows.length!==2||manualSummary.data.rows[1].window.current_equity!==null)
 throw Error('P0.2 manual account-capital label incorrectly degrades complete portfolio');
// The Rust finance owner marks incomplete sources PARTIAL. The Worker
// must never upgrade that evidence, including for a manual-shaped row.
for(const unknown of [
 {...manualRow,window:{...manualWindow,coverage:'PARTIAL'}},
 {...manualRow,capital_scope:'strategy',window:{...manualWindow,coverage:'PARTIAL'}},
 {...manualRow,additive_with_account_nav:true,window:{...manualWindow,coverage:'PARTIAL'}},
 {...manualRow,coverage_reason:'STRATEGY_CAPITAL_PROVENANCE_MISSING',
  window:{...manualWindow,coverage:'PARTIAL'}},
 {...manualRow,window:{...manualWindow,coverage:'PARTIAL',current_equity:'10'}},
 {kind:'nav',capital_scope:'strategy',coverage_reason:'STRATEGY_CAPITAL_PROVENANCE_MISSING',
  window:{...manualWindow,coverage:'PARTIAL',scope_id:'strategy:ema_cross'}},
]){
 const response:any=portfolioEnvelope([accountRow,unknown]);
 if(response.status!=='partial'||response.quality!=='partial')
  throw Error('P0.2 unknown/duplicate strategy capital promoted to complete portfolio');
}
const missingAccount:any=portfolioEnvelope([{...accountRow,
 window:{...accountRow.window,coverage:'PARTIAL'}},manualRow]);
if(missingAccount.status!=='partial')throw Error('P0.2 manual label hid missing account capital');
const markedPartial:any=portfolioEnvelope([accountRow,manualRow],'partial');
if(markedPartial.status!=='partial')throw Error('P0.2 authoritative partial quality overruled by manual');
console.log('mcp_finance_manual_is_account_capital_without_false_partial PASS');

const oversized='x'.repeat(13_000);
const budgetEnv:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:JSON.parse(String(init.body)).request_id,status:'completed',quality:'FRESH',warnings:[],result:{rows:[oversized]}})})}};
const budget:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:3,method:'tools/call',params:{name:'market',arguments:payloadFixtures.find(x=>x.tool==='market')!.positive}})}),budgetEnv,ctx)).json();
const budgetResult=budget.result.structuredContent;
if(budgetResult.status!=='failed'||budgetResult.reason_code!=='RESPONSE_TOO_LARGE'||budgetResult.data.response_budget_bytes!==12_288||budgetResult.data.response_bytes<=12_288)throw Error('oversized native result must terminalize as bounded MCP failure');

// P1-C2 shares the ordinary 12-KiB response budget. The native reader must
// compact all four target economic summaries; the Worker never grants it a
// larger result envelope merely because the replay was resource-intensive.
const transferMoney='9'.repeat(29);
const transferEconomics={initial_nav_exact:transferMoney,final_nav_exact:transferMoney,
 net_pnl_exact:transferMoney,fees_exact:transferMoney,return_fraction:0.999999999,
 max_drawdown_fraction:0.999999999,trades:32768};
const maxTransferSummary={view:'summary',metadata:{job_id:'a'.repeat(64),
 result_id:'sha256:'+'b'.repeat(64),schema:'okx.research.spot-portfolio-anchor-transfer/v1',
 frozen_candidate_id:'candidate_12345678901234567890',trading_authority:false},
 targets:Array.from({length:4},(_,target_index)=>({target_index,start_ms:8192*60000*target_index,
  end_ms:8192*60000*(target_index+1),
  primary_dataset_hash:'sha256:'+'c'.repeat(64),secondary_dataset_hash:'sha256:'+'d'.repeat(64),
  selected:transferEconomics,buy_hold:transferEconomics,cash_return_fraction:0,
  stress:['fee_plus_5','slip_plus_5','joint_plus_10'].map(id=>({id,summary:transferEconomics}))})),
 next_cursor:null,trading_authority:false,side_effects:'none'};
const compactTransferBytes=new TextEncoder().encode(JSON.stringify(maxTransferSummary)).length;
const projectedTransfer=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,
 request_id:'req_portfolio_transfer',status:'completed',quality:'FRESH',warnings:[],
 result:maxTransferSummary});
const projectedTransferBytes=new TextEncoder().encode(JSON.stringify(projectedTransfer)).length;
if(compactTransferBytes>11_000||projectedTransferBytes>12_288||
 projectedTransfer.status!=='completed')throw Error(`P1-C2 four-target compact economics exceed MCP response budget ${compactTransferBytes}/${projectedTransferBytes}`);

// Both finite typed catalogues share the native transport's existing 64 KiB
// ceiling; the ordinary page budget tested above remains unchanged. This
// direct mock bypasses WSS, so the excessive reply also tests Edge's own bound.
const catalogCall=async(name:'market'|'research',padding:string,section?:string):Promise<any>=>{
 const schema='okx.'+name+'.capabilities/v1';
 const env:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>Response.json({
  schema:'okx.agent.response/v1',...nativeMetadata,request_id:JSON.parse(String(init.body)).request_id,status:'completed',quality:'FRESH',warnings:[],
  result:{schema,operators:[{name:'returns',version:1,unit:'ratio'}],
   composition:{operations:[{op:'rolling_range',version:1,input_unit:'price'}]},details:padding}
 })})}};
 const reply:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({
  jsonrpc:'2.0',id:4,method:'tools/call',params:{name,arguments:{action:'capabilities',...(section?{section}:{})}}
 })}),env,ctx)).json();
 return reply.result.structuredContent;
};
for(const name of ['market','research'] as const){
 for(const section of name==='research'?[undefined,'graph_backtest']:[undefined]){
  const padding='x'.repeat(40_000);
  const catalog=await catalogCall(name,padding,section);
  if(catalog.status!=='completed'||catalog.data.schema!=='okx.'+name+'.capabilities/v1'||
   catalog.data.operators[0].unit!=='ratio'||catalog.data.composition.operations[0].op!=='rolling_range'||
   catalog.data.details!==padding)throw Error('typed '+name+' capability descriptor lost at public boundary');
  for(const excessive of ['x'.repeat(66_000),'я'.repeat(33_000)]){
   const oversizedCatalog=await catalogCall(name,excessive,section);
   if(oversizedCatalog.status!=='failed'||oversizedCatalog.reason_code!=='RESPONSE_TOO_LARGE'||
    oversizedCatalog.data.response_budget_bytes!==65_536||oversizedCatalog.data.response_bytes<=65_536)
    throw Error('catalogue must still terminate beyond the shared UTF-8 transport bound');
  }
 }
}
console.log('typed_catalogues_share_existing_transport_bound PASS');

const nativeResponse=(response:unknown):any=>({RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
 if(!init?.body)return Response.json(response);
 const id=JSON.parse(String(init.body)).request_id;
 const isNative=(value:any)=>value?.schema==='okx.agent.response/v1';
 const align=(value:any):any=>isNative(value)?{...value,request_id:id}:value;
 const fixed=align(response&&typeof response==='object'?{...response}:response);
 // Diagnostic fixture rows below intentionally model native *products*, not
 // wire envelopes. Wrap those products as genuine AgentResponse messages so
 // /dispatch does not depend on accepting schemaless success from the DO.
 if(fixed&&!fixed.schema&&['completed','partial'].includes(fixed.status)&&
    'data' in fixed&&!isNative(fixed.data))
  return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:id,
   status:'completed',quality:fixed.status==='partial'?'DEGRADED':'FRESH',
   warnings:[],result:fixed.data});
 return Response.json(fixed);
}})}});
const mcpResponse=async(tool:string,args:unknown,response:unknown,releaseTree?:string):Promise<any>=>{
 const env={...nativeResponse(response),RELEASE_SOURCE_TREE:releaseTree};
 const reply:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
  body:JSON.stringify({jsonrpc:'2.0',id:99,method:'tools/call',params:publicArgs(tool,args)})}),env,ctx)).json();
 if(reply.error)throw Error(JSON.stringify(reply.error));
 return reply.result.structuredContent;
};

// Native Research rejects a non-incremental graph operator before admitting a
// job. The Edge exposes only the exact allowlisted step/operator identity, not
// a potentially sensitive or unbounded native failure message.
const graphPreflightFixture=payloadFixtures.find(f=>f.tool==='research'&&f.action==='graph_backtest_causal')!.positive;
const graphPreflightFailure=(code:string,message:string)=>({schema:'okx.agent.response/v1',...nativeMetadata,
 request_id:'req_graph_preflight',status:'failed',quality:'FRESH',warnings:[],result:null,
 failure:{code,message,retryable:false}});
const supportedGraphRejection=await mcpResponse('research',graphPreflightFixture,
 graphPreflightFailure('GRAPH_OPERATOR_NOT_INCREMENTAL','graph_preflight:steps[volatility_1].op=rolling_stddev'));
if(supportedGraphRejection.status!=='failed'||supportedGraphRejection.reason_code!=='GRAPH_OPERATOR_NOT_INCREMENTAL'||
 supportedGraphRejection.retryable!==false||supportedGraphRejection.data!==null||
 supportedGraphRejection.job_id!==undefined||supportedGraphRejection.result_id!==undefined||
 supportedGraphRejection.next_action!=='choose_supported_graph_operator'||
 supportedGraphRejection.diagnostic?.stage!=='graph_preflight'||
 supportedGraphRejection.diagnostic?.step_id!=='volatility_1'||
 supportedGraphRejection.diagnostic?.operator!=='rolling_stddev'||
 JSON.stringify(supportedGraphRejection).includes('graph_preflight:steps['))
 throw Error('graph preflight failed to project a bounded pre-job rejection');
for(const operator of ['rolling_pearson','rolling_zscore'] as const){
 const rejected:any=projectNativeResponse(graphPreflightFailure('GRAPH_OPERATOR_NOT_INCREMENTAL',
  `graph_preflight:steps[step_1].op=${operator}`));
 if(rejected.diagnostic?.operator!==operator||rejected.diagnostic.step_id!=='step_1'||
    rejected.next_action!=='choose_supported_graph_operator')
  throw Error('known non-incremental graph operator lost its typed diagnosis');
}
for(const [code,message] of [
 ['GRAPH_OPERATOR_NOT_INCREMENTAL','graph_preflight:steps[volatility_1].op=rolling_stddev\nsecret'],
 ['GRAPH_OPERATOR_NOT_INCREMENTAL','graph_preflight:steps[volatile-ID].op=rolling_stddev'],
 ['GRAPH_OPERATOR_NOT_INCREMENTAL',`graph_preflight:steps[${'a'.repeat(33)}].op=rolling_stddev`],
 ['GRAPH_OPERATOR_NOT_INCREMENTAL','graph_preflight:steps[volatility_1].op=trade_execute'],
 ['GRAPH_OPERATOR_NOT_INCREMENTAL','other_stage:steps[volatility_1].op=rolling_stddev'],
 ['RESEARCH_REQUEST_FAILED','graph_preflight:steps[volatility_1].op=rolling_stddev'],
] as const){
 const rejected:any=projectNativeResponse(graphPreflightFailure(code,message));
 if(rejected.diagnostic!==undefined||rejected.next_action!=='inspect_diagnostics'||
    rejected.data!==null||JSON.stringify(rejected).includes(message))
  throw Error('untrusted graph failure message escaped strict preflight projection');
}
const inconsistentGraphResponse:any=projectNativeResponse({
 ...graphPreflightFailure('GRAPH_OPERATOR_NOT_INCREMENTAL','graph_preflight:steps[risk].op=rolling_stddev'),
 failure:{code:'GRAPH_OPERATOR_NOT_INCREMENTAL',
   message:'graph_preflight:steps[risk].op=rolling_stddev',retryable:true}
});
if(inconsistentGraphResponse.diagnostic!==undefined||
 inconsistentGraphResponse.next_action!=='inspect_diagnostics')
 throw Error('retryable native error was promoted to a deterministic graph preflight');
console.log('mcp_research_graph_preflight_safe_diagnostic PASS');

const typedCompositionDiagnostic={
 location:{kind:'step',index:0,field:'other'},
 reason:{reason_code:'UNIT_MISMATCH',expected_rule:'same_as_input',same_as:'price',actual_unit:'ratio'},
 port_index:1
};
const typedCompositionFailure={
 ...graphPreflightFailure('GRAPH_PREFLIGHT_UNIT_MISMATCH','composition.steps[0].other'),
 quality:'NOT_READY',
 failure:{code:'GRAPH_PREFLIGHT_UNIT_MISMATCH',message:'composition.steps[0].other',retryable:false,
  composition_diagnostic:typedCompositionDiagnostic}
};
const typedComposition:any=projectNativeResponse(typedCompositionFailure);
if(typedComposition.status!=='failed'||typedComposition.reason_code!=='GRAPH_PREFLIGHT_UNIT_MISMATCH'||
 typedComposition.diagnostic?.reason?.same_as!=='price'||
 typedComposition.diagnostic?.reason?.actual_unit!=='ratio'||typedComposition.diagnostic?.port_index!==1||
 typedComposition.diagnostic?.field_path!=='composition.steps[0].other'||
 typedComposition.scope!=='research'||typedComposition.next_action!=='correct_composition'||
 typedComposition.job_id!==undefined||typedComposition.data!==null)
 throw Error('typed composition diagnostic not projected');
const gridCompositionDiagnostic={
 location:typedCompositionDiagnostic.location,reason:typedCompositionDiagnostic.reason,variant_index:99
};
const gridComposition:any=projectNativeResponse({...typedCompositionFailure,
 failure:{...typedCompositionFailure.failure,composition_diagnostic:gridCompositionDiagnostic}});
if(gridComposition.diagnostic?.variant_index!==99||gridComposition.diagnostic?.port_index!==undefined)
 throw Error('grid variant diagnostic not projected');
for(const diagnostic of [
 {...gridCompositionDiagnostic,variant_index:100},
 {...gridCompositionDiagnostic,port_index:1},
 {...typedCompositionDiagnostic,port_index:8},
 {...typedCompositionDiagnostic,port_index:96},
 {...typedCompositionDiagnostic,location:{kind:'step',index:0,field:'private_payload'}},
 {...typedCompositionDiagnostic,reason:{...typedCompositionDiagnostic.reason,actual_unit:'secret'}},
 {...typedCompositionDiagnostic,reason:{...typedCompositionDiagnostic.reason,raw_reference:'private_payload'}},
 {...typedCompositionDiagnostic,reason:{...typedCompositionDiagnostic.reason,same_as:'ratio'}}
]){
 const rejected:any=projectNativeResponse({...typedCompositionFailure,
  failure:{...typedCompositionFailure.failure,composition_diagnostic:diagnostic}});
 if(rejected.reason_code!=='INVALID_NATIVE_ENVELOPE'||rejected.diagnostic!==undefined||
    JSON.stringify(rejected).includes('private_payload'))
  throw Error('unsafe composition diagnostic escaped strict envelope validation');
}
const portDiagnosticCases:Array<[{location:Record<string,Json>;
 reason:Record<string,Json>&{reason_code:string};port_index:number},string]>=[
 [{location:{kind:'graph'},reason:{reason_code:'UNUSED_PORT'},port_index:2},'composition'],
 [{location:{kind:'result',index:0},reason:{reason_code:'UNBOUND_DIMENSIONAL_PORT',actual_unit:'price'},port_index:1},'composition.result_steps[0]']
];
for(const [diagnostic,path] of portDiagnosticCases){
 const code='GRAPH_PREFLIGHT_'+diagnostic.reason.reason_code;
 const failure={...graphPreflightFailure(code,path),quality:'NOT_READY',
  failure:{code,message:path,retryable:false,composition_diagnostic:diagnostic}};
 const projected:any=projectNativeResponse(failure);
 if(projected.reason_code!==code||projected.diagnostic?.port_index!==diagnostic.port_index||
    projected.diagnostic?.field_path!==path||projected.next_action!=='correct_composition'||
    projected.job_id!==undefined||projected.data!==null||
    JSON.stringify(projected.diagnostic.reason)!==JSON.stringify(diagnostic.reason))
  throw Error('typed multivariate port rejection lost its canonical facts');
 const invalidPortDiagnostics:Json[]=[
  {...diagnostic,port_index:8},
  {...diagnostic,variant_index:0},
  {location:diagnostic.location,reason:diagnostic.reason},
  {...diagnostic,reason:{...diagnostic.reason,raw_reference:'private_payload'}},
  {...diagnostic,location:{kind:'step',index:0,field:'input'}},
  ...(diagnostic.reason.reason_code==='UNBOUND_DIMENSIONAL_PORT'?
    [{...diagnostic,reason:{...diagnostic.reason,actual_unit:'ratio'}}]:[])
 ];
 for(const bad of invalidPortDiagnostics){
  const rejected:any=projectNativeResponse({...failure,
   failure:{...failure.failure,composition_diagnostic:bad}});
  if(rejected.reason_code!=='INVALID_NATIVE_ENVELOPE'||rejected.diagnostic!==undefined)
   throw Error('invalid typed port rejection escaped strict validation');
 }
}
// Study projection errors use the same structured unit mismatch envelope,
// not an opaque domain string or a second diagnostic registry.
for(const [expected,actual,accepted] of [
 ['causal_numeric','boolean','ratio'],
 ['causal_numeric','event','price'],
 ['causal_numeric','outcome_ratio','coefficient'],
 ['boolean_or_event','ratio','event'],
 ['boolean_or_event','price','boolean']
]){
 const path='composition.result_steps[0]';
 const diagnostic={location:{kind:'result',index:0},
  reason:{reason_code:'UNIT_MISMATCH',expected_rule:expected,actual_unit:actual}};
 const failure={...graphPreflightFailure('GRAPH_PREFLIGHT_UNIT_MISMATCH',path),quality:'NOT_READY',
  failure:{code:'GRAPH_PREFLIGHT_UNIT_MISMATCH',message:path,retryable:false,composition_diagnostic:diagnostic}};
 const projected:any=projectNativeResponse(failure);
 if(projected.reason_code!=='GRAPH_PREFLIGHT_UNIT_MISMATCH'||projected.diagnostic?.field_path!==path||
    projected.diagnostic?.reason?.expected_rule!==expected||projected.diagnostic?.reason?.actual_unit!==actual||
    projected.next_action!=='correct_composition'||projected.job_id!==undefined||projected.data!==null)
  throw Error('study projection diagnostic lost typed unit facts');
 for(const bad of [
  {...diagnostic,reason:{...diagnostic.reason,actual_unit:accepted}},
  {...diagnostic,reason:{...diagnostic.reason,raw_reference:'private_payload'}},
  {...diagnostic,reason:{...diagnostic.reason,same_as:'ratio'}}
 ]){
  const rejected:any=projectNativeResponse({...failure,
   failure:{...failure.failure,composition_diagnostic:bad}});
  if(rejected.reason_code!=='INVALID_NATIVE_ENVELOPE'||rejected.diagnostic!==undefined)
   throw Error('contradictory study projection diagnostic escaped strict validation');
 }
}
console.log('mcp_research_typed_composition_diagnostic PASS');

// A parent batch summary is an instrument index; its detailed views need the
// exact cursor returned by summary. Native exposes no instrument-specific data
// on this failure, and Edge supplies only a fixed, bounded navigation hint.
const batchSelectionFixture={action:'result',job_id:'a'.repeat(64),limit:50,view:'variants'};
const batchSelectionFailure={schema:'okx.agent.response/v1',...nativeMetadata,request_id:'req_batch_selection',
 status:'failed',quality:'NOT_READY',warnings:[],result:null,
 failure:{code:'BATCH_INSTRUMENT_SELECTION_REQUIRED',message:'Research request unavailable',retryable:false}};
const selectedBatchRejection=await mcpResponse('research',batchSelectionFixture,batchSelectionFailure);
if(selectedBatchRejection.status!=='failed'||
 selectedBatchRejection.reason_code!=='BATCH_INSTRUMENT_SELECTION_REQUIRED'||
 selectedBatchRejection.retryable!==false||selectedBatchRejection.data!==null||
 selectedBatchRejection.next_action!=='research.result'||
 selectedBatchRejection.diagnostic?.stage!=='result_selection'||
 selectedBatchRejection.diagnostic?.hint!=='use_instrument_cursor_from_summary'||
 selectedBatchRejection.diagnostic?.cursor_format!=='instrument:<index>:0'||
 selectedBatchRejection.job_id!==undefined||
 JSON.stringify(selectedBatchRejection).includes('Research request unavailable'))
 throw Error('batch selection refusal lost its bounded public navigation hint');
for(const altered of [
 {code:'BATCH_INSTRUMENT_SELECTION_REQUIRED',message:'Research request unavailable\ninternal'},
 {code:'BATCH_INSTRUMENT_SELECTION_REQUIRED',message:'secret native message'},
 {code:'RESEARCH_REQUEST_FAILED',message:'Research request unavailable'},
 {code:'BATCH_INSTRUMENT_SELECTION_REQUIRED',message:'Research request unavailable',retryable:true},
 ] as const){
 const rejected:any=projectNativeResponse({...batchSelectionFailure,
   failure:{...batchSelectionFailure.failure,...altered}});
 if(rejected.diagnostic!==undefined||rejected.next_action!=='inspect_diagnostics'||
   JSON.stringify(rejected).includes('internal')||JSON.stringify(rejected).includes('secret native'))
  throw Error('untrusted batch selection failure was promoted to navigable evidence');
}
const inconsistentBatchResponse:any=projectNativeResponse({...batchSelectionFailure,result:{rows:[]}});
if(inconsistentBatchResponse.diagnostic!==undefined||
 inconsistentBatchResponse.next_action!=='inspect_diagnostics')
 throw Error('contradictory native batch result was promoted to selection guidance');
console.log('mcp_research_batch_selection_safe_diagnostic PASS');

// A configured Research bearer is the public routing cutover. Verify every
// Research operation family, and ensure trading/portfolio financial ownership
// is unchanged even with the independent owner enabled.
const researchRoutes:[string,any,string,boolean][]=[
 ['market',{action:'capabilities'},'market_capabilities',true],
 ['market',{action:'instruments',asset:'BTC'},'find_instruments',true],
 ['market',{action:'snapshot',instrument:'BTC-USDT'},'market_overview',true],
 ['market',{action:'microstructure',instrument:'BTC-USDT'},'market_microstructure',true],
 ['market',payloadFixtures.find(f=>f.tool==='market'&&f.action==='screen')!.positive,'market',true],
 ['research',{action:'capabilities'},'research',true],
 ['research',payloadFixtures.find(f=>f.tool==='research'&&f.action===MULTIVARIATE_STUDY_ACTION)!.positive,'research',true],
 ['research',payloadFixtures.find(f=>f.tool==='research'&&f.action===HYPOTHESIS_STUDY_ACTION)!.positive,'research',true],
 ['research',payloadFixtures.find(f=>f.tool==='research'&&f.action===HYPOTHESIS_STUDY_ACTION+'_multivariate')!.positive,'research',true],
 ['research',payloadFixtures.find(f=>f.tool==='research'&&f.action===HYPOTHESIS_FAMILY_ACTION)!.positive,'research',true],
 ['research',payloadFixtures.find(f=>f.tool==='research'&&f.action===BASKET_BACKTEST_ACTION)!.positive,'research',true],
 ['research',payloadFixtures.find(f=>f.tool==='research'&&f.action===LINEAR_BACKTEST_ACTION)!.positive,'research',true],
 ['research',payloadFixtures.find(f=>f.tool==='research'&&f.action===MIXED_BACKTEST_ACTION)!.positive,'research',true],
 ['research',payloadFixtures.find(f=>f.tool==='research'&&f.action===DATED_SOURCE_ACTION)!.positive,'research',true],
 ['research',payloadFixtures.find(f=>f.tool==='research'&&f.action===DATED_BACKTEST_ACTION)!.positive,'research',true],
 ['research',payloadFixtures.find(f=>f.tool==='research'&&f.action==='joint_graph_study')!.positive,'research',true],
 ['research',payloadFixtures.find(f=>f.tool==='research'&&f.action==='pair_residual_study')!.positive,'research',true],
 ['diagnostics',{action:'explain',view:'research',reference:'job_fixture'},'diagnostics',true],
 ['diagnostics',{action:'explain',view:'finance',reference:'intent_fixture'},'diagnostics',false],
 ['portfolio',payloadFixtures.find(f=>f.tool==='portfolio'&&f.action==='scenario')!.positive,'portfolio_scenario',true],
 ['portfolio',payloadFixtures.find(f=>f.tool==='portfolio'&&f.action==='summary')!.positive,'portfolio',false],
 ['trade',{action:'status',account:'demo',reference:'intent_fixture'},'trade',false],
];
const fullTrace=await mcpResponse('diagnostics',
 {action:'explain',view:'research',reference:'request:req_original_01'},
 {status:'completed',data:{schema:'okx.research-job-diagnostics/v1',
  state:'OBSERVED',reason_code:'JOB_SNAPSHOT',job:{id:originJob,state:'running',
   origin_invocation:'req_original_01'}}});
if(fullTrace?.operation_trace?.state!=='OBSERVED'||
 fullTrace.operation_trace.next_action!=='research.status'||
 fullTrace.operation_trace.first_unproven_fact!=='TERMINAL_RESEARCH_OUTCOME'||
 fullTrace.operation_trace.reference_kind!=='request_id'||
 fullTrace.data.job.id!==originJob)
 throw Error('public diagnostics.explain lost Research operation summary');
console.log('diagnostics_explain_research_request_id PASS');
// A lost-response retry has a distinct request ID but the same durable job.
// Research now explicitly attests the *queried* invocation on an OBSERVED
// bounded lookup. Edge must not mistake the old origin ID for a retry match.
const retriedRequest='req_retry_after_lost_reply_02';
const retryJob={id:originJob,state:'completed',origin_invocation:'req_original_01',
 result_ref:`sha256:${'a'.repeat(64)}`};
const aliasTrace=await mcpResponse('diagnostics',
 {action:'explain',view:'research',reference:`request:${retriedRequest}`},
 {status:'partial',data:{schema:'okx.research-job-diagnostics/v1',
  state:'OBSERVED',reason_code:'JOB_SNAPSHOT',reference_kind:'request_id',
  matched_request_id:retriedRequest,job:retryJob}});
if(aliasTrace?.operation_trace?.state!=='OBSERVED'||
 aliasTrace.operation_trace.job_id!==originJob||
 aliasTrace.operation_trace.origin_request_id!=='req_original_01'||
 aliasTrace.operation_trace.next_action!=='research.result'||
 aliasTrace.operation_trace.quality!=='partial'||aliasTrace.operation_trace.history!=='UNKNOWN'||
 aliasTrace.operation_trace.first_unproven_fact!=='FULL_CAUSAL_HISTORY'||
 aliasTrace.data.job.result_ref!==retryJob.result_ref)
 throw Error('Research retry request was not bound to its durable job');
const accountDeniedTrace=await mcpResponse('diagnostics',
 {action:'explain',view:'operation',reference:'request:req_missing_account'},
 {status:'partial',data:{scope:'engine',stage:'operation',reason_code:'ACCOUNT_REQUIRED',
  quality:'partial',retryable:false,blockers:['ACCOUNT_REQUIRED'],
  next_action:'supply an authorized account and operation reference'}});
if(accountDeniedTrace?.operation_trace?.state!=='NOT_EVALUATED'||
 accountDeniedTrace.operation_trace.reason_code!=='ACCOUNT_REQUIRED'||
 accountDeniedTrace.operation_trace.subject!==null||
 accountDeniedTrace.operation_trace.next_action!==
  'supply_authorized_account_and_operation_reference')
 throw Error('public diagnostics.explain obscured owner account preflight denial');
const cancelOwnerTrace=await mcpResponse('diagnostics',
 {action:'explain',view:'operation',account:'demo',reference:`cancel:${financeKey}`},
 {status:'partial',data:cancelData});
if(cancelOwnerTrace?.operation_trace?.state!=='OBSERVED'||
 cancelOwnerTrace.operation_trace.subject?.kind!=='cancel_operation'||
 cancelOwnerTrace.operation_trace.first_unproven_fact!=='CANCEL_VENUE_ACK_AND_FINAL_STATE')
 throw Error('public diagnostics.explain lost owner cancel SQL-only evidence');
const replaceOwnerTrace=await mcpResponse('diagnostics',
 {action:'explain',view:'operation',account:'demo',reference:`replace:${financeKey}`},
 {status:'partial',data:replaceData});
if(replaceOwnerTrace?.operation_trace?.state!=='NOT_EVALUATED'||
 replaceOwnerTrace.operation_trace.subject!==null||
 replaceOwnerTrace.operation_trace.next_action!==
  'inspect_original_and_replacement_status_do_not_resend')
 throw Error('public diagnostics.explain inferred a replacement causal chain');
for(const [label,changed] of [
 ['missing owner match',{}],
 ['wrong match',{matched_request_id:'req_unrelated_03'}],
 ['wrong kind',{reference_kind:'job_id',matched_request_id:retriedRequest}],
 ['spoofed origin',{matched_request_id:'req_unrelated_03',job:{...retryJob,origin_invocation:retriedRequest}}],
 ['invalid job',{matched_request_id:retriedRequest,job:{...retryJob,id:'not-a-job'}}],
] as const){
 const trace=await mcpResponse('diagnostics',
  {action:'explain',view:'research',reference:`request:${retriedRequest}`},
  {status:'partial',data:{schema:'okx.research-job-diagnostics/v1',
   state:'OBSERVED',reason_code:'JOB_SNAPSHOT',reference_kind:'request_id',
   job:retryJob,...changed}});
 if(trace?.operation_trace?.state!=='NOT_EVALUATED'||trace.operation_trace.job_id!==null)
  throw Error(`unproven Research retry was promoted: ${label}`);
}
for(const [state,reason] of [
 ['NOT_OBSERVED','UNKNOWN_NOT_RETAINED'],
 ['NOT_EVALUATED','AMBIGUOUS_REQUEST_ORIGIN'],
] as const){
 const trace=await mcpResponse('diagnostics',
  {action:'explain',view:'research',reference:`request:${retriedRequest}`},
  {status:'partial',data:{schema:'okx.research-job-diagnostics/v1',
   state,reason_code:reason,reference_kind:'request_id',
   matched_request_id:retriedRequest,job:null}});
 if(trace?.operation_trace?.state!=='NOT_EVALUATED'||trace.operation_trace.job_id!==null)
  throw Error(`unobserved Research request was promoted: ${reason}`);
}
console.log('diagnostics_explain_research_retry_owner_match_fail_closed PASS');
for(const configured of [false,true]){
 const seen:any[]=[];
 const routeEnv:any={...(configured?{RESEARCH_RUNTIME_TOKEN_SHA256:'f'.repeat(64)}:{}),
  RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
   seen.push(JSON.parse(String(init.body)));
   return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:seen.at(-1).request_id,
    status:'completed',quality:'FRESH',warnings:[],result:{ok:true}});
  }})}};
 for(const [name,args,operation,researchOwned] of researchRoutes){
  const reply:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({
   jsonrpc:'2.0',id:23,method:'tools/call',params:publicArgs(name,args)
  })}),routeEnv,ctx)).json();
  if(reply.error||reply.result?.structuredContent?.status!=='completed')
   throw Error(`routing fixture rejected ${name}.${args.action}: ${JSON.stringify(reply)}`);
  const sent=seen.at(-1);
  if(sent?.operation?.type!==operation || sent.target_owner!==(researchOwned?'research':undefined))
   throw Error(`incorrect ${configured?'configured':'legacy'} owner route for ${name}.${args.action}`);
 }
 if(seen.length!==researchRoutes.length)throw Error('owner routing test lost a native dispatch');
}
for(const forbidden of [
 {name:'research',arguments:{action:'capabilities',target_owner:'engine'}},
 {name:'market',arguments:{action:'capabilities',target_owner:'engine'}},
]){
 const reply:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({
  jsonrpc:'2.0',id:24,method:'tools/call',params:forbidden
 })}),{RESEARCH_RUNTIME_TOKEN_SHA256:'f'.repeat(64)} as any,ctx)).json();
 if(reply.error?.code!==-32602)throw Error('MCP caller tried to override authenticated target owner');
}
console.log('mcp_research_owner_routes_independent_of_credential PASS');

// P1-A2: one strictly validated two-port, two-graph research job crosses
// the Edge unchanged. No exchange, trading owner, or graph evaluation in JS.
const jointGraphRequest=payloadFixtures.find(f=>f.tool==='research'&&f.action==='joint_graph_study')!.positive;
for(const gate of ['and','or'] as const){
 const request={...jointGraphRequest,gate};
 const nativeCalls:any[]=[];
 const researchEnv:any={RESEARCH_RUNTIME_TOKEN_SHA256:'f'.repeat(64),
  RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
   const native=JSON.parse(String(init.body));nativeCalls.push(native);
   return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:native.request_id,
    status:'completed',quality:'FRESH',warnings:[],result:{job_id:'fake_joint_graph_job'}});
  }})}};
 const invoke=async(argumentsValue:any)=>await(await mcpApi.fetch(new Request('https://fixture/mcp',{
  method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:92,method:'tools/call',
   params:{name:'research',arguments:argumentsValue}})}),researchEnv,ctx)).json() as any;
 const response=await invoke(request);
 if(response.error||response.result?.structuredContent?.status!=='completed'||
   nativeCalls.length!==1||nativeCalls[0].operation?.type!=='research'||
   nativeCalls[0].target_owner!=='research'||
   JSON.stringify(nativeCalls[0].operation.request)!==JSON.stringify(request))
  throw Error('joint graph study did not preserve strict research DTO and owner');
 for(const invalid of [
  {...request,primary_graph:{...request.primary_graph,target_if_true:2}},
  {...request,secondary:{...request.secondary,artifact_id:'sha256:'+'A'.repeat(64)}},
  {...request,data_mode:'historical_observed'},
  {...request,execution:'trade'},
 ]){
  const refused=await invoke(invalid);
  if(refused.error?.code!==-32602||nativeCalls.length!==1)
   throw Error('joint graph malformed input reached Native or financial execution');
 }
}
console.log('mcp_joint_graph_study_strict_native_route PASS two gates, no exchange');

// P1-A3: both native SHA-pinned price ports retain their own identities, and
// only the Rust owner computes adjacent dimensionless return residuals.
const pairRequest=payloadFixtures.find(f=>f.tool==='research'&&f.action==='pair_residual_study')!.positive;
const pairNativeCalls:any[]=[];
const pairEnv:any={RESEARCH_RUNTIME_TOKEN_SHA256:'f'.repeat(64),
 RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
  const native=JSON.parse(String(init.body));pairNativeCalls.push(native);
  return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:native.request_id,
   status:'completed',quality:'FRESH',warnings:[],result:{job_id:'fake_pair_return_residual'}});
 }})}};
const invokePair=async(args:any)=>await(await mcpApi.fetch(new Request('https://fixture/mcp',{
 method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:93,method:'tools/call',
  params:{name:'research',arguments:args}})}),pairEnv,ctx)).json() as any;
const pairResult=await invokePair(pairRequest);
if(pairResult.error||pairResult.result?.structuredContent?.status!=='completed'||
 pairNativeCalls.length!==1||pairNativeCalls[0].operation?.type!=='research'||
 pairNativeCalls[0].target_owner!=='research'||
 JSON.stringify(pairNativeCalls[0].operation.request)!==JSON.stringify(pairRequest))
 throw Error('pair residual study did not preserve exact strictly validated DTO and Research owner');
for(const invalid of [
 {...pairRequest,secondary:{...pairRequest.secondary,timeframe_ms:3600000,end_ms:10800000}},
 {...pairRequest,secondary:{...pairRequest.secondary,instrument:'BTC-USDC'}},
 {...pairRequest,secondary:{...pairRequest.secondary,instrument:'BTC-USDT-SWAP'}},
 {...pairRequest,primary:{...pairRequest.primary,artifact_id:'sha256:'+'A'.repeat(64)}},
 {...pairRequest,model:{kind:'fixed_return_beta',beta:1001}},
 {...pairRequest,model:{kind:'fixed_return_beta',beta:'2'}},
 {...pairRequest,model:{kind:'in_sample_ols',beta:2}},
 {...pairRequest,join:{kind:'last_completed',max_age_ms:300000}},
 {...pairRequest,data_mode:'historical_observed'},
 {...pairRequest,trading_authority:true},
]){
 const refused=await invokePair(invalid);
 if(refused.error?.code!==-32602||pairNativeCalls.length!==1)
  throw Error('invalid pair return residual reached Native or financial execution');
}
console.log('mcp_pair_residual_study_native_route PASS exact DTO and typed denials zero exchange');

// P1-C2: after strict Edge admission, the same two-port SHA identities and
// immutable anchor reference cross to the Research owner without enrichment
// from any finance/Engine account, fee override, or live exchange route.
const transferRequest=payloadFixtures.find(f=>f.tool==='research'&&
 f.action==='portfolio_anchor_transfer')!.positive;
const transferCalls:any[]=[];
const transferEnv:any={RESEARCH_RUNTIME_TOKEN_SHA256:'f'.repeat(64),
 RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
  const native=JSON.parse(String(init.body));transferCalls.push(native);
  return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:native.request_id,
   status:'completed',quality:'FRESH',warnings:[],
   result:{id:'portfolio_transfer_queued',state:'queued',progress:0}});
 }})}};
const invokeTransfer=async(args:any)=>await(await mcpApi.fetch(new Request('https://fixture/mcp',{
 method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:94,method:'tools/call',
  params:{name:'research',arguments:args}})}),transferEnv,ctx)).json() as any;
const transferResponse=await invokeTransfer(transferRequest);
if(transferResponse.error||transferResponse.result?.structuredContent?.status!=='accepted'||
 transferCalls.length!==1||transferCalls[0].operation?.type!=='research'||
 transferCalls[0].target_owner!=='research'||
 JSON.stringify(transferCalls[0].operation.request)!==JSON.stringify(transferRequest))
 throw Error('P1-C2 frozen portfolio transfer lost strict Research owner or paired source identity');
for(const invalid of [
 {...transferRequest,targets:transferRequest.targets.slice(0,1)},
 {...transferRequest,targets:[transferRequest.targets[1],transferRequest.targets[0]]},
 {...transferRequest,targets:[transferRequest.targets[0],{
  ...transferRequest.targets[1],secondary:{...transferRequest.targets[1].secondary,
   artifact_id:transferRequest.targets[0].secondary.artifact_id}}]},
 {...transferRequest,selected_candidate_id:'retuned_after_future'},
 {...transferRequest,costs:{taker_fee_bps:0}},
 {...transferRequest,account:'live_account'},
]){
 const refused=await invokeTransfer(invalid);
 if(refused.error?.code!==-32602||transferCalls.length!==1)
  throw Error('P1-C2 invalid or retrospectively retuned transfer reached Native/Engine');
}
console.log('mcp_portfolio_anchor_transfer_research_only PASS exact native DTO, six local denials, zero exchange');

// P1-D1: the Boolean gate controls exactly two cash-only allocations. The
// strict public boundary cannot reinterpret null as false or create a live
// trade; its request DTO reaches Research unchanged and only once.
const gateRequest=payloadFixtures.find(f=>f.tool==='research'&&
 f.action==='joint_gate_portfolio_backtest')!.positive;
const gateNativeCalls:any[]=[];
const gateEnv:any={RESEARCH_RUNTIME_TOKEN_SHA256:'f'.repeat(64),
 RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
  const native=JSON.parse(String(init.body));gateNativeCalls.push(native);
  return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:native.request_id,
   status:'completed',quality:'FRESH',warnings:[],
   result:{id:'joint_gate_portfolio_queued',state:'queued',progress:0}});
 }})}};
const invokeGate=async(args:any)=>await(await mcpApi.fetch(new Request('https://fixture/mcp',{
 method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:108,method:'tools/call',
  params:{name:'research',arguments:args}})}),gateEnv,ctx)).json() as any;
const gateResponse=await invokeGate(gateRequest);
if(gateResponse.error||gateResponse.result?.structuredContent?.status!=='accepted'||
 gateNativeCalls.length!==1||gateNativeCalls[0].operation?.type!=='research'||
 gateNativeCalls[0].target_owner!=='research'||
 JSON.stringify(gateNativeCalls[0].operation.request)!==JSON.stringify(gateRequest))
 throw Error('P1-D1 joint-gate portfolio did not retain exact typed Research request');
for(const invalid of [
 {...gateRequest,gate:'xor'},
 {...gateRequest,targets:{...gateRequest.targets,on_true:{primary_bps:7500,secondary_bps:3000}}},
 {...gateRequest,primary:gateRequest.secondary},
 {...gateRequest,secondary:{...gateRequest.secondary,instrument:'ETH-USDC'}},
 {...gateRequest,primary_graph:{...gateRequest.primary_graph,missing:'flat'}},
 {...gateRequest,secondary_graph:{...gateRequest.secondary_graph,target_if_false:-1}},
 {...gateRequest,costs:{...gateRequest.costs,funding_mode:'observed'}},
 {...gateRequest,data_mode:'historical_observed'},
 {...gateRequest,account:'private'},
 {...gateRequest,order:{type:'market'}},
]){
 const refused=await invokeGate(invalid);
 if(refused.error?.code!==-32602||gateNativeCalls.length!==1)
  throw Error('P1-D1 invalid gated weights/source/authority reached Native or financial owner');
}
console.log('mcp_joint_gate_portfolio_backtest_research_only PASS exact DTO, ten local denials, zero exchange');
for(const action of ['named_graph_backtest','named_graph_grid','named_portfolio_backtest']){
 const fixture=payloadFixtures.find(f=>f.tool==='research'&&f.action===action)!;
 const before:number=gateNativeCalls.length;
 const response=await invokeGate(fixture.positive);
 const native=gateNativeCalls[before];
 if(response.error||response.result?.structuredContent?.status!=='accepted'||
    gateNativeCalls.length!==before+1||native.target_owner!=='research'||
    native.operation?.type!=='research'||JSON.stringify(native.operation.request)!==JSON.stringify(fixture.positive))
  throw Error('named historical exact Research dispatch '+action);
 for(const invalid of fixture.negative){
  const denied=await invokeGate(invalid);
  if(denied.error?.code!==-32602||gateNativeCalls.length!==before+1)
   throw Error('invalid named historical dispatch '+action);
 }
}
console.log('mcp_named_historical_jobs_research_only PASS three typed routes and local denials');


// P1-C3: source pinning has one strict typed route into Research. The Edge
// must never allow a caller-supplied market payload, account or provenance
// field to bypass the Rust source/candle/evidence verifier.
const pinRequest=payloadFixtures.find(f=>f.tool==='research'&&f.action==='pin_dataset')!.positive;
const pinNativeCalls:any[]=[];
const pinEnv:any={RESEARCH_RUNTIME_TOKEN_SHA256:'f'.repeat(64),
 RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
  const native=JSON.parse(String(init.body));pinNativeCalls.push(native);
  return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:native.request_id,
   status:'completed',quality:'FRESH',warnings:[],
   result:{id:'pin_dataset_queued',state:'queued',progress:0}});
 }})}};
const invokePin=async(args:any)=>await(await mcpApi.fetch(new Request('https://fixture/mcp',{
 method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:395,method:'tools/call',
  params:{name:'research',arguments:args}})}),pinEnv,ctx)).json() as any;
const pinResponse=await invokePin(pinRequest);
if(pinResponse.error||pinResponse.result?.structuredContent?.status!=='accepted'||
 pinNativeCalls.length!==1||pinNativeCalls[0].operation?.type!=='research'||
 pinNativeCalls[0].target_owner!=='research'||
 JSON.stringify(pinNativeCalls[0].operation.request)!==JSON.stringify(pinRequest))
 throw Error('P1-C3 pin_dataset was not strictly routed to Research as a queued evidence mutation');
const swapPinRequest={...pinRequest,instrument:'BTC-USDT-SWAP'};
const swapPinResponse=await invokePin(swapPinRequest);
if(swapPinResponse.error||swapPinResponse.result?.structuredContent?.status!=='accepted'||
 Number(pinNativeCalls.length)!==2||pinNativeCalls[1].target_owner!=='research'||
 JSON.stringify(pinNativeCalls[1].operation.request)!==JSON.stringify(swapPinRequest))
 throw Error('Linear SWAP pin must use the existing exact Research route');
for(const invalid of [
 {...pinRequest,product:'SWAP'},
 {...pinRequest,instrument:'BTC-USDT-261225'},
 {...pinRequest,source:'custom_user_array'},
 {...pinRequest,bars:[{time:0,open:1,close:1}]},
 {...pinRequest,account:'live_account'},
 {...pinRequest,quote_currency:'USD'},
 {...pinRequest,start_ms:1},
 {...pinRequest,end_ms:29*60000},
 {...pinRequest,end_ms:8193*60000},
 ]){
 const refused=await invokePin(invalid);
 if(refused.error?.code!==-32602||Number(pinNativeCalls.length)!==2)
  throw Error('P1-C3 malformed pin_dataset reached Native or financial execution');
}
// The rejected 24-candle user scenario must explain itself even when the
// caller only receives error.message. No Native dispatch on either boundary.
for(const [invalid,field,expected] of [
 [{...pinRequest,end_ms:24*60000},'end_ms','30..8192 candles between start_ms and end_ms'],
 [{...pinRequest,end_ms:8193*60000},'end_ms','30..8192 candles between start_ms and end_ms'],
 [{...pinRequest,start_ms:1},'start_ms','aligned to timeframe_ms'],
 [{...pinRequest,end_ms:30*60000+1},'end_ms','aligned to timeframe_ms'],
] as const){
 const response=await invokePin(invalid);
 if(response.error?.code!==-32602||
    response.error?.data?.reason_code!=='INCOMPATIBLE_FIELDS'||
    response.error?.data?.field_path!==field||response.error?.data?.expected!==expected||
    !response.error?.message?.includes(expected)||!response.error?.message?.includes(field)||
    Number(pinNativeCalls.length)!==2)
  throw Error('pin_dataset causal refusal not preserved in public error or reached Native');
}
console.log('mcp_pin_dataset_research_only PASS SPOT and SWAP DTO, nine denials, zero exchange');

// P1-E1: the public retention envelope is a closed Research operation; even
// actual GC is selected only by native's bounded seven-day/reference policy.
const retentionCall:any[]=[];
const retentionEnv:any={RESEARCH_RUNTIME_TOKEN_SHA256:'f'.repeat(64),
 RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
  const native=JSON.parse(String(init.body));retentionCall.push(native);
  return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:native.request_id,
   status:'completed',quality:'FRESH',warnings:[],
   result:{schema:native.operation.request.operation.type==='collect'
      ?'okx.research.retention-collection/v1':'okx.research.retention/v1',
    operation:native.operation.request.operation.type,
    side_effects:'none',job_created:false,trading_authority:false,
    ...(native.operation.request.operation.type==='collect'?{storage:{
      schema:'okx.research.sha-payload-storage/v1',used_bytes:1024,max_bytes:8589934592,
      evidence_files:2,source_files:1,orphan_sweep:{
        schema:'okx.research.startup-orphan-sweep/v1',status:'COMPLETED',
        removed_files:3,reason_code:null,scope:'research_evidence_json_only'}}}:{})}});
 }})}};
const invokeRetention=async(args:any)=>await(await mcpApi.fetch(new Request('https://fixture/mcp',{
 method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:396,method:'tools/call',
  params:{name:'research',arguments:args}})}),retentionEnv,ctx)).json() as any;
const retentionRead={action:'retention',operation:{type:'inspect',job_id:'a'.repeat(64)}};
for(const expected of [retentionRead,
 {action:'retention',operation:{type:'pin',job_id:'a'.repeat(64)}},
 {action:'retention',operation:{type:'unpin',job_id:'a'.repeat(64)}},
 {action:'retention',operation:{type:'collect',limit:32,dry_run:true}},
]){
 const accepted=await invokeRetention(expected);
 const native=retentionCall.at(-1);
 if(accepted.error||accepted.result?.structuredContent?.status!=='completed'||
    native.operation?.type!=='research'||native.target_owner!=='research'||
    JSON.stringify(native.operation.request)!==JSON.stringify(expected))
  throw Error('P1-E1 retention lost strict Research owner or exact native DTO');
 if(expected.operation.type==='collect'&&
    (accepted.result?.structuredContent?.data?.storage?.used_bytes!==1024||
     accepted.result?.structuredContent?.data?.storage?.max_bytes!==8589934592||
     accepted.result?.structuredContent?.data?.storage?.orphan_sweep?.status!=='COMPLETED'||
     accepted.result?.structuredContent?.data?.storage?.orphan_sweep?.removed_files!==3))
  throw Error('P1-E2 Research storage occupancy lost across MCP projection');
}
const acceptedRetentionCalls=retentionCall.length;
for(const invalid of [
 {...retentionRead,operation:{...retentionRead.operation,job_id:'../engine.sqlite'}},
 {...retentionRead,operation:{...retentionRead.operation,job_id:'A'.repeat(64)}},
 {...retentionRead,operation:{...retentionRead.operation,account:'live'}},
 {action:'retention',operation:{type:'collect',limit:129,dry_run:false}},
 {action:'retention',operation:{type:'collect',limit:1,dry_run:false,force:true}},
 {action:'retention',operation:{type:'collect',limit:1,dry_run:false,artifact_ids:['sha256:'+'a'.repeat(64)]}},
 {action:'retention',operation:{type:'delete',job_id:'a'.repeat(64)}},
]){
 const refused=await invokeRetention(invalid);
 if(refused.error?.code!==-32602||retentionCall.length!==acceptedRetentionCalls)
  throw Error('P1-E1 malformed retention reached Native');
}
console.log('mcp_research_retention_typed_only PASS Research owner exact DTO, seven denials, zero exchange');

// P0 #537: an optional user graph must reach the Native request unchanged.
// Otherwise different hypotheses can silently reuse the flat market job.
const graphBase={action:'screen',instruments:['BTC-USDT'],fields:['returns'],
 timeframe_ms:60_000,start_ms:1795366800000,end_ms:1795374000000,limit:50};
const graphVariants=[
 graphBase,
 {...graphBase,composition:{version:'okx.market.composition/v1',
  steps:[{id:'width',op:'rolling_range',input:'close',period:3}],result_steps:['width']}},
 {...graphBase,composition:{version:'okx.market.composition/v1',steps:[
  {id:'change',op:'returns_series',input:'close'},
  {id:'avg3',op:'rolling_mean',input:'change',period:3},
  {id:'positive',op:'greater_than',input:'avg3',threshold:0},
  {id:'turn_on',op:'rising_edge',input:'positive'}],result_steps:['avg3','turn_on']}},
];
const graphCalls:any[]=[];
const graphEnv:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
 const native=JSON.parse(String(init.body));graphCalls.push(native);
 const fields=native.operation.request.composition?.result_steps??[];
 return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:native.request_id,
  status:'completed',quality:'FRESH',warnings:[],result:{kind:'market',
   job_id:'job-'+(fields.join('-')||'flat'),market_request_fingerprint:'hash-'+(fields.join('-')||'flat'),
   result_artifact:'artifact-'+(fields.join('-')||'flat'),query_plan:{composition:native.operation.request.composition??null},
   rows:[{metrics:{returns:-0.0073745589964719915,...(fields.includes('width')?{width:46.5}:{}),
    ...(fields.includes('avg3')?{avg3:-0.00031571803975194435,turn_on:false}:{})}}]}});
}})}};
const graphResults:any[]=[];
for(const args of graphVariants){
 const reply:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
  body:JSON.stringify({jsonrpc:'2.0',id:91,method:'tools/call',params:{name:'market',arguments:args}})}),graphEnv,ctx)).json();
 if(reply.error)throw Error('MCP graph rejected: '+JSON.stringify(reply.error));
 graphResults.push(reply.result.structuredContent);
 const sent=graphCalls.at(-1);
 if(sent.schema!=='okx.agent.request/v1'||sent.operation.type!=='market'||
   JSON.stringify(sent.operation.request)!==JSON.stringify(args))
  throw Error('MCP graph definition lost before Native dispatch');
}
if(new Set(graphResults.map(r=>r.data.job_id)).size!==3||
 new Set(graphResults.map(r=>r.data.market_request_fingerprint)).size!==3||
 new Set(graphResults.map(r=>r.data.result_artifact)).size!==3||
 graphResults[0].data.rows[0].metrics.width!==undefined||
 graphResults[1].data.rows[0].metrics.width!==46.5||
 graphResults[2].data.rows[0].metrics.avg3!==-0.00031571803975194435||
 graphResults[2].data.rows[0].metrics.turn_on!==false||
 !body.result.tools.find((tool:any)=>tool.name==='market')?.description.includes('composition'))
 throw Error('MCP graph projection or public invocation guidance lost');
console.log('P0_mcp_three_graphs_forwarded_and_distinct PASS');
// Research-only graph evaluation goes through the existing authenticated
// Research session. The sample response is a typed diagnostic, not trade
// admission, nor a fabricated Engine preview.
const graphSignalRead=payloadFixtures.find(x=>x.tool==='research'&&x.action==='evaluate_graph_signal')!.positive;
const {action:_signalAction,...graphSignalRequest}=graphSignalRead;
const signalDispatches:any[]=[];
let signalNativeProduct:any={kind:'unknown',data:{reason:'insufficient_warmup'}};
let signalNativeQuality='FRESH';
const signalEnv:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
 const sent=JSON.parse(String(init.body));signalDispatches.push(sent);
 return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:sent.request_id,
   status:'completed',quality:signalNativeQuality,warnings:[],result:signalNativeProduct});
}})}};
const evalSignal=async(args:any)=>await(await mcpApi.fetch(new Request('https://fixture/mcp',{
 method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:165,method:'tools/call',
  params:{name:'research',arguments:args}})}),signalEnv,ctx)).json() as any;
const signalResult=await evalSignal(graphSignalRead);
if(signalResult.error||signalResult.result?.structuredContent?.status!=='partial'||
 JSON.stringify(signalResult.result.structuredContent.quality)!==JSON.stringify({state:'partial'})||
 signalResult.result.structuredContent.data?.kind!=='unknown'||
 signalResult.result.structuredContent.data?.data?.reason!=='insufficient_warmup'||
 signalDispatches.length!==1)
 throw Error('Research graph signal typed unknown must degrade despite owner FRESH');
const signalWire=signalDispatches[0];
if(signalWire.schema!=='okx.agent.request/v1'||signalWire.target_owner!=='research'||
 typeof signalWire.request_id!=='string'||signalWire.request_id.length<16||
 signalWire.operation?.type!=='evaluate_graph_signal'||
 JSON.stringify(signalWire.operation.request)!==JSON.stringify(graphSignalRequest)||
 'account'in signalWire||'operator_governance'in signalWire||
 'account'in signalWire.operation.request)
 throw Error('Research graph evaluation leaked or altered owner/request/account identity');
for(const bad of [
 {...graphSignalRead,account:'finance-unauthorized'},
 {...graphSignalRead,bars:[{...graphSignalRead.bars[0],close:'not-a-price'}]},
 {...graphSignalRead,bars:[{...graphSignalRead.bars[0],extra:'unexpected'}]},
 {...graphSignalRead,bars:[...graphSignalRead.bars,...graphSignalRead.bars]},
 {...graphSignalRead,spec:{...graphSignalRead.spec,signal_step:'not-a-result'}},
]){
 const before:number=signalDispatches.length;
 const rejected=await evalSignal(bad);
 if(rejected.error?.code!==-32602||signalDispatches.length!==before)
  throw Error('Malformed graph signal crossed MCP public admission');
}
const duplicateSignal=await evalSignal({...graphSignalRead,bars:[...graphSignalRead.bars,...graphSignalRead.bars]});
if(duplicateSignal.error?.code!==-32602||
 duplicateSignal.error.data?.reason_code!=='INCOMPATIBLE_FIELDS'||
 duplicateSignal.error.data?.field_path!=='bars[1].time_ms'||
 duplicateSignal.error.data?.expected!=='strictly increasing unique timestamps'||
 !duplicateSignal.error.message?.includes('bars[1].time_ms')||
 signalDispatches.length!==1)
 throw Error('Duplicate graph candle must return precise public refusal without native dispatch');
const matchedSignalProposal={kind:'proposal',data:{
 schema:'okx.research.graph-proposal/v1',strategy_id:graphSignalRead.strategy_id,
 strategy_version:graphSignalRead.strategy_version,instrument:graphSignalRead.instrument,
 timeframe_ms:graphSignalRead.timeframe_ms,graph_sha256:'a'.repeat(64),
 source_sha256:'b'.repeat(64),last_closed_ms:graphSignalRead.bars.at(-1).time_ms,
 available_at_ms:graphSignalRead.available_at_ms,produced_at_ms:graphSignalRead.available_at_ms+1,
 observed_bars:graphSignalRead.bars.length,signal_known:true,
 action:{action:'set_target',position:'long'}}};
signalNativeProduct=matchedSignalProposal;
const proposalReply=await evalSignal(graphSignalRead);
if(proposalReply.error||proposalReply.result?.structuredContent?.status!=='completed'||
 proposalReply.result.structuredContent.data?.data?.action?.position!=='long')
 throw Error('Matched typed Research graph proposal failed independent Edge check');
for(const bad of [
 {...matchedSignalProposal,data:{...matchedSignalProposal.data,instrument:'ETH-USDT-SWAP'}},
 {...matchedSignalProposal,data:{...matchedSignalProposal.data,observed_bars:999}},
 {...matchedSignalProposal,data:{...matchedSignalProposal.data,source_sha256:'SHA256_NOT_VALID'}},
 {...matchedSignalProposal,data:{...matchedSignalProposal.data,action:{action:'set_target',position:'short'}}},
 {...matchedSignalProposal,data:{...matchedSignalProposal.data,action:{action:'set_target',position:['long']}}},
 {...matchedSignalProposal,data:{...matchedSignalProposal.data,action:{action:'hold',position:'long'}}},
 {...matchedSignalProposal,data:{...matchedSignalProposal.data,unknown_authority:true}},
 {kind:'unknown',data:{reason:'VENUE_APPROVED'}},
 {kind:'unknown',data:{reason:['insufficient_warmup']}},
 {kind:'unknown',data:{reason:'insufficient_warmup',financial_authority:true}},
]){
 signalNativeProduct=bad;signalNativeQuality='DEGRADED';
 const invalidReply=await evalSignal(graphSignalRead);
 if(invalidReply.error||invalidReply.result?.structuredContent?.status!=='failed'||
    invalidReply.result.structuredContent.data!==null||
    invalidReply.result.structuredContent.reason_code!=='RESEARCH_GRAPH_SIGNAL_OUTCOME_INVALID')
  throw Error('Malformed native graph decision must fail closed even if quality is degraded');
}
const graphCompositionSource={
 location:{kind:'step',index:0,field:'input'},reason:{reason_code:'SOURCE_UNAVAILABLE'}
};
signalNativeQuality='DEGRADED';
signalNativeProduct={kind:'error',data:{reason:'source_unavailable',composition_diagnostic:graphCompositionSource}};
const typedSignal=(await evalSignal(graphSignalRead)).result?.structuredContent;
if(typedSignal?.reason_code!=='RESEARCH_GRAPH_SIGNAL_EVALUATION_ERROR'||
 typedSignal.diagnostic?.reason?.reason_code!=='SOURCE_UNAVAILABLE'||
 typedSignal.diagnostic?.field_path!=='composition.steps[0].input'||
 typedSignal.next_action!=='correct_composition')
 throw Error('Graph IPC compiler facts lost at MCP');
for(const bad of [
 {kind:'unknown',data:{reason:'source_unavailable',composition_diagnostic:graphCompositionSource}},
 {kind:'error',data:{reason:'invalid_graph',composition_diagnostic:graphCompositionSource}},
 {kind:'error',data:{reason:'source_unavailable',composition_diagnostic:{...graphCompositionSource,port_index:0}}},
 {kind:'error',data:{reason:'source_unavailable',composition_diagnostic:{...graphCompositionSource,raw_reference:'private_payload'}}},
]){
 signalNativeProduct=bad;
 const result=(await evalSignal(graphSignalRead)).result?.structuredContent;
 if(result?.reason_code!=='RESEARCH_GRAPH_SIGNAL_OUTCOME_INVALID'||result.data!==null||result.diagnostic!==undefined)
  throw Error('Contradictory or unsafe compiler facts crossed graph MCP');
}
signalNativeQuality='FRESH';
signalNativeProduct={...matchedSignalProposal,data:{...matchedSignalProposal.data,
 signal_known:false,action:{action:'hold'}}};
const fallbackReply=await evalSignal(graphSignalRead);
if(fallbackReply.error||fallbackReply.result?.structuredContent?.status!=='partial'||
 fallbackReply.result.structuredContent.reason_code!=='RESEARCH_GRAPH_SIGNAL_POLICY_FALLBACK')
 throw Error('Unknown Boolean graph evidence cannot inherit FRESH from owner');
console.log('research_graph_signal_mcp_auth_owner_typed_unknown_and_negative PASS');

const capturedFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action===EVALUATE_CAPTURED_GRAPH_SIGNAL+'_strict')!;
const capturedArgs=capturedFixture.positive;
const {action:_captureAction,...captureRequest}=capturedArgs;
const captureGeneratedAt='2026-01-01T00:00:00.001234567Z';
const captureGeneratedMs=Date.parse(captureGeneratedAt);
const captureProposal={...matchedSignalProposal.data,
 strategy_id:capturedArgs.strategy_id,strategy_version:capturedArgs.strategy_version,
 instrument:capturedArgs.instrument,timeframe_ms:capturedArgs.timeframe_ms,
 last_closed_ms:captureGeneratedMs-120000,available_at_ms:captureGeneratedMs-1,
 produced_at_ms:captureGeneratedMs,observed_bars:capturedArgs.limit};
const captureEvidence={schema:'okx.research.captured-graph-signal-evidence/v1',
 source_kind:'verified_research_capture',proposal:captureProposal};
let captureReply:unknown={kind:'proposal',data:captureEvidence};
let captureNativePatch:Record<string,unknown>={};
const captureDispatches:any[]=[];
const captureEnv:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
 const sent=JSON.parse(String(init.body));captureDispatches.push(sent);
 return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:sent.request_id,
   status:'completed',generated_at:captureGeneratedAt,quality:'FRESH',warnings:[],
   result_schema:'okx.product/v1',failure:null,result:captureReply,...captureNativePatch});
}})}};
const rawCapture=(args:any,auth:any=ctx)=>mcpApi.fetch(new Request('https://fixture/mcp',{
 method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:166,method:'tools/call',
  params:{name:'research',arguments:args}})}),captureEnv,auth);
const callCapture=async(args:any)=>await(await rawCapture(args)).json() as any;
const validCapture=(await callCapture(capturedArgs)).result?.structuredContent;
if(validCapture?.status!=='completed'||validCapture.as_of_ms!==captureGeneratedMs||
   validCapture.data?.data?.source_kind!=='verified_research_capture'||
   validCapture.data.data.proposal.observed_bars!==1000||
   captureDispatches[0]?.target_owner!=='research'||
   captureDispatches[0]?.operation?.type!==EVALUATE_CAPTURED_GRAPH_SIGNAL||
   JSON.stringify(captureDispatches[0].operation.request)!==JSON.stringify(captureRequest))
 throw Error('Verified Research capture must be bound to the exact typed request and owner');
const capturedPublished=body.result.tools.find((t:any)=>t.name==='research');
const capturedBranch=capturedPublished?.inputSchema?.oneOf.find((branch:any)=>
 branch.properties?.action?.const===EVALUATE_CAPTURED_GRAPH_SIGNAL);
if(!capturedPublished?.description.includes('verified Research capture')||!capturedBranch||
 'bars' in capturedBranch.properties||'available_at_ms' in capturedBranch.properties)
 throw Error('tools/list must distinguish captured graph evidence and caller bars');
const captureCallsBefore=captureDispatches.length;
const unauthenticated=await rawCapture(capturedArgs,{auth:{scope:['research:read']}});
if(unauthenticated.status!==403)throw Error('captured graph requires authenticated MCP scope');
for(const bad of capturedFixture.negative){
 const result=await callCapture(bad);
 if(result.error?.code!==-32602)throw Error('malformed captured graph call must fail public admission');
}
if(captureDispatches.length!==captureCallsBefore)throw Error('denied captured graph call reached Research');
for(const malformed of [
 matchedSignalProposal,
 {kind:'proposal',data:{...captureEvidence,source_kind:'first_venue_publication'}},
 {kind:'proposal',data:{...captureEvidence,source_kind:'caller_supplied'}},
 {kind:'proposal',data:{...captureEvidence,claimed_first_publication_ms:captureGeneratedMs}},
 ...[
  {strategy_id:'wrong'}, {strategy_version:'wrong'}, {instrument:'ETH-USDT'},
  {timeframe_ms:180000}, {graph_sha256:'NOT_SHA256'}, {source_sha256:'NOT_SHA256'},
  {observed_bars:0}, {observed_bars:999}, {observed_bars:1001},
  {last_closed_ms:1}, {last_closed_ms:captureGeneratedMs-59999},
  {available_at_ms:captureGeneratedMs-81000}, {produced_at_ms:captureGeneratedMs+1},
  {produced_at_ms:captureGeneratedMs-2},
  {action:{action:'set_target',position:'short'}},
  {signal_known:false,action:{action:'set_target',position:'long'}},
 ].map(change=>({kind:'proposal',data:{...captureEvidence,proposal:{...captureProposal,...change}}})),
 {kind:'unknown',data:{reason:'invalid_graph'}},
 {kind:'error',data:{reason:'resource_busy'}},
 {kind:'unknown',data:{reason:'source_unavailable',treat_as_success:true}},
]){
 captureReply=malformed;captureNativePatch={quality:'DEGRADED'};
 const rejected=(await callCapture(capturedArgs)).result?.structuredContent;
 if(rejected?.status!=='failed'||rejected.data!==null||
    rejected.reason_code!=='RESEARCH_CAPTURED_GRAPH_OUTCOME_INVALID')
  throw Error('Malformed captured graph product must fail even with degraded owner quality');
}
captureReply={kind:'proposal',data:captureEvidence};
for(const shell of [
 {generated_at:'not-an-owner-clock'}, {generated_at:'2026-02-31T00:00:00Z'},
 {result_schema:'unknown'}, {quality:'NOT_READY'},
 {status:'failed',failure:{code:'RESEARCH_REQUEST_TIMEOUT',message:'timeout',retryable:true}},
 {extra_product:'unexpected'},
]){
 captureNativePatch=shell;
 const rejected=(await callCapture(capturedArgs)).result?.structuredContent;
 // Wire metadata is checked once at dispatch. A valid quality enum
 // that contradicts a known graph proposal remains a product-level failure.
 const reason='quality' in shell
   ?'RESEARCH_CAPTURED_GRAPH_OUTCOME_INVALID':'INVALID_RUNTIME_RESULT';
 if(rejected?.status!=='failed'||rejected.data!==null||
    rejected.reason_code!==reason||rejected.retryable!==false)
  throw Error('Malformed captured graph owner envelope must fail closed: '+JSON.stringify(shell));
}
captureNativePatch={request_id:'different-native-request'};
const mismatchedCapture=(await callCapture(capturedArgs)).result?.structuredContent;
if(mismatchedCapture?.status!=='unknown'||mismatchedCapture.data!==null||
   mismatchedCapture.reason_code!=='RESPONSE_REQUEST_ID_MISMATCH')
 throw Error('Captured product cannot bind to a different invocation');
captureNativePatch={quality:'DEGRADED'};
for(const [result,status,code] of [
 [{kind:'unknown',data:{reason:'resource_busy'}},'partial','RESEARCH_CAPTURED_GRAPH_UNKNOWN'],
 [{kind:'error',data:{reason:'source_unavailable'}},'failed','RESEARCH_CAPTURED_GRAPH_EVALUATION_ERROR'],
 [{kind:'proposal',data:{...captureEvidence,proposal:{...captureProposal,
  signal_known:false,action:{action:'hold'}}}},'partial','RESEARCH_CAPTURED_GRAPH_POLICY_FALLBACK'],
] as const){
 captureReply=result;
 const projected=(await callCapture(capturedArgs)).result?.structuredContent;
 if(projected?.status!==status||projected.reason_code!==code||projected.quality==='FRESH')
  throw Error('Captured unknown, errors, and policy fallback must not become fresh proposals');
}
captureReply={kind:'error',data:{reason:'source_unavailable',composition_diagnostic:graphCompositionSource}};
const typedCapture=(await callCapture(capturedArgs)).result?.structuredContent;
if(typedCapture?.status!=='failed'||typedCapture.diagnostic?.reason?.reason_code!=='SOURCE_UNAVAILABLE'||
 typedCapture.next_action!=='correct_composition')
 throw Error('Captured graph compiler facts lost at MCP');
captureReply={kind:'error',data:{reason:'invalid_graph',composition_diagnostic:graphCompositionSource}};
const contradictoryCapture=(await callCapture(capturedArgs)).result?.structuredContent;
if(contradictoryCapture?.reason_code!=='RESEARCH_CAPTURED_GRAPH_OUTCOME_INVALID'||contradictoryCapture.data!==null)
 throw Error('Captured graph accepted contradictory compiler facts');
console.log('research_captured_graph_mcp_verified_identity_and_diagnostics PASS');

const namedCaptureFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action===EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL+'_strict')!;
const namedReplayFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action===REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL+'_strict')!;
const namedCaptureArgs=namedCaptureFixture.positive,namedReplayArgs=namedReplayFixture.positive;
const namedEvidence={schema:'okx.research.captured-named-graph-signal-evidence/v1',
 artifact_id:namedReplayArgs.artifact_id,definition_snapshot_sha256:namedCaptureArgs.snapshot.content_sha256,
 proposal:{...captureProposal,strategy_id:namedCaptureArgs.strategy_id,strategy_version:namedCaptureArgs.strategy_version}};
captureReply={kind:'proposal',data:namedEvidence};
for(const fixture of [namedCaptureFixture,namedReplayFixture]){
 const {action,...request}=fixture.positive;
 const replay=action===REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL;
 captureNativePatch={quality:replay?'STALE':'FRESH'};
 const result=(await callCapture(fixture.positive)).result?.structuredContent;
 const sent=captureDispatches.at(-1);
 if(result?.status!==(replay?'partial':'completed')||result?.data?.data?.artifact_id!==namedEvidence.artifact_id||
    result.request_id!==sent.request_id||sent.target_owner!=='research'||
    sent.operation.type!==action||JSON.stringify(sent.operation.request)!==JSON.stringify(request)||
    (replay&&(result.as_of_ms!==captureProposal.available_at_ms||result.quality?.state!=='stale')))
  throw Error('Named graph response must bind the request, artifact and archived capture clock');
 const dispatched=captureDispatches.length;
 for(const invalid of fixture.negative)
  if((await callCapture(invalid)).error?.code!==-32602)throw Error('Named graph malformed request reached dispatch');
 if((await rawCapture(fixture.positive,{auth:{scope:['research:read']}})).status!==403||
    captureDispatches.length!==dispatched)throw Error('Named graph denied call reached Research');
}
for(const [args,quality,change] of [
 [namedCaptureArgs,'FRESH',{definition_snapshot_sha256:'sha256:'+'1'.repeat(64)}],
 [namedCaptureArgs,'FRESH',{artifact_id:'broken'}],
 [namedReplayArgs,'STALE',{artifact_id:'sha256:'+'1'.repeat(64)}],
 [namedReplayArgs,'FRESH',{}],
] as const){
 captureReply={kind:'proposal',data:{...namedEvidence,...change}};captureNativePatch={quality};
 const result=(await callCapture(args)).result?.structuredContent;
 if(result?.reason_code!=='RESEARCH_CAPTURED_NAMED_GRAPH_OUTCOME_INVALID'||result.data!==null)
  throw Error('Named graph reply escaped identity or replay clock validation');
}
captureNativePatch={quality:'DEGRADED'};
const detail='named_series:UNKNOWN_FUNCTION:identity@8:path=reading@identity@8';
const quantileDetail='composition.steps[0].quantile_bps:REQUIRED_0..10000:path=signal@quantile@1/window';
for(const validDetail of [detail,quantileDetail]){
 captureReply={kind:'error',data:{reason:'invalid_graph',detail:validDetail}};
 const namedError=(await callCapture(namedCaptureArgs)).result?.structuredContent;
 if(namedError?.status!=='failed'||namedError?.reason_code!=='RESEARCH_CAPTURED_NAMED_GRAPH_EVALUATION_ERROR'||
    namedError?.data?.data?.detail!==validDetail||namedError.request_id!==captureDispatches.at(-1).request_id)
  throw Error('Named graph diagnostic lost its reason, call path or invocation');
}
for(const badDetail of ['secret output','named_series:secret output',detail+'\n',detail.repeat(30),
 quantileDetail.replace('10000','10001')]){
 captureReply={kind:'error',data:{reason:'invalid_graph',detail:badDetail}};
 const result=(await callCapture(namedCaptureArgs)).result?.structuredContent;
 if(result?.reason_code!=='RESEARCH_CAPTURED_NAMED_GRAPH_OUTCOME_INVALID'||result.data!==null)
  throw Error('Named graph diagnostic allowed unbounded or untyped native text');
}
const namedComposition={
 location:typedCompositionDiagnostic.location,reason:typedCompositionDiagnostic.reason
};
captureReply={kind:'error',data:{reason:'invalid_graph',
 detail:'composition.steps[0].other:UNIT_MISMATCH',composition_diagnostic:namedComposition}};
const typedNamed=(await callCapture(namedCaptureArgs)).result?.structuredContent;
if(typedNamed?.status!=='failed'||typedNamed.diagnostic?.reason?.actual_unit!=='ratio'||
 typedNamed.diagnostic?.field_path!=='composition.steps[0].other'||
 typedNamed.next_action!=='correct_composition')
 throw Error('Named graph compiler facts lost at MCP');
captureReply={kind:'error',data:{reason:'invalid_graph',composition_diagnostic:{...namedComposition,variant_index:0}}};
const invalidNamed=(await callCapture(namedCaptureArgs)).result?.structuredContent;
if(invalidNamed?.reason_code!=='RESEARCH_CAPTURED_NAMED_GRAPH_OUTCOME_INVALID'||invalidNamed.data!==null)
 throw Error('Named captured graph accepted unrelated variant diagnostic');
for(const revisionFailure of ['COMPOSITION_REVISIONS_UNAVAILABLE','COMPOSITION_REVISION_MISMATCH']){
 captureReply={kind:'error',data:{reason:'invalid_graph',detail:revisionFailure}};
 const replayError=(await callCapture(namedReplayArgs)).result?.structuredContent;
 if(replayError?.status!=='failed'||replayError.reason_code!==revisionFailure||
    replayError.data?.data?.detail!==revisionFailure||replayError.retryable!==false)
  throw Error('Named replay lost its exact semantic revision refusal');
 const wrongRoute=(await callCapture(namedCaptureArgs)).result?.structuredContent;
 if(wrongRoute?.reason_code!=='RESEARCH_CAPTURED_NAMED_GRAPH_OUTCOME_INVALID'||wrongRoute.data!==null)
  throw Error('Named evaluation accepted a replay-only revision refusal');
}
captureReply={kind:'error',data:{reason:'source_unavailable',detail:'COMPOSITION_REVISION_MISMATCH'}};
const wrongRevisionReason=(await callCapture(namedReplayArgs)).result?.structuredContent;
if(wrongRevisionReason?.reason_code!=='RESEARCH_CAPTURED_NAMED_GRAPH_OUTCOME_INVALID'||wrongRevisionReason.data!==null)
 throw Error('Named replay accepted contradictory revision refusal');
console.log('research_named_captured_graph_mcp_eval_replay_binding_and_diagnostics PASS');
// Exercise the real Worker MCP projection/dispatch for 100 independent read-only
// requests. The Durable Object is a deterministic fixture, not a physical network SLA.
let inFlightRead=0,maxInFlightRead=0,nativeReadCount=0;
const readOnlyEnv:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
 nativeReadCount++;inFlightRead++;maxInFlightRead=Math.max(maxInFlightRead,inFlightRead);
 await Promise.resolve();inFlightRead--;
 return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:JSON.parse(String(init.body)).request_id,
   status:'completed',quality:'FRESH',warnings:[],
   result:{schema:'okx.research.capabilities/v1',strategy_ids:['ema_cross_v1']}});
}})}};
const hundred=await Promise.all(Array.from({length:100},async(_,i)=>{
 const res=await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({
   jsonrpc:'2.0',id:i+100,method:'tools/call',params:{name:'research',arguments:{action:'capabilities'}}
 })}),readOnlyEnv,ctx);
 return res.json() as Promise<any>;
}));
if(nativeReadCount!==100||maxInFlightRead<2||hundred.length!==100||
 hundred.some((x:any,i:number)=>x.id!==i+100||x.result?.structuredContent?.status!=='completed'||
 x.result?.structuredContent?.data?.schema!=='okx.research.capabilities/v1'||x.error))
 throw Error('100 concurrent Worker read-only fixture requests lost or incorrectly projected');
console.log('worker_100_concurrent_readonly_fixture PASS 100 native fixture reads zero real POST');

// The real Worker projection must preserve typed, bounded capability discovery
// through the MCP wrapper. The full legacy catalogue already nears the 12 KiB
// normal result budget, so extensions belong behind one-section requests.
const derivedGraphCapabilitySections=[
 ['graph_grid_proof','okx.research.graph-grid-proof/v1'],
 ['graph_grid_cost_stress','okx.research.graph-grid-cost-stress/v1'],
 ['graph_grid_oos_cost_stress','okx.research.graph-grid-oos-cost-stress/v1'],
 ['graph_grid_oos_temporal_attribution','okx.research.graph-grid-oos-temporal/v1'],
 ['graph_grid_oos_multi_period_robustness','okx.research.graph-grid-oos-multi-period/v1'],
 ['graph_grid_anchor_transfer','okx.research.graph-grid-anchor-transfer/v1'],
] as const;
const capturedGraphCapability={
 request_schema:'okx.research.captured-graph-signal-request/v1',
 evidence_schema:'okx.research.captured-graph-signal-evidence/v1',
 source_kind:'verified_research_capture',available_at:'research_capture',
 first_venue_publication_verified:false,limit:{min:1,max:1000},
 timeframes_ms:[60000,180000,300000,900000,1800000,3600000,14400000,86400000],
 window:{up_to_100:'bounded_recent_capture_closed_bars',above_100:'complete_contiguous_closed_window'},
 trading_authority:false,
};
const namedGraphCapabilities={
 [EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL]:{
  request_schema:namedCaptureArgs.schema,evidence_schema:namedEvidence.schema,
  source_kind:'verified_research_capture',definition_identity:'snapshot_content_sha256',
  max_definitions:32,max_nodes:32,max_arguments:16,max_projections:14,trading_authority:false,
 },
 [REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL]:{
  request_schema:namedReplayArgs.schema,evidence_schema:namedEvidence.schema,
  source_kind:'immutable_capture_artifact',available_at:'original_research_capture',trading_authority:false,
 },
};
for(const [section,result] of [
 ['overview',{schema:'okx.research.capabilities.overview/v1',quality:'fresh',
   sections:['pin_dataset',DATED_SOURCE_ACTION,'named_historical','retention','strategy_ids','graph_backtest','graph_grid','compare_results',
     'event_study',MULTIVARIATE_STUDY_ACTION,HYPOTHESIS_STUDY_ACTION,HYPOTHESIS_FAMILY_ACTION,BASKET_BACKTEST_ACTION,LINEAR_BACKTEST_ACTION,MIXED_BACKTEST_ACTION,DATED_BACKTEST_ACTION,'joint_analysis','joint_graph_study','portfolio_backtest','joint_gate_portfolio_backtest','portfolio_anchor_transfer',
     'pair_residual_study','strategy_compositions','strategy_definitions',
     'supported_data_modes','unavailable_data_modes','timeframes_ms','limits',
     'resource_proof','ipc_isolation','result_views','decisions','oos',
     'economics','source_evidence',...derivedGraphCapabilitySections.map(([name])=>name)],
   section_count:41,trading_authority:false,
   synchronous_reads:{[EVALUATE_CAPTURED_GRAPH_SIGNAL]:capturedGraphCapability,...namedGraphCapabilities}}],
 ['named_historical',{schema:'okx.research.capability-section/v1',section:'named_historical',
   descriptor:{version:'okx.research.named-historical/v1',actions:[
     {action:'named_graph_backtest'},{action:'named_graph_grid'},{action:'named_portfolio_backtest'}],
     source:'sha256_pinned_spot',data_mode:'counterfactual',trading_authority:false}}],
 ['event_study',{schema:'okx.research.capability-section/v1',section:'event_study',
   descriptor:{action:'event_study',version:'okx.research.event-study/v1',
     result_schema:'okx.research.event-study-result/v1',source:'sha256_pinned_spot',
     condition:'one_causal_boolean_or_event_projection',outcome:'future_close_to_close_return_ratio',
     horizon_bars:{min:1,max:1000},max_bars:10000,
     cohorts:['events','non_events','all_known_condition_baseline'],
     frequency_denominator:'confirmed_outcomes',quantile:'type_7',
     result_views:['summary','export'],summary_rows:'authenticated_cursor',data_mode:'counterfactual',
     historical_publication_verified:false,statistical_significance_verified:false,trading_authority:false}}],
 [MULTIVARIATE_STUDY_ACTION,{schema:'okx.research.capability-section/v1',section:MULTIVARIATE_STUDY_ACTION,
   descriptor:{action:MULTIVARIATE_STUDY_ACTION,mcp_tool:'research.'+MULTIVARIATE_STUDY_ACTION,
     version:'okx.research.multivariate/v1',source:'sha256_pinned_spot',
     historical_publication_verified:false,trading_authority:false}}],
 [HYPOTHESIS_STUDY_ACTION,{schema:'okx.research.capability-section/v1',section:HYPOTHESIS_STUDY_ACTION,
   descriptor:{action:HYPOTHESIS_STUDY_ACTION,mcp_tool:'research.'+HYPOTHESIS_STUDY_ACTION,
     version:'okx.research.hypothesis/v1',independent_samples_assumed:false,
     statistical_significance_verified:false,trading_authority:false}}],
 [HYPOTHESIS_FAMILY_ACTION,{schema:'okx.research.capability-section/v1',section:HYPOTHESIS_FAMILY_ACTION,
   descriptor:{action:HYPOTHESIS_FAMILY_ACTION,mcp_tool:'research.'+HYPOTHESIS_FAMILY_ACTION,
     version:'okx.research.hypothesis-family/v1',statistical_significance_verified:false,
     multiple_testing_control:'holm_conditional_asymptotic_complete_family',trading_authority:false}}],
 [BASKET_BACKTEST_ACTION,{schema:'okx.research.capability-section/v1',section:BASKET_BACKTEST_ACTION,
   descriptor:{action:BASKET_BACKTEST_ACTION,mcp_tool:'research.'+BASKET_BACKTEST_ACTION,
     version:'okx.research.basket/v1',product:'spot',max_assets:8,
     historical_publication_verified:false,trading_authority:false}}],
 [LINEAR_BACKTEST_ACTION,{schema:'okx.research.capability-section/v1',section:LINEAR_BACKTEST_ACTION,
   descriptor:{action:LINEAR_BACKTEST_ACTION,mcp_tool:'research.'+LINEAR_BACKTEST_ACTION,
     version:'okx.research.linear-study/v1',product:'linear_swap',venue_margin_verified:false,trading_authority:false}}],
 [MIXED_BACKTEST_ACTION,{schema:'okx.research.capability-section/v1',section:MIXED_BACKTEST_ACTION,
   descriptor:{action:MIXED_BACKTEST_ACTION,mcp_tool:'research.'+MIXED_BACKTEST_ACTION,
     version:'okx.research.mixed-study/v1',products:['spot','linear_swap'],spot_collateral:false,trading_authority:false}}],
 ['pin_dataset',{schema:'okx.research.capability-section/v1',section:'pin_dataset',
   descriptor:{action:'pin_dataset',artifact_schema:'okx.research.dataset/398.2',
     products:['spot','linear_swap'],closed_candles_only:true,trading_authority:false}}],
 ['retention',{schema:'okx.research.capability-section/v1',section:'retention',
   descriptor:{action:'retention',operations:['inspect','pin','unpin','collect'],
     collection:'bounded_reachable_expired_only',max_jobs_per_sweep:128,
     startup_orphan_sweep:{receipt_schema:'okx.research.startup-orphan-sweep/v1',
       readback:'retention.collect.storage.orphan_sweep',status_values:['COMPLETED','DEFERRED'],
       scope:'research_evidence_json_only'},
     trading_authority:false}}],
 ['portfolio_anchor_transfer',{schema:'okx.research.capability-section/v1',
   section:'portfolio_anchor_transfer',descriptor:{version:'okx.research.spot-portfolio-anchor-transfer/v1',
     targets:[2,4],frozen:true,trading_authority:false}}],
 ['joint_gate_portfolio_backtest',{schema:'okx.research.capability-section/v1',
   section:'joint_gate_portfolio_backtest',descriptor:{version:'okx.research.joint-gate-portfolio-backtest/v1',
     gates:['and','or'],targets:'one_true_or_false_pair_weight_bps_0_to_10000_total_each',
     missing_policy:'unknown_holds_existing_positions',
     available_result_views:['summary','trades','equity','export'],trading_authority:false}}],
 ...derivedGraphCapabilitySections.map(([name,version])=>[name,{
   schema:'okx.research.capability-section/v1',section:name,descriptor:{
     action:name,version,available_result_views:name==='graph_grid_proof'?['summary','export']:['summary','variants','export'],
     lifecycle:{submit:name,status:'status',result:'result',export:{action:'result',view:'export'},
       required_fields:{status:['job_id'],result:['job_id','limit']},result_limit:{min:1,max:50},
       source_reference_from_status:{job_id:'id',result_id:'artifact',required_state:'completed'}},
     historical_publication_verified:false,statistical_significance_verified:false,
     trading_authority:false,
   },
 }] as const),
] as const){
 let observedSection:string|undefined;
 let observedRequestId:string|undefined;
 let observedOwner:string|undefined;
 let observedOperation:string|undefined;
 let dispatches=0;
 const env:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(_url:string,init:RequestInit)=>{
   const request=JSON.parse(String(init.body));
   dispatches++;
   observedRequestId=request.request_id;
   observedOwner=request.target_owner;
   observedOperation=request.operation?.type;
   observedSection=request.operation?.request?.section;
   return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:request.request_id,
     status:'completed',quality:'FRESH',warnings:[],result});
 }})}};
 const response=await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({
   jsonrpc:'2.0',id:501,method:'tools/call',params:{name:'research',arguments:{action:'capabilities',section}}
 })}),env,ctx);
 const body=await response.json() as any;
 const projected=body.result?.structuredContent;
 const projectionBytes=new TextEncoder().encode(JSON.stringify(projected)).byteLength;
 if(body.error||body.id!==501||dispatches!==1||observedSection!==section||
    observedOwner!=='research'||observedOperation!=='research'||
    typeof observedRequestId!=='string'||projected?.request_id!==observedRequestId||
    projected?.status!=='completed'||
    projected?.data?.schema!==result.schema||projectionBytes>12_288||
    JSON.stringify(projected).includes('RESPONSE_BUDGET_EXCEEDED'))
   throw Error(`research ${section} capability MCP projection failed or exceeded budget (${projectionBytes})`);
 if(section==='overview'&&
    (projected.data.section_count!==projected.data.sections.length||!projected.data.sections.includes('named_historical')||
     !projected.data.sections.includes('event_study')||!projected.data.sections.includes(MULTIVARIATE_STUDY_ACTION)||
     !projected.data.sections.includes(HYPOTHESIS_STUDY_ACTION)||
     !projected.data.sections.includes(HYPOTHESIS_FAMILY_ACTION)||
     !projected.data.sections.includes(BASKET_BACKTEST_ACTION)||!projected.data.sections.includes(LINEAR_BACKTEST_ACTION)||!projected.data.sections.includes(MIXED_BACKTEST_ACTION)||!projected.data.sections.includes(DATED_SOURCE_ACTION)||!projected.data.sections.includes(DATED_BACKTEST_ACTION)||
     derivedGraphCapabilitySections.some(([name])=>!projected.data.sections.includes(name))||
     JSON.stringify(projected.data.synchronous_reads?.[EVALUATE_CAPTURED_GRAPH_SIGNAL])!==
       JSON.stringify(capturedGraphCapability)||
     Object.entries(namedGraphCapabilities).some(([action,capability])=>
       JSON.stringify(projected.data.synchronous_reads?.[action])!==JSON.stringify(capability))))
   throw Error('Research capability sections and captured graph limits must survive overview projection');
 if(section==='event_study'){
   const descriptor=projected.data.descriptor;
   if(descriptor?.action!=='event_study'||descriptor?.condition!=='one_causal_boolean_or_event_projection'||
      descriptor?.historical_publication_verified!==false||descriptor?.statistical_significance_verified!==false||
      descriptor?.trading_authority!==false||JSON.stringify(descriptor?.result_views)!==JSON.stringify(['summary','export']))
     throw Error('Independent event study must preserve causal descriptive-only capability');
 }
 if(derivedGraphCapabilitySections.some(([name])=>name===section)){
   const descriptor=projected.data.descriptor;
   if(descriptor?.action!==section||
      descriptor?.version!==derivedGraphCapabilitySections.find(([name])=>name===section)?.[1]||
      JSON.stringify(descriptor?.available_result_views)!==JSON.stringify(section==='graph_grid_proof'?['summary','export']:['summary','variants','export'])||
      descriptor?.lifecycle?.status!=='status'||descriptor?.lifecycle?.result!=='result'||
      descriptor?.lifecycle?.export?.view!=='export'||descriptor?.trading_authority!==false)
     throw Error(`Derived Research ${section} recipe lost typed, read-only lifecycle details`);
   if(JSON.stringify(descriptor?.lifecycle?.required_fields)!==
        JSON.stringify({status:['job_id'],result:['job_id','limit']})||
      descriptor?.lifecycle?.result_limit?.min!==1||descriptor?.lifecycle?.result_limit?.max!==50||
      JSON.stringify(descriptor?.lifecycle?.source_reference_from_status)!==
        JSON.stringify({job_id:'id',result_id:'artifact',required_state:'completed'})||
      descriptor?.historical_publication_verified!==false||
      descriptor?.statistical_significance_verified!==false)
     throw Error(`Derived Research ${section} recipe overclaims provenance or lacks required read fields`);
 }
 if(section==='retention'&&
    projected?.data?.descriptor?.startup_orphan_sweep?.readback!==
      'retention.collect.storage.orphan_sweep')
   throw Error('P1-E2 startup orphan sweep readback descriptor lost across MCP');
}
// An unknown future section is rejected by the public Edge schema before
// dispatch. No fabricated native capability, guessed recipe or runtime read.
const unknownCapabilitySection=await mcpApi.fetch(new Request('https://fixture/mcp',{
 method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:502,method:'tools/call',
  params:{name:'research',arguments:{action:'capabilities',section:'PRIVATE_UNSUPPORTED_SECTION'}}})
}),{} as any,ctx);
const unknownCapabilityBody=await unknownCapabilitySection.json() as any;
if(unknownCapabilityBody.id!==502||unknownCapabilityBody.error?.code!==-32602||
 unknownCapabilityBody.error?.data?.field_path!=='section'||
 JSON.stringify(unknownCapabilityBody).includes('PRIVATE_UNSUPPORTED_SECTION'))
 throw Error('Unsupported Research capability section must fail before runtime without echoing values');
console.log('research_bounded_capabilities_overview_and_section_mcp_projection PASS');

// Worker MCP mutation routes through an in-memory DO with NO exchange access.
// Success and business refusal: route fidelity, identity, retries, bounded shell.
const fakeGovernanceBase={schema:'okx.governance/v3',revision:0,
 installation_id:'fixture_installation',campaign_id:'sha256:'+'c'.repeat(64),
 campaign_loss_limit_usd:'10',max_total_modelled_loss_usdt:'5',accounts:[]};
const fakeGovernanceLimits={max_modelled_loss_usdt:'2',max_order_loss_usdt:'1',
 max_notional_usdt:'100',max_leverage:'2',max_daily_realized_loss_usdt:'1',
 max_drawdown_ratio:'0.1',allowed_instruments:['BTC-USDT']};
const fakeMutationActions:[string,string][]=[
 ['accounts','connect'],['accounts','pause'],['accounts','resume'],['accounts','set_limits'],
 ['strategies','create'],['strategies','update'],['strategies','start'],['strategies','stop'],
 ['strategies','restore_configuration'],
 ['trade','execute'],['trade','cancel'],['trade','close'],
];
for(const [tool,action] of fakeMutationActions){
 const fixture=payloadFixtures.find(x=>x.tool===tool&&x.action===action)
  ?? (action==='resume'||action==='stop'
    ?payloadFixtures.find(x=>x.tool===tool&&x.action===(action==='resume'?'pause':'start'))
    :undefined);
 if(!fixture)throw Error('missing mutation fixture '+tool+'.'+action);
 const args={...fixture.positive,action,...(tool==='accounts'&&
   (action==='connect'||action==='set_limits')?{limits:fakeGovernanceLimits}:{})};
 for(const negative of [false,true]){
  const visits:{path:string;request:any}[]=[];
  const fakeHandler=async(url:string,init?:RequestInit)=>{
   const path=new URL(url).pathname;
   const request=init?.body?JSON.parse(String(init.body)):null;
   visits.push({path,request});
   if(negative)return Response.json(path==='/dispatch'
    ?{schema:'okx.direct-transport.result/v1',status:'FAILED',reason:'FAKE_VENUE_REJECTED',retryable:false}
    :{status:'FAILED',reason:'STALE_ACCESS_REVISION',retryable:false});
   if(path==='/dispatch'&&request?.operation?.type==='connect_account'){
    const op=request.operation;
    return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:request.request_id,
     status:'completed',quality:'FRESH',warnings:[],result:{alias:op.alias,
      credential_ref:op.credential_ref,connect_operation_id:op.operation_id,
      configuration_digest:op.request_digest,
      account_key:{venue:'okx',environment:'demo',verified_uid:'a'.repeat(64)}}});
   }
   if(path==='/account-governance')return Response.json({...fakeGovernanceBase,
    status:'CONFIGURED',access:[],readiness:{state:'not_evaluated',reason:null},
    last_admission:null,complete_all_account_census:'not_evaluated',available_for_new_risk_usdt:null});
   if(path==='/dispatch')return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,
    request_id:request.request_id,status:'completed',quality:'FRESH',warnings:[],
    result:{schema:'okx.fake-venue.fixture/v1',venue:'fake',exchange_post_count:0}});
   const uid='a'.repeat(64),accountKey='okx:demo:'+uid;
   const id=path==='/account-governance/enroll'?request.alias:args.account;
   const revision=path==='/account-governance/enroll'?1:Math.max(1,args.expected_revision+1);
   const account={id,label:id,venue:'okx',environment:'demo',
    uid_fingerprint:uid,identity_verified:true,account_key:accountKey,
    enabled:action==='resume'||path==='/account-governance/enroll'&&request.enabled,
    explicit_pause:action==='pause',policy_revision:revision,
    limits:path==='/account-governance/enroll'?request.limits:fakeGovernanceLimits,
    strategies:[]};
   if(path==='/account-governance/enroll')return Response.json({status:'CONNECTED',
    account,readiness:{state:'not_evaluated'}});
   const policy={...fakeGovernanceBase,revision,accounts:[account]};
   return Response.json({...policy,status:'CONFIGURED',
    access:[{account:id,enabled:account.enabled,explicit_pause:account.explicit_pause,
     policy_revision:revision}],readiness:{state:'not_evaluated',reason:null},
    last_admission:null,complete_all_account_census:'not_evaluated',
    available_for_new_risk_usdt:null});
  };
  const fake:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:fakeHandler})}};
  const rpc:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
   body:JSON.stringify({jsonrpc:'2.0',id:902,method:'tools/call',params:publicArgs(tool,args)})}),fake,ctx)).json();
  if(rpc.error||!rpc.result?.structuredContent)throw Error('mutation schema/dispatch failed '+tool+'.'+action+':'+JSON.stringify(rpc.error));
  const envelope=rpc.result.structuredContent;
  if(negative){
   const reason=tool==='accounts'&&action!=='connect'?'STALE_ACCESS_REVISION':'FAKE_VENUE_REJECTED';
   if(envelope.status!=='failed'||envelope.reason_code!==reason||visits.length!==1)
    throw Error('fake venue business refusal not preserved '+tool+'.'+action);
  }else if(envelope.status!=='completed')throw Error('fake venue success not projected '+tool+'.'+action);
  const first=visits[0];
  const expectedPath=tool==='accounts'&&['pause','resume','set_limits'].includes(action)
    ?(action==='set_limits'?'/account-governance/limits':'/account-governance/pause'):'/dispatch';
  if(!first||first.path!==expectedPath)throw Error('wrong owner '+tool+'.'+action);
  if(expectedPath==='/dispatch'){
   const expectedType=tool==='accounts'?'connect_account':tool;
   if(first.request?.operation?.type!==expectedType)throw Error('mutation operation lost '+tool+'.'+action);
   if(tool!=='accounts'&&(first.request.operation.request?.action!==action||first.request.account!==args.account))
    throw Error('mutation action/account lost '+tool+'.'+action);
  }else if(expectedPath==='/account-governance/pause'){
   if(first.request?.explicit_pause!==(action==='pause')||first.request?.account!==args.account)
    throw Error('pause/resume action/account lost');
  }else if(first.request?.action!==action||first.request?.account!==args.account)
    throw Error('set_limits action/account lost');
  if(tool==='accounts'&&action==='connect'&&!negative){
   if(visits.length!==3||visits[1].path!=='/account-governance'||
     visits[2].path!=='/account-governance/enroll'||
     visits[2].request?.alias!==args.alias||visits[2].request?.credential_ref!==args.credential_ref)
    throw Error('connect did not prove central enrollment binding');
  }else if(visits.length!==1)throw Error('mutation dispatched repeatedly '+tool+'.'+action);
 }
}
console.log(`mcp_fake_venue_mutation_routes PASS ${fakeMutationActions.length} actions positive/negative 0 real exchange POST`);

// The governance endpoints are not /dispatch and have no AgentResponse wire
// envelope. Exercise their actual public MCP tools with malicious owner error
// payloads, including read-only list and mutating pause/limits.
for(const [label,args] of [
 ['pause',payloadFixtures.find(x=>x.tool==='accounts'&&x.action==='pause')!.positive],
 ['set_limits',payloadFixtures.find(x=>x.tool==='accounts'&&x.action==='set_limits')!.positive],
 ['list',{action:'list'}],
] as const){
 const poisoned=await mcpResponse('accounts',args,{status:'failed',
  reason_code:'Error: /vault/private/secret_governance_token',retryable:true,
  data:{credential:'secret_governance_token',raw_exception:'private'},
  warnings:['secret_governance_token'],next_action:'retry_secret_governance_token'});
 if(poisoned.status!==(label==='list'?'failed':'unknown')||poisoned.data!==null||
    poisoned.reason_code!==(label==='list'?'INVALID_GOVERNANCE_RESULT':'GOVERNANCE_MUTATION_RESULT_UNVERIFIED')||
    poisoned.retryable!==false||
    JSON.stringify(poisoned).includes('secret_governance_token')||
    JSON.stringify(poisoned).includes('/vault/private/'))
  throw Error('public accounts.'+label+' leaked a non-native owner failure');
 if(label!=='list'){
  const ordinary=await mcpResponse('accounts',args,{status:'failed',
   reason_code:'STALE_ACCESS_REVISION',retryable:false,
   data:{private:'secret_governance_token'}});
  if(ordinary.status!=='failed'||ordinary.reason_code!=='STALE_ACCESS_REVISION'||
     ordinary.data!==null||ordinary.retryable!==false)
   throw Error('public accounts.'+label+' lost a deterministic governance refusal');
 }
}
const pauseArgs=payloadFixtures.find(x=>x.tool==='accounts'&&x.action==='pause')!.positive;
const contradictoryGovernanceFailure=await mcpResponse('accounts',pauseArgs,
 {status:'FAILED',reason:'STALE_ACCESS_REVISION',reason_code:'PRIVATE_ACCESS_TOKEN_ABC123',
  data:{secret:'secret_governance_token'},retryable:true});
if(contradictoryGovernanceFailure.status!=='failed'||
 contradictoryGovernanceFailure.reason_code!=='STALE_ACCESS_REVISION'||
 contradictoryGovernanceFailure.data!==null||contradictoryGovernanceFailure.retryable!==false||
 JSON.stringify(contradictoryGovernanceFailure).includes('PRIVATE_ACCESS_TOKEN_ABC123'))
 throw Error('known governance reason lost precedence to forged uppercase secret code');
const unknownGovernanceFailure=await mcpResponse('accounts',pauseArgs,
 {status:'FAILED',reason:'PRIVATE_ACCESS_TOKEN_ABC123',retryable:true});
if(unknownGovernanceFailure.status!=='unknown'||unknownGovernanceFailure.retryable!==false||
 unknownGovernanceFailure.data!==null||
 JSON.stringify(unknownGovernanceFailure).includes('PRIVATE_ACCESS_TOKEN_ABC123'))
 throw Error('unrecognized owner code was trusted as a deterministic governance refusal');
for(const invalidGovernance of [
 {},
 {...fakeGovernanceBase,status:'CONFIGURED',accounts:[{private_token:'secret_governance_token'}]},
 {...fakeGovernanceBase,status:'CONFIGURED',private_token:'secret_governance_token'},
]){
 const observed=await mcpResponse('accounts',{action:'list'},invalidGovernance);
 if(observed.status!=='failed'||observed.reason_code!=='INVALID_GOVERNANCE_RESULT'||
    observed.retryable!==false||observed.data!==null||
    JSON.stringify(observed).includes('secret_governance_token'))
  throw Error('malformed governance GET became public account state or leaked owner details');
}
console.log('mcp_nonnative_governance_failure_scrub PASS');

const connectFixture=payloadFixtures.find(x=>x.tool==='accounts'&&x.action==='connect')!;
type NativeConnectRequest={request_id:string;operation:{alias:string;credential_ref:string;
 operation_id:string;request_digest:string}};
const nativeConnectProof=(sent:NativeConnectRequest)=>({schema:'okx.agent.response/v1',...nativeMetadata,
 request_id:sent.request_id,status:'completed',quality:'FRESH',warnings:[],
 result:{alias:sent.operation.alias,credential_ref:sent.operation.credential_ref,
  connect_operation_id:sent.operation.operation_id,
  configuration_digest:sent.operation.request_digest,
  account_key:{venue:'okx',environment:'demo',verified_uid:'a'.repeat(64)}}});
for(const [label,makeReply,expectedReason] of [
 ['empty',()=>({}),'INVALID_RUNTIME_RESULT_OUTCOME_UNKNOWN'],
 ['schemaless completed',()=>({status:'completed',result:{verified:true}}),'INVALID_RUNTIME_RESULT_OUTCOME_UNKNOWN'],
 ['contradictory native',sent=>({schema:'okx.agent.response/v1',...nativeMetadata,request_id:sent.request_id,
  status:'completed',result:{verified:true},failure:{code:'REJECTED',retryable:false}}),
  'INVALID_RUNTIME_RESULT_OUTCOME_UNKNOWN'],
 ['native wrong alias',sent=>{const proof=nativeConnectProof(sent);return {...proof,
  result:{...proof.result,alias:'other-alias'}};},'ACCOUNT_CONNECT_RESULT_UNVERIFIED'],
 ['native wrong digest',sent=>{const proof=nativeConnectProof(sent);return {...proof,
  result:{...proof.result,configuration_digest:'b'.repeat(64)}};},'ACCOUNT_CONNECT_RESULT_UNVERIFIED'],
 ['native wrong credential',sent=>{const proof=nativeConnectProof(sent);return {...proof,
  result:{...proof.result,credential_ref:'other-reference'}};},'ACCOUNT_CONNECT_RESULT_UNVERIFIED'],
 ['native wrong verified uid',sent=>{const proof=nativeConnectProof(sent);return {...proof,
  result:{...proof.result,account_key:{...proof.result.account_key,verified_uid:'invalid'}}};},
  'ACCOUNT_CONNECT_RESULT_UNVERIFIED'],
] as [string,(sent:NativeConnectRequest)=>unknown,string][]){
 const visits:string[]=[];
 const env:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(url:string,init:RequestInit)=>{
  const path=new URL(url).pathname;
  visits.push(path);
  if(path!=='/dispatch')throw Error('malformed account.connect reached central enrollment: '+path);
  const sent=JSON.parse(String(init.body)) as NativeConnectRequest;
  return Response.json(makeReply(sent));
 }})}};
 const rpc:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
  body:JSON.stringify({jsonrpc:'2.0',id:991,method:'tools/call',
   params:publicArgs('accounts',connectFixture.positive)})}),env,ctx)).json();
 const response=rpc.result?.structuredContent;
 if(visits.join(',')!=='/dispatch'||response?.status!=='unknown'||
    response?.reason_code!==expectedReason||response?.retryable!==false||
    response?.data!==null)
  throw Error(`malformed account.connect ${label} reached governance or claimed success`);
}
console.log('mcp_connect_malformed_native_no_enrollment PASS');
const attachArgs={...connectFixture.positive,enabled:false};
const attachedUid='a'.repeat(64),attachedKey='okx:demo:'+attachedUid;
const attachedAccount={id:attachArgs.alias,label:attachArgs.label??attachArgs.alias,
 account_key:attachedKey,uid_fingerprint:attachedUid,venue:'okx',environment:'demo',
 identity_verified:true,enabled:true,explicit_pause:false,policy_revision:3,
 limits:fakeGovernanceLimits,strategies:[]};
const configuredAccountState=(row:typeof attachedAccount,revision:number)=>({
 ...fakeGovernanceBase,revision,accounts:[row],status:'CONFIGURED',
 access:[{account:row.id,enabled:row.enabled,explicit_pause:row.explicit_pause,
  policy_revision:row.policy_revision}],readiness:{state:'not_evaluated',reason:null},
 last_admission:null,complete_all_account_census:'not_evaluated',
 available_for_new_risk_usdt:null
});
const validPauseRevision=pauseArgs.expected_revision+1;
const validPauseAccount={...attachedAccount,id:pauseArgs.account,label:pauseArgs.account,
 enabled:false,explicit_pause:true,policy_revision:validPauseRevision};
const validPauseReceipt=configuredAccountState(validPauseAccount,validPauseRevision);
const confirmedPause=await mcpResponse('accounts',pauseArgs,validPauseReceipt);
if(confirmedPause.status!=='completed'||confirmedPause.data.status!=='CONFIGURED'||
 confirmedPause.data.revision!==validPauseRevision)
 throw Error('real typed account-governance CONFIGURED receipt was rejected');
const secretStrategy={id:'strat_1',enabled:false,allocated_capital_usdt:'1',
 max_modelled_loss_usdt:'1',max_daily_realized_loss_usdt:null,max_drawdown_ratio:null};
for(const poisonedSuccess of [
 {...validPauseReceipt,private_token:'secret_governance_token'},
 {...validPauseReceipt,accounts:[{...validPauseAccount,private_token:'secret_governance_token'}]},
 {...validPauseReceipt,accounts:[{...validPauseAccount,strategies:[
  {...secretStrategy,private_token:'secret_governance_token'}]}]},
]){
 const outcome=await mcpResponse('accounts',pauseArgs,poisonedSuccess);
 if(outcome.status!=='unknown'||outcome.retryable!==false||
    outcome.reason_code!=='GOVERNANCE_MUTATION_RESULT_UNVERIFIED'||
    outcome.data!==null||JSON.stringify(outcome).includes('secret_governance_token'))
  throw Error('forged CONFIGURED receipt was promoted to account mutation success');
}
for(const reply of [
 {status:'completed',data:{ok:true}},
 {reason:'INVALID_REQUEST'},
 {status:'CONFIGURED',revision:validPauseRevision,accounts:[],private_token:'secret_governance_token'},
]){
 const result=await mcpResponse('accounts',pauseArgs,reply);
 if(result.status!=='unknown'||result.retryable!==false||
    result.reason_code!=='GOVERNANCE_MUTATION_RESULT_UNVERIFIED'||result.data!==null||
    JSON.stringify(result).includes('secret_governance_token'))
  throw Error('schemaless or corrupted account mutation reply claimed successful commit');
}
// Account reads are equally strict: a valid-looking policy cannot smuggle a
// secret through a nested strategy projection by adding an undeclared field.
for(const poisonedRead of [
 {...validPauseReceipt,accounts:[{...validPauseAccount,strategies:[
  {...secretStrategy,private_token:'secret_governance_token'}]}]},
 {...validPauseReceipt,accounts:[{...validPauseAccount,private_token:'secret_governance_token'}]},
]){
 const result=await mcpResponse('accounts',{action:'list'},poisonedRead);
 if(result.status!=='failed'||result.reason_code!=='INVALID_GOVERNANCE_RESULT'||
    result.retryable!==false||result.data!==null||
    JSON.stringify(result).includes('secret_governance_token'))
  throw Error('a nested strategy or account secret escaped read-only governance validation');
}
console.log('mcp_governance_configured_exact_receipt_scrub PASS');
const legitimateStatus=await mcpResponse('accounts',{action:'status',account:validPauseAccount.id},
 validPauseReceipt);
if(legitimateStatus.status!=='completed'||legitimateStatus.data?.account?.id!==validPauseAccount.id||
 legitimateStatus.data?.readiness?.state!=='not_evaluated')
 throw Error('valid read-only account.status lost its synthesized typed result');

// connect_account is native, but /account-governance/enroll is a second,
// independently owned mutation. Even a forged-looking CONNECTED receipt must
// not be accepted if its account/strategy or metadata has undeclared fields.
const guardedConnectArgs={...connectFixture.positive,limits:fakeGovernanceLimits,enabled:false};
const connectedAccount={id:guardedConnectArgs.alias,label:guardedConnectArgs.label??guardedConnectArgs.alias,
 venue:'okx',environment:'demo',uid_fingerprint:attachedUid,identity_verified:true,
 account_key:attachedKey,enabled:guardedConnectArgs.enabled,explicit_pause:false,
 policy_revision:1,limits:fakeGovernanceLimits,strategies:[]};
const connectedReceipt={status:'CONNECTED',account:connectedAccount,readiness:{state:'not_evaluated'}};
const connectEnrollmentProbe=async(response:unknown):Promise<{outcome:any;visits:string[]}>=>{
 const visits:string[]=[];
 const env:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(url:string,init:RequestInit)=>{
  const path=new URL(url).pathname;
  visits.push(path);
  if(path==='/dispatch'){
   const sent=JSON.parse(String(init.body)) as NativeConnectRequest;
   return Response.json(nativeConnectProof(sent));
  }
  if(path==='/account-governance')return Response.json({...fakeGovernanceBase,
   status:'CONFIGURED',access:[],readiness:{state:'not_evaluated',reason:null},
   last_admission:null,complete_all_account_census:'not_evaluated',
   available_for_new_risk_usdt:null});
  if(path==='/account-governance/enroll')return Response.json(response);
  throw Error('account.connect reached unexpected route '+path);
 }})}};
 const rpc:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
  body:JSON.stringify({jsonrpc:'2.0',id:994,method:'tools/call',
   params:publicArgs('accounts',guardedConnectArgs)})}),env,ctx)).json();
 if(rpc.error)throw Error('account.connect enrollment fixture was rejected: '+JSON.stringify(rpc.error));
 return {outcome:rpc.result?.structuredContent,visits};
};
const genuineConnected=await connectEnrollmentProbe(connectedReceipt);
if(genuineConnected.outcome?.status!=='completed'||
 genuineConnected.outcome.data?.account?.id!==guardedConnectArgs.alias||
 genuineConnected.visits.join(',')!==
 '/dispatch,/account-governance,/account-governance/enroll')
 throw Error('valid typed CONNECTED owner receipt was rejected');
for(const [label,forged] of [
 ['schemaless completed',{status:'completed',data:{ok:true}}],
 ['invalid request',{reason:'INVALID_REQUEST'}],
 ['extra root field',{...connectedReceipt,private_token:'secret_governance_token'}],
 ['extra account field',{...connectedReceipt,account:{...connectedAccount,
   private_token:'secret_governance_token'}}],
 ['extra account strategy field',{...connectedReceipt,account:{...connectedAccount,strategies:[
   {...secretStrategy,private_token:'secret_governance_token'}]}}],
 ['extra readiness field',{...connectedReceipt,readiness:{state:'not_evaluated',
   private_token:'secret_governance_token'}}],
 ['forged reattachment',{...connectedReceipt,reattached_existing:'secret_governance_token'}],
] as [string,unknown][]){
 const {outcome,visits}=await connectEnrollmentProbe(forged);
 if(visits.join(',')!=='/dispatch,/account-governance,/account-governance/enroll'||
    outcome?.status!=='unknown'||outcome.retryable!==false||
    outcome.reason_code!=='GOVERNANCE_MUTATION_RESULT_UNVERIFIED'||
    outcome.data!==null||JSON.stringify(outcome).includes('secret_governance_token'))
  throw Error('forged CONNECTED enrollment escaped fail-closed projection: '+label);
}
console.log('mcp_governance_connected_exact_receipt_scrub PASS');
for(const variation of ['requires_pause','already_disabled','wrong_identity','unsafe_enable','pause_refused']){
 const args={...attachArgs,enabled:variation==='unsafe_enable'};
 const account={...attachedAccount,...(variation==='already_disabled'?{enabled:false}:{})};
 if(variation==='wrong_identity'){
  account.uid_fingerprint='b'.repeat(64);
  account.account_key='okx:demo:'+account.uid_fingerprint;
 }
 const state=configuredAccountState(account,3);
 const afterPause=configuredAccountState({...account,explicit_pause:true,policy_revision:4},4);
 let paused=false;
 const visits:{path:string;request:any}[]=[];
 const fakeHandler=async(url:string,init?:RequestInit)=>{
  const path=new URL(url).pathname;
  const request=init?.body?JSON.parse(String(init.body)):null;
  visits.push({path,request});
  if(path==='/dispatch'){
   const op=request.operation;
   return Response.json({schema:'okx.agent.response/v1',...nativeMetadata,request_id:request.request_id,
    status:'completed',quality:'FRESH',warnings:[],result:{alias:op.alias,
     credential_ref:op.credential_ref,connect_operation_id:op.operation_id,
     configuration_digest:op.request_digest,
     account_key:{venue:'okx',environment:'demo',verified_uid:attachedUid}}});
  }
  if(path==='/account-governance')return Response.json(paused?afterPause:state);
  if(path==='/account-governance/pause'){
   if(request.account!==args.alias||request.expected_revision!==3||
      request.explicit_pause!==true||request.idempotency_key!==args.idempotency_key)
    throw Error('unsafe attached account CAS pause');
   if(variation==='pause_refused')return Response.json({status:'FAILED',reason:'STALE_ACCESS_REVISION'});
   paused=true;
   return Response.json(afterPause);
  }
  if(path==='/account-governance/enroll'&&variation==='unsafe_enable'){
   if(request.alias!==args.alias||request.enabled!==true)
    throw Error('unsafe enrollment replay request changed');
   // A new operation key cannot register a duplicate; the real DO owns
   // exact original-key replay and refuses any new enable grant.
   return Response.json({status:'FAILED',reason:'ACCOUNT_ALREADY_CONNECTED'});
  }
  throw Error('reattachment must not enroll or mutate an independent owner: '+path);
 };
 const fake:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:fakeHandler})}};
 const rpc:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
  body:JSON.stringify({jsonrpc:'2.0',id:913,method:'tools/call',
   params:publicArgs('accounts',args)})}),fake,ctx)).json();
 if(rpc.error||!rpc.result?.structuredContent)throw Error('verified reattach tool error '+JSON.stringify(rpc.error));
 const outcome=rpc.result.structuredContent;
 if(variation==='requires_pause'){
  if(outcome.status!=='completed'||outcome.data.reattached_existing!==true||
     outcome.data.configuration.accounts.length!==1||outcome.data.account.explicit_pause!==true||
     visits.map(v=>v.path).join(',')!==
      '/dispatch,/account-governance,/account-governance/pause')
   throw Error('existing verified account was not paused/reused exactly once');
 }else if(variation==='already_disabled'){
  if(outcome.status!=='completed'||outcome.data.reattached_existing!==true||
    visits.map(v=>v.path).join(',')!=='/dispatch,/account-governance')
   throw Error('already-disabled account created new central mutation');
 }else{
  const expected=variation==='wrong_identity'?'EXISTING_ACCOUNT_IDENTITY_MISMATCH':
    variation==='unsafe_enable'?'ACCOUNT_ALREADY_CONNECTED':'STALE_ACCESS_REVISION';
  const enrollmentVisits=visits.filter(v=>v.path==='/account-governance/enroll').length;
  if(outcome.reason_code!==expected||!['failed','rejected'].includes(outcome.status)||
    enrollmentVisits!==(variation==='unsafe_enable'?1:0))
   throw Error('reattach failure not fail-closed '+variation+': '+JSON.stringify(outcome));
 }
}
console.log('existing_verified_account_reattach_fail_closed PASS one account no venue POST');


const rawFailure=(code:string)=>({schema:'okx.agent.response/v1',...nativeMetadata,request_id:'native_fail_398',
 status:'rejected',generated_at:'2026-10-23T00:00:00Z',quality:'NOT_READY',result_schema:'okx.product/v1',
 result:null,failure:{code,message:code,retryable:false},warnings:[]});
const nativeNotFound=await mcpResponse('research',{action:'status',job_id:'missing_job_398'},
 rawFailure('JOB_NOT_FOUND'));
if(nativeNotFound.status!=='rejected'||nativeNotFound.reason_code!=='JOB_NOT_FOUND'||
 nativeNotFound.data!==null||nativeNotFound.retryable!==false||
 !nativeNotFound.request_id.startsWith('req_mcp_'))throw Error('native JOB_NOT_FOUND code lost');
console.log('native_failure_code_passthrough PASS');

// Research publishes exactly this colon-bearing rank limit by contract. Do
// not broaden the exception to arbitrary free-form error strings.
const nativeGlobalRankLimit=await mcpResponse('research',{action:'status',job_id:'missing_job_398'},
 rawFailure('GLOBAL_RANK_UNIVERSE_LIMIT:512'));
if(nativeGlobalRankLimit.status!=='rejected'||
 nativeGlobalRankLimit.reason_code!=='GLOBAL_RANK_UNIVERSE_LIMIT:512'||
 nativeGlobalRankLimit.data!==null||nativeGlobalRankLimit.retryable!==false)
 throw Error('bounded Research universe limit code must survive native projection');

const previewFixture=payloadFixtures.find(x=>x.tool==='trade'&&x.action==='preview')!;
const nativeNotional=await mcpResponse('trade',previewFixture.positive,
 rawFailure('ORDER_NOTIONAL_LIMIT'));
if(nativeNotional.status!=='rejected'||nativeNotional.reason_code!=='ORDER_NOTIONAL_LIMIT'||
 nativeNotional.data!==null)throw Error('native ORDER_NOTIONAL_LIMIT code lost');

const gridFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='grid')!;
const nativeQueued=await mcpResponse('research',gridFixture.positive,
 {schema:'okx.agent.response/v1',...nativeMetadata,request_id:'queued_native_398',status:'completed',quality:'FRESH',
  result:{id:'queued_job_398',state:'queued',progress:0},failure:null,warnings:[]});
if(nativeQueued.status!=='accepted'||nativeQueued.job_id!=='queued_job_398'||
 nativeQueued.data.state!=='queued')throw Error('DO wrapped queued job projected complete');
console.log('do_wrapped_queued_job_is_accepted PASS');

const proofFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid_proof')!;
const nativeProofQueued=await mcpResponse('research',proofFixture.positive,
 {schema:'okx.agent.response/v1',...nativeMetadata,request_id:'queued_grid_proof',status:'completed',quality:'FRESH',
  result:{id:'queued_grid_proof_job',state:'queued',progress:0},failure:null,warnings:[]});
if(nativeProofQueued.status!=='accepted'||nativeProofQueued.job_id!=='queued_grid_proof_job'||
 nativeProofQueued.data.state!=='queued')throw Error('Grid proof must project as a queued Research job');
console.log('graph_grid_proof_queued_projection PASS');

const costStressFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid_cost_stress')!;
const nativeStressQueued=await mcpResponse('research',costStressFixture.positive,
 {schema:'okx.agent.response/v1',...nativeMetadata,request_id:'queued_cost_stress_398',status:'completed',quality:'FRESH',
  result:{id:'queued_cost_stress_job_398',state:'queued',progress:0},failure:null,warnings:[]});
if(nativeStressQueued.status!=='accepted'||nativeStressQueued.job_id!=='queued_cost_stress_job_398'||
 nativeStressQueued.data.state!=='queued')throw Error('Research cost-stress must project as a queued async job');
console.log('graph_grid_cost_stress_queued_projection PASS');

const oosStressFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid_oos_cost_stress')!;
const nativeOosQueued=await mcpResponse('research',oosStressFixture.positive,
 {schema:'okx.agent.response/v1',...nativeMetadata,request_id:'queued_oos_cost_stress_398',status:'completed',quality:'FRESH',
  result:{id:'queued_oos_cost_stress_job_398',state:'queued',progress:0},failure:null,warnings:[]});
if(nativeOosQueued.status!=='accepted'||nativeOosQueued.job_id!=='queued_oos_cost_stress_job_398'||
 nativeOosQueued.data.state!=='queued')throw Error('Derived OOS cost-stress must project as a queued async job');
console.log('graph_grid_oos_cost_stress_queued_projection PASS');

const oosTemporalFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid_oos_temporal_attribution')!;
const nativeOosTemporalQueued=await mcpResponse('research',oosTemporalFixture.positive,
 {schema:'okx.agent.response/v1',...nativeMetadata,request_id:'queued_oos_temporal_403',status:'completed',quality:'FRESH',
  result:{id:'queued_oos_temporal_job_403',state:'queued',progress:0},failure:null,warnings:[]});
if(nativeOosTemporalQueued.status!=='accepted'||nativeOosTemporalQueued.job_id!=='queued_oos_temporal_job_403'||
 nativeOosTemporalQueued.data.state!=='queued')throw Error('Derived OOS temporal attribution must project as an asynchronous queued Research job');
console.log('graph_grid_oos_temporal_attribution_queued_projection PASS');

const multiOosFixture=payloadFixtures.find(x=>x.tool==='research'&&x.action==='graph_grid_oos_multi_period_robustness')!;
const nativeMultiOosQueued=await mcpResponse('research',multiOosFixture.positive,
 {schema:'okx.agent.response/v1',...nativeMetadata,request_id:'queued_oos_multi_404',status:'completed',quality:'FRESH',
  result:{id:'queued_oos_multi_job_404',state:'queued',progress:0},failure:null,warnings:[]});
if(nativeMultiOosQueued.status!=='accepted'||nativeMultiOosQueued.job_id!=='queued_oos_multi_job_404'||
 nativeMultiOosQueued.data.state!=='queued')throw Error('OOS multi-period robustness must project as an asynchronous queued Research job');
console.log('graph_grid_oos_multi_period_robustness_queued_projection PASS');

const nativePartial=await mcpResponse('market',payloadFixtures.find(x=>x.tool==='market')!.positive,
 {schema:'okx.agent.response/v1',...nativeMetadata,request_id:'partial_398',status:'completed',quality:'FRESH',
  result:{rows:[{instrument:'BTC-USDT-SWAP',quality:'partial',metrics:{returns:null}}]},failure:null,warnings:[]});
if(nativePartial.status!=='partial'||nativePartial.data.rows[0].quality!=='partial')
 throw Error('partial input row promoted to completed');
console.log('partial_coverage_not_fresh PASS');

const deliveredUnknown=await mcpResponse('trade',payloadFixtures.find(x=>x.tool==='trade'&&x.action==='execute')!.positive,
 {schema:'okx.direct-transport.result/v1',status:'FAILED',reason:'MUTATION_OUTCOME_UNKNOWN_RECONCILE_EXACT_INTENT',retryable:false});
if(deliveredUnknown.status!=='unknown'||deliveredUnknown.retryable!==false||
 deliveredUnknown.next_action!=='inspect_exact_intent')throw Error('UNKNOWN exchange outcome can be retried');
const deferredReadonly=await mcpResponse('research',
 {action:'retention',operation:{type:'inspect',job_id:'a'.repeat(64)}},
 {schema:'okx.direct-transport.result/v1',status:'FAILED',
  reason:'MARKET_SOURCE_RETRYABLE',scope:'research',retryable:true});
if(deferredReadonly.status!=='failed'||deferredReadonly.reason_code!=='MARKET_SOURCE_RETRYABLE'||
 deferredReadonly.data!==null||deferredReadonly.retryable!==true)
 throw Error('typed pre-delivery read-only transport defer lost finite retry classification');
const forgedUnknownRetry=await mcpResponse('trade',
 payloadFixtures.find(x=>x.tool==='trade'&&x.action==='execute')!.positive,
 {schema:'okx.direct-transport.result/v1',status:'UNKNOWN',
  reason:'MUTATION_OUTCOME_UNKNOWN_RECONCILE_EXACT_INTENT',retryable:true});
if(forgedUnknownRetry.status!=='unknown'||forgedUnknownRetry.retryable!==false||
 forgedUnknownRetry.data!==null)
 throw Error('typed outcome UNKNOWN must never grant financial resubmission');
const researchOutcomeUnknown=await mcpResponse('research',{action:'benchmark',idempotency_key:'research_benchmark_01'},
 {schema:'okx.direct-transport.result/v1',status:'UNKNOWN',reason:'RESEARCH_MUTATION_OUTCOME_UNKNOWN_CHECK_JOB',
  scope:'research',retryable:false,next_action:'inspect_research_job_or_idempotency_receipt'});
if(researchOutcomeUnknown.status!=='unknown'||researchOutcomeUnknown.retryable!==false||
 researchOutcomeUnknown.scope!=='research'||researchOutcomeUnknown.reason_code!=='RESEARCH_MUTATION_OUTCOME_UNKNOWN_CHECK_JOB'||
 researchOutcomeUnknown.next_action!=='inspect_research_job_or_idempotency_receipt'||
 researchOutcomeUnknown.next_action==='inspect_exact_intent')
 throw Error('Research outcome unknown incorrectly became a trade reconciliation or blind retry');
const deterministicUnknown=projectNativeResponse({status:'FAILED',reason:'UNKNOWN_ACCOUNT',retryable:false});
if(deterministicUnknown.status!=='failed'||deterministicUnknown.reason_code!=='UNKNOWN_ACCOUNT')
 throw Error('deterministic unknown reason incorrectly became uncertain POST');
console.log('transport_unknown_without_resubmit PASS');

const invalidNative=projectNativeResponse({schema:'okx.agent.response/v1',...nativeMetadata,status:'completed',result:{id:'bad'}});
if(invalidNative.status!=='failed'||invalidNative.reason_code!=='INVALID_NATIVE_ENVELOPE')
 throw Error('malformed native response must fail closed');

const healthyRuntime=await mcpResponse('diagnostics',{action:'runtime'},
 {schema:'okx.direct-transport.status/v1',status:'PASS',runtime_id:'windows-primary',
  runtime_profile:'engine',connected:true,session_fresh:true,connection_generation:73},'b'.repeat(40));
if(healthyRuntime.status!=='completed'||healthyRuntime.data.schema!=='okx.runtime-status/v1'||
 healthyRuntime.data.transport.session_fresh!==true||healthyRuntime.data.transport.connection_generation!==73||
 typeof healthyRuntime.data.tool_contract!=='string'||healthyRuntime.data.release_source_tree!=='b'.repeat(40))
 throw Error('runtime must expose exact deployment source tree without claiming installed Windows proof');
if(healthyRuntime.data.installation_verification.owner!=='WINDOWS_CONTROL'||
 healthyRuntime.data.installation_verification.worker_independent_proof!=='NOT_PERFORMED'||
 'release_attestation' in healthyRuntime.data)
 throw Error('authenticated WSS cannot imply independent installed-file proof');
console.log('native_control_owner_without_worker_gh_attestation PASS');
const offlineRuntime=await mcpResponse('diagnostics',{action:'runtime'},
 {schema:'okx.direct-transport.status/v1',status:'OFFLINE',runtime_id:'windows-primary',
  connected:false,session_fresh:false});
if(offlineRuntime.status!=='partial'||offlineRuntime.data.reason_code!=='RUNTIME_SESSION_NOT_FRESH'||
 offlineRuntime.data.transport.connected!==false||offlineRuntime.data.release_source_tree!==null)
 throw Error('offline session promoted to fresh or invented deployment source tree');
const corruptRuntime=await mcpResponse('diagnostics',{action:'runtime'},{status:'PASS'});
if(corruptRuntime.status!=='failed'||corruptRuntime.reason_code!=='INVALID_RUNTIME_STATUS')
 throw Error('malformed runtime observation accepted');
console.log('diagnostics_runtime_freshness_and_negative PASS');

const deploymentTree='a'.repeat(40);
for(const [transportStatus,connected,sessionFresh] of [
 ['PASS',true,true],['STALE',true,false],['OFFLINE',false,false]
] as const){
 const verifiedEdge=transportStatus==='PASS';
 const deploymentEnv:any={RELEASE_SOURCE_TREE:deploymentTree,RUNTIME:{idFromName:()=>0,get:()=>({
  fetch:async(url:string)=>{
   if(!url.includes('/status?probe=1&owner=research'))throw Error('deployment must observe Research transport');
   return Response.json({schema:'okx.direct-transport.status/v1',owner:'research',status:transportStatus,
    connected,session_fresh:sessionFresh,agent_pid:connected?31:null,
    agent_binary_sha256:connected?'b'.repeat(64):null,
    ...(connected?{runtime_profile:'research'}:{})});
  }
 })}};
 const response:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({
  jsonrpc:'2.0',id:96,method:'tools/call',params:{name:'diagnostics',arguments:{action:'explain',view:'research',reference:'deployment'}}
 })}),deploymentEnv,ctx)).json();
 const result=response.result.structuredContent, data=result.data;
 if(result.status!=='partial'||data.schema!=='okx.research.deployment-edge/v1'||
    data.edge.release_source_tree!==deploymentTree||data.edge.research_transport.connected!==connected||
    data.edge.research_transport.agent_reported_pid!==(connected?31:null)||
    data.edge.research_transport.agent_reported_binary_sha256!==(connected?'b'.repeat(64):null)||
    data.control.status!=='unavailable'||data.control.evidence!=='NOT_PERFORMED'||
    data.control.pid!==null||data.control.active_worker_sha256!==null||
    data.control.installed_worker_sha256!==null||data.control.process_generation!==null||
    data.control.reason_code!=='CONTROL_EVIDENCE_UNAVAILABLE'||
    data.verification.edge_authenticated_session!==(verifiedEdge?'PASS':'UNVERIFIED')||
    data.verification.control_process_proof!=='NOT_PERFORMED'||
    data.verification.first_unproven_stage!==(verifiedEdge?'CONTROL_PID_SHA_GENERATION':'EDGE_AUTHENTICATED_SESSION')||
    data.verification.next_action!==(verifiedEdge?'inspect_control_research_status':'inspect_research_connection'))
  throw Error('deployment must report Edge observation and unavailable CONTROL evidence');
}
// P0 independent CONTROL observation: only a fresh challenge bound to the
// same Research WSS generation/PID/SHA may change partial to completed.
for(const mode of ['bound','wrong_pid','wrong_sha','stale_generation','unavailable','malformed',
  'unverified','contradictory_reason','stale_observation','future_observation'] as const){
 const contacted:string[]=[];
 const status={schema:'okx.direct-transport.status/v1',owner:'research',status:'PASS',
  connected:true,session_fresh:true,runtime_profile:'research',connection_generation:88,
  agent_pid:32,agent_binary_sha256:'b'.repeat(64)};
 const attestation={schema:'okx.research.attestation/v1',status:mode==='unverified'?'UNVERIFIED':'PASS',
  reason_code:mode==='unverified'||mode==='contradictory_reason'?'CONTROL_ATTEST_OFFLINE':null,
  pid:mode==='wrong_pid'?99:32,
  active_worker_sha256:mode==='wrong_sha'?'c'.repeat(64):'b'.repeat(64),
  installed_worker_sha256:'b'.repeat(64),process_generation:7,
  research_connection_generation:mode==='stale_generation'?87:88,
  observed_at_ms:mode==='stale_observation'?Date.now()-CONTROL_ATTEST_DEADLINE_MS-10_000:
    mode==='future_observation'?Date.now()+10_000:Date.now()};
 const env:any={CONTROL_ATTEST_TOKEN_SHA256:'d'.repeat(64),RUNTIME:{idFromName:()=>0,get:()=>({
  fetch:async(url:string)=>{
   contacted.push(url);
   if(url.includes('/status?probe=1&owner=research'))return Response.json(status);
   if(url.includes('/attestation/research')){
    if(mode==='unavailable')throw Error('CONTROL readback offline');
    return Response.json(mode==='malformed'?{status:'PASS'}:attestation);
   }
   throw Error('CONTROL diagnostic attempted dispatch or finance');
  }
 })}};
 const reply:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({
  jsonrpc:'2.0',id:187,method:'tools/call',params:{name:'diagnostics',
   arguments:{action:'explain',view:'research',reference:'deployment'}}
 })}),env,ctx)).json();
 const result=reply.result.structuredContent;
 const verified=mode==='bound';
 if(result.status!==(verified?'completed':'partial')||
    result.data.verification.control_process_proof!==(verified?'PASS':'UNVERIFIED')||
    result.data.control.status!==(verified?'verified':'unavailable')||
    result.data.control.process_generation!==(verified?7:null)||
    result.data.control.pid!==(verified?32:null)||
    result.data.verification.first_unproven_stage!==(verified?null:'CONTROL_PID_SHA_GENERATION')||
    contacted.length!==2||!contacted[1].includes('/attestation/research')||
    (verified&&result.warnings.length!==0)||(!verified&&result.warnings.length===0))
   throw Error(`CONTROL ${mode}: cannot promote unbound PROCESS proof to PASS`);
}
console.log('diagnostics_research_control_process_attestation_bound_and_negative PASS');
// Two stopped native applications are a valid installation state: both
// read-only diagnostics must remain available and must not attempt a hidden
// dispatch, start, credential lookup, or fallback to the other owner.
{
 const observed:string[]=[];
 const env:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:async(url:string,init?:RequestInit)=>{
  observed.push(url);
  if(init?.method==='POST'||url.includes('/dispatch'))throw Error('status started a native owner');
  const research=url.includes('owner=research');
  return Response.json({schema:'okx.direct-transport.status/v1',owner:research?'research':'engine',
   status:'OFFLINE',connected:false,session_fresh:false});
 }})}};
 const read=async(args:unknown)=>{
  const response:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',body:JSON.stringify({
   jsonrpc:'2.0',id:142,method:'tools/call',params:{name:'diagnostics',arguments:args}
  })}),env,ctx)).json();
  if(response.error)throw Error('stopped owner diagnostic rejected');
  return response.result.structuredContent;
 };
 const engine=await read({action:'runtime'});
 const research=await read({action:'explain',view:'research',reference:'deployment'});
 if(engine.status!=='partial'||engine.data.transport.connected!==false||
    engine.data.transport.status!=='OFFLINE'||research.status!=='partial'||
    research.data.verification.edge_authenticated_session!=='UNVERIFIED'||
    research.data.verification.first_unproven_stage!=='EDGE_AUTHENTICATED_SESSION'||
    research.data.control.evidence!=='NOT_PERFORMED'||
    observed.length!==2||!observed[0].includes('/status?probe=1')||
    !observed[1].includes('/status?probe=1&owner=research'))
  throw Error('both native owners stopped: read-only diagnostic must be honest and side-effect free');
}
const deploymentRead={action:'explain',view:'research',reference:'deployment'};
const wrongOwner=await mcpResponse('diagnostics',deploymentRead,
 {schema:'okx.direct-transport.status/v1',owner:'engine',runtime_profile:'engine',
  status:'PASS',connected:true,session_fresh:true});
if(wrongOwner.reason_code!=='INVALID_RUNTIME_STATUS')
 throw Error('Engine transport cannot be used as Research deployment evidence');
const accountDeployment=await mcpResponse('diagnostics',{...deploymentRead,account:'scope-not-applicable'},
 {schema:'okx.direct-transport.status/v1',owner:'research',status:'OFFLINE',connected:false,session_fresh:false});
if(accountDeployment.reason_code!=='RESEARCH_OPERATION_FORBIDDEN')
 throw Error('Research deployment cannot select a trading account');
console.log('diagnostics_research_deployment_edge_only_readback PASS');
