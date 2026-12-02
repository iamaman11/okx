import {RuntimeSession} from "./runtime_session.js";
import {CAPTURED_GRAPH_RESPONSE_DEADLINE_MS,FRAME_SCHEMA,MAX_BODY_BYTES,RESPONSE_DEADLINE_MS} from "./shared.js";
import {EVALUATE_CAPTURED_GRAPH_SIGNAL,EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL,REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL} from "./execution_tools.js";
import {mcpApi} from "./mcp.js";
import {initial,account} from "./account_governance.test.js";
function check(v:boolean,label:string){if(!v)throw Error(label);}
const generation=4;
const attachment={runtimeId:"windows-primary",sessionId:"session_test_012345",generation,hello:true,
 runtimeProfile:"engine",connectedAtMs:Date.now(),lastPongAtMs:Date.now()};
// JSON is untrusted at the Durable Object boundary. Unknown and malformed
// request envelopes must fail before inspecting sockets or persisted finance.
{
 const guard=new RuntimeSession(Object.assign(Object.create(null) as DurableObjectState,{
  getWebSockets:()=>{throw Error("invalid dispatch queried native sockets");},
  storage:{get:()=>{throw Error("invalid dispatch queried governance");}}
 }),{} as any);
 for(const invalid of [null,true,[],{},
   {schema:"okx.agent.request/v1",request_id:42},
   {schema:"okx.agent.request/unknown",request_id:"bad_request"}]){
  const response=await guard.fetch(new Request("https://runtime.internal/dispatch",{
   method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify(invalid)
  }));
  const result=await response.json() as Record<string,unknown>;
  check(result.status==="FAILED"&&result.reason==="INVALID_REQUEST"&&result.retryable===false,
   "malformed DO dispatch is non-retryable and never consults finance or sockets");
 }
}
// A 42 Ki-character Cyrillic JSON frame fits the old UTF-16 length check but
// exceeds the native 64 KiB UTF-8 WSS limit. Reject it before parsing or
// dispatch, independent of whether the sender claims Engine or Research.
{
 const oversize=JSON.stringify({type:"ping",schema:FRAME_SCHEMA,nonce:"я".repeat(40_000)});
 check(oversize.length<MAX_BODY_BYTES&&new TextEncoder().encode(oversize).byteLength>MAX_BODY_BYTES,
  "negative Unicode frame must exceed UTF-8 limit without exceeding UTF-16 count");
 for(const profile of ["engine","research"]){
  let closedCode=0,closedReason="";
  const ws={close:(code:number,reason:string)=>{closedCode=code;closedReason=reason;},
   deserializeAttachment:()=>{throw Error("oversize frame reached session owner");}};
  const runtime=new RuntimeSession({getWebSockets:()=>{throw Error("oversize frame queried sockets");}} as any,{} as any);
  await runtime.webSocketMessage(Object.assign(Object.create(null) as WebSocket,ws),oversize);
  check(closedCode===1009&&closedReason==="frame too large",`${profile} Unicode oversize rejected`);
 }
 let binaryCode=0;
 await new RuntimeSession({} as any,{} as any).webSocketMessage({close:(code:number)=>{binaryCode=code;}} as WebSocket,new ArrayBuffer(5));
 check(binaryCode===1003,"binary native frame rejected independently of byte size");
}
async function fixture(mode:"before_ack"|"after_ack"|"complete"|"stale"|"ping_send_failure"|"request_send_failure"|"duplicate"|"paused_complete"){
 const map=new Map<string,unknown>([["account_access_v1",{...initial,revision:1,accounts:[mode==="paused_complete"?{...account,explicit_pause:true}:account]}]]);
 let owner:any;
 const ws={deserializeAttachment:()=>({...attachment}),serializeAttachment:()=>{},
  send:(text:string)=>{
   const frame=JSON.parse(text);
   if(mode==="ping_send_failure"||mode==="request_send_failure"&&frame.type==="request")throw Error("socket closed");
   if(frame.type==="ping")queueMicrotask(()=>owner.resolvePending(`pong:${frame.nonce}`,generation,{}));
   else if(frame.type==="request")queueMicrotask(()=>{
    if(mode==="before_ack"){void owner.webSocketClose(ws);return;}
    owner.resolvePending(`ack:${frame.request.request_id}`,generation,{});
    if(mode==="after_ack"){void owner.webSocketClose(ws);return;}
    if(mode==="stale"){
      owner.resolvePending(`response:${frame.request.request_id}`,generation-1,{status:"WRONG"});
      check(owner.pending.has(`${generation}:response:${frame.request.request_id}`),"old_generation_cannot_complete_new_request");
    }
    owner.resolvePending(`response:${frame.request.request_id}`,generation,{status:"completed"});
   });
  },close:()=>{}};
 const state={storage:{get:async(k:string)=>map.get(k)},getWebSockets:()=>[ws]};
 owner=new RuntimeSession(Object.assign(Object.create(null) as DurableObjectState,state),{} as any);
 const operation=(mode==="after_ack"||mode==="paused_complete")?{type:"trade",request:{action:"close",reference:"intent_test_012345"}}:{type:"portfolio",request:{action:"summary"}};
 const request={schema:"okx.agent.request/v1",request_id:"request_test_012345",operation};
 const running=owner.dispatch(request);
 if(mode==="duplicate")check((await owner.dispatch(request)).reason==="REQUEST_ALREADY_IN_FLIGHT","duplicate request rejected before async freshness");
 const result=await running;
 check(owner.pending.size===0&&owner.admissions.engine.inflight===0,"all stages settle and capacity is released");
 return result;
}
const before=await fixture("before_ack");
check(before.reason==="RUNTIME_OFFLINE","disconnect_before_ack_settles_all_promises");
const after=await fixture("after_ack");
check(after.reason==="MUTATION_OUTCOME_UNKNOWN_RECONCILE_EXACT_INTENT"&&after.retryable===false,
 "disconnect_after_acceptance_is_unknown");
check((await fixture("complete")).status==="completed","ACK and response complete once");
check((await fixture("stale")).status==="completed","fresh response completes after stale rejected");

check((await fixture("ping_send_failure")).reason==="RUNTIME_OFFLINE","synchronous ping failure settles pending");
check((await fixture("request_send_failure")).status==="FAILED","synchronous request failure settles both stages");

check((await fixture("duplicate")).status==="completed","duplicate request cannot clear original pending stages");

check((await fixture("paused_complete")).status==="completed","pause_allows_native_verified_close_delivery");

// Research retention reads (inspect/collect dry-run) are retryable transport
// failures. Pin/unpin and actual collection have no job/idempotency receipt:
// uncertain execution demands explicit catalog reconciliation, never replay.
// No Engine socket or financial identity is installed in this fixture.
const researchLossCases=[
 ...["backtest","grid","benchmark","cancel","record_decision"].map(action=>({
  label:action,request:{action,idempotency_key:"research_retry_receipt_001"},outcome:"job"})),
 ...["inspect","pin","unpin"].map(type=>({
  label:`retention_${type}`,request:{action:"retention",operation:{type,job_id:"a".repeat(64)}},
  outcome:type==="inspect"?"read":"catalog"})),
 {label:"retention_collect_default_dry_run",request:{action:"retention",
  operation:{type:"collect",limit:8}},outcome:"read"},
 {label:"retention_collect_explicit_dry_run",request:{action:"retention",
  operation:{type:"collect",limit:8,dry_run:true}},outcome:"read"},
 {label:"retention_collect_commit",request:{action:"retention",
  operation:{type:"collect",limit:8,dry_run:false}},outcome:"catalog"},
];
for(const {label,request,outcome} of researchLossCases){
 for(const acknowledged of [false,true]){
  const researchGeneration=41;
  const researchAttachment={...attachment,sessionMode:"research_only" as const,
    runtimeProfile:"research" as const,credentialOwner:"research" as const,
    generation:researchGeneration,sessionId:"research_ack_lost_41"};
  let owner:any;
  const sent:string[]=[];
  const ws={deserializeAttachment:()=>({...researchAttachment}),close:()=>{},
   send:(text:string)=>{
    const frame=JSON.parse(text);sent.push(frame.type);
    if(frame.type==="ping")queueMicrotask(()=>owner.resolvePending(`pong:${frame.nonce}`,researchGeneration,{}));
    if(frame.type==="request")queueMicrotask(()=>{
     if(acknowledged)owner.resolvePending(`ack:${frame.request.request_id}`,researchGeneration,{});
     void owner.webSocketClose(ws);
    });
   }};
  owner=new RuntimeSession({storage:{get:async()=>{throw Error("Research read financial governance");}},
    getWebSockets:()=>[ws]} as any,{} as any);
  const result:any=await owner.dispatch({schema:"okx.agent.request/v1",
    request_id:`research_${label}_${acknowledged}`,
    operation:{type:"research",request}});
  if(outcome==="read"){
   check(result.status==="FAILED"&&result.retryable===true&&
     result.reason==="RESEARCH_RUNTIME_OFFLINE"&&result.next_action===undefined,
     `Research ${label} lost ${acknowledged?"response":"ACK"} remains a read`);
  }else if(outcome==="catalog"){
   check(result.status==="UNKNOWN"&&result.retryable===false&&result.scope==="research"&&
     result.reason==="RESEARCH_RETENTION_OUTCOME_UNKNOWN_RECONCILE_CATALOG"&&
     result.next_action==="inspect_retention_or_collect_dry_run_before_retry",
     `Research ${label} lost ${acknowledged?"response":"ACK"} must reconcile catalog`);
  }else{
   check(result.status==="UNKNOWN"&&result.retryable===false&&result.scope==="research"&&
     result.reason==="RESEARCH_MUTATION_OUTCOME_UNKNOWN_CHECK_JOB"&&
     result.next_action==="inspect_research_job_or_idempotency_receipt",
     `Research ${label} lost ${acknowledged?"response":"ACK"} must reconcile job only`);
  }
  check(sent.includes("request")&&owner.admissions.research.inflight===0&&owner.pending.size===0,
    "Research interrupted request cleans generation and admission");
 }
}

// A lost Research session is not an Engine outage. Both close and error
// events must settle in-flight public reads with the Research-specific code;
// after a delivered durable job, the separate Research UNKNOWN result above
// still takes precedence. Neither event may dispatch to a financial owner.
for(const event of ["close","error"] as const){
 for(const stage of ["ping","before_ack","after_ack","ping_send","request_send"] as const){
  const researchGeneration=77;
  const researchAttachment={...attachment,sessionMode:"research_only" as const,
   runtimeProfile:"research" as const,credentialOwner:"research" as const,
   generation:researchGeneration,sessionId:"research_public_disconnected_77"};
  let owner:any;
  let requests=0;
  const ws={deserializeAttachment:()=>({...researchAttachment}),close:()=>{},send:(text:string)=>{
   const frame=JSON.parse(text);
   if(stage==="ping_send"&&frame.type==="ping")throw Error("closed socket");
   if(stage==="request_send"&&frame.type==="request"){
    requests++;
    throw Error("closed socket");
   }
   if(frame.type==="ping")queueMicrotask(()=>{
    if(stage==="ping")void (event==="close"?owner.webSocketClose(ws):owner.webSocketError(ws));
    else owner.resolvePending(`pong:${frame.nonce}`,researchGeneration,{});
   });
   if(frame.type==="request"){
    requests++;
    queueMicrotask(()=>{
     if(stage==="after_ack")owner.resolvePending(`ack:${frame.request.request_id}`,researchGeneration,{});
     void (event==="close"?owner.webSocketClose(ws):owner.webSocketError(ws));
    });
   }
  }};
  owner=new RuntimeSession({storage:{get:async()=>{throw Error("Research read governance");}},
   getWebSockets:()=>[ws]} as any,{} as any);
  const result:any=await owner.dispatch({schema:"okx.agent.request/v1",
   request_id:`research_public_${event}_${stage}`,target_owner:"research",
   operation:{type:"market_capabilities"}});
  check(result.status==="FAILED"&&result.reason==="RESEARCH_RUNTIME_OFFLINE"&&
    owner.admissions.research.inflight===0&&owner.pending.size===0,
   `${event} during ${stage}: Research read fails with owner-specific transport code`);
  check(requests===(stage==="ping"||stage==="ping_send"?0:1),
   "Research loss cannot replay a public request");
 }
}

// Actual MCP routing -> DO /dispatch -> native WSS frame, with no Engine
// socket, no venue access and no OAuth bypass in the production entrypoint.
// The simulated Research responder provides bounded public-only products.
{
 const researchGeneration=88;
 const researchAttachment={...attachment,sessionMode:"research_only" as const,
  runtimeProfile:"research" as const,credentialOwner:"research" as const,
  generation:researchGeneration,sessionId:"research_public_only_88"};
 const sent:any[]=[];
 const responseDeadlines:number[]=[];
 let owner:any;
 let connected=true;
 const capturedReads=[EVALUATE_CAPTURED_GRAPH_SIGNAL,EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL,REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL];
 const ws={deserializeAttachment:()=>({...researchAttachment}),close:()=>{},send:(text:string)=>{
  const frame=JSON.parse(text);
  if(frame.type==="ping")queueMicrotask(()=>owner.resolvePending(`pong:${frame.nonce}`,researchGeneration,{}));
  if(frame.type==="request"){
   sent.push(frame);
   queueMicrotask(()=>{
    const id=frame.request.request_id;
    owner.resolvePending(`ack:${id}`,researchGeneration,{});
    owner.resolvePending(`response:${id}`,researchGeneration,{
     schema:"okx.agent.response/v1",request_id:id,status:"completed",
     quality:capturedReads.includes(frame.request.operation.type)?'DEGRADED':'FRESH',warnings:[],
     generated_at:new Date().toISOString(),result_schema:'okx.product/v1',failure:null,
     result:['evaluate_graph_signal',...capturedReads].includes(frame.request.operation.type)
      ?{kind:'unknown',data:{reason:'insufficient_warmup'}}
      :{source:"independent-public-fixture",operation:frame.request.operation.type},
    });
   });
  }
 }};
 owner=new RuntimeSession({storage:{get:async()=>{throw Error("Research loaded financial governance");}},
  getWebSockets:()=>connected?[ws]:[]} as any,{} as any);
 const originalWait=owner.waitFor.bind(owner);
 owner.waitFor=(key:string,generation:number,timeout:number)=>{
  if(key.startsWith('response:'))responseDeadlines.push(timeout);
  return originalWait(key,generation,timeout);
 };
 const env:any={RUNTIME:{idFromName:()=>0,get:()=>({fetch:(url:string,init?:RequestInit)=>owner.fetch(new Request(url,init))})}};
 const cases:[string,any,string][]=[
  ["instruments",{asset:"BTC",settle_currency:"USDT"},"find_instruments"],
  ["snapshot",{instrument:"BTC-USDT-SWAP"},"market_overview"],
  ["microstructure",{instrument:"BTC-USDT-SWAP",size_contracts:"1"},"market_microstructure"],
  ["capabilities",{},"market_capabilities"],
 ];
 const call=async(action:string,values:any):Promise<any>=>{
  const response=await mcpApi.fetch(new Request("https://fixture/mcp",{method:"POST",
   body:JSON.stringify({jsonrpc:"2.0",id:88,method:"tools/call",
    params:{name:"market",arguments:{action,...values}}})}),env,{auth:{scope:["mcp:use"]}});
  const body:any=await response.json();
  check(!body.error,`public market.${action} must pass MCP schema: ${JSON.stringify(body.error)}`);
  return body.result.structuredContent;
 };
 for(const [action,values,type] of cases){
  const result=await call(action,values);
  check(result.status==="completed"&&result.data.source==="independent-public-fixture"&&
    result.data.operation===type,`market.${action} delivered through Research-only WSS`);
 }
 const graphSignalArgs={action:'evaluate_graph_signal',schema:'okx.research.graph-signal-input/v1',
  strategy_id:'causal-rising',strategy_version:'v1',instrument:'BTC-USDT-SWAP',
  timeframe_ms:60000,available_at_ms:120000,
  spec:{version:'okx.graph-signal/v1',graph:{version:'okx.market.composition/v1',
   steps:[{id:'above',op:'greater_than',input:'close',threshold:100}],result_steps:['above']},
   signal_step:'above',target_if_true:1,target_if_false:0,missing:'hold'},
  bars:[{time_ms:60000,open:100,high:101,low:99,close:100,volume:2}]};
 const signalResult:any=await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
  body:JSON.stringify({jsonrpc:'2.0',id:89,method:'tools/call',
   params:{name:'research',arguments:graphSignalArgs}})}),env,
  {auth:{scope:['mcp:use']}})).json();
 check(!signalResult.error&&signalResult.result?.structuredContent?.status==='partial'&&
  signalResult.result.structuredContent.data?.kind==='unknown'&&
  signalResult.result.structuredContent.quality?.state==='partial',
  'Research graph read crosses MCP -> DO -> Research-only WSS without Engine');
 check(sent[4]?.request?.operation?.type==='evaluate_graph_signal'&&
  !('action'in sent[4].request.operation.request)&&
  JSON.stringify(sent[4].request.operation.request)===JSON.stringify((({action,...rest})=>rest)(graphSignalArgs)),
  'Research graph DTO remains exact and has no action selector on native Edge');
 const capturedGraphRequest={schema:'okx.research.captured-graph-signal-request/v1',
  strategy_id:graphSignalArgs.strategy_id,strategy_version:graphSignalArgs.strategy_version,
  instrument:graphSignalArgs.instrument,timeframe_ms:graphSignalArgs.timeframe_ms,
  limit:1000,spec:graphSignalArgs.spec};
 const callCaptured=async(action:string,request:Record<string,unknown>)=>await(await mcpApi.fetch(new Request('https://fixture/mcp',{method:'POST',
  body:JSON.stringify({jsonrpc:'2.0',id:90,method:'tools/call',
   params:{name:'research',arguments:{action,...request}}})}),env,
  {auth:{scope:['mcp:use']}})).json() as any;
 const capturedResult=await callCaptured(EVALUATE_CAPTURED_GRAPH_SIGNAL,capturedGraphRequest);
 check(!capturedResult.error&&capturedResult.result?.structuredContent?.status==='partial'&&
  capturedResult.result.structuredContent.data?.kind==='unknown'&&
  sent[5]?.request.operation.type===EVALUATE_CAPTURED_GRAPH_SIGNAL&&
  JSON.stringify(sent[5].request.operation.request)===JSON.stringify(capturedGraphRequest),
  'captured graph crosses MCP -> DO -> Research-only WSS with exact typed read request');
 const namedCapture={...capturedGraphRequest,schema:'okx.research.captured-named-graph-signal-request/v1',
  spec:{graph:{nodes:[{type:'step',...graphSignalArgs.spec.graph.steps[0]}],result_steps:['above']},
   signal_step:'above',target_if_true:1,target_if_false:0,missing:'hold'},
  snapshot:{definitions:[],content_sha256:'sha256:4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945'}};
 const namedReplay={schema:'okx.research.captured-named-graph-signal-replay-request/v1',
  artifact_id:'sha256:'+'1'.repeat(64)};
 const namedReads=[[EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL,namedCapture],
  [REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL,namedReplay]] as const;
 for(const [type,request] of namedReads){
  const result=await callCaptured(type,request);
  const dispatched=sent.at(-1)?.request.operation;
  check(!result.error&&result.result?.structuredContent?.status==='partial'&&
   result.result.structuredContent.data?.kind==='unknown'&&dispatched?.type===type&&
   JSON.stringify(dispatched.request)===JSON.stringify(request),
   'Named capture and replay cross the authenticated Research-only DO/WebSocket');
  for(const injection of [{operator_governance:{}},{operator_signature:'forbidden'},{bars:graphSignalArgs.bars}]){
   const invalid:any=await owner.dispatch({schema:'okx.agent.request/v1',
    request_id:'forbidden_named_graph_injected_field',target_owner:'research',
    operation:{type,request:{...request,...injection}}});
   check(invalid.status==='FAILED'&&invalid.reason==='INVALID_REQUEST',
    'Named graph closed request validation also applies at the DO');
  }
 }
 check(responseDeadlines.slice(0,5).every(ms=>ms===RESPONSE_DEADLINE_MS)&&
  responseDeadlines.slice(5).every(ms=>ms===CAPTURED_GRAPH_RESPONSE_DEADLINE_MS)&&responseDeadlines.length===8,
  'captured graph receives the bounded native Work response budget without changing existing reads');
 check(sent.length===8&&sent.every(f=>f.type==="request"&&
   !('operator_governance' in f)&&!('target_owner' in f.request)&&
   !('account' in f.request)&&Object.keys(f.request).sort().join(",")==="operation,request_id,schema"),
  "all eight native frames omit Engine credentials, account and owner metadata");
 check(sent.slice(0,4).map(f=>f.request.operation.type).join(",")===cases.map(c=>c[2]).join(","),
  "four market operations have exact public Research route order");
 // Defend the DO even when a caller bypasses the public MCP schema. No
 // financial account selector or forged owner hint may reach Research WSS.
 for(const type of [...cases.map(c=>c[2]),'evaluate_graph_signal',...capturedReads]){
  const operation={type};
  for(const invalid of [
   {target_owner:"engine"},
   {target_owner:"research",account:"finance_account"},
  ]){
   const result:any=await owner.dispatch({schema:"okx.agent.request/v1",
    request_id:`forbidden_${type}_${"account" in invalid?"account":"engine"}`,
    ...invalid,operation});
   check(result.status==="FAILED"&&result.reason===
    ("account" in invalid?"RESEARCH_OPERATION_FORBIDDEN":"RESEARCH_OWNER_REQUIRED"),
    `${type}: account and forged Engine owner are forbidden at DO boundary`);
  }
 }
 const nestedFinance:any=await owner.dispatch({schema:'okx.agent.request/v1',
  request_id:'forbidden_graph_nested_account',target_owner:'research',
  operation:{type:'evaluate_graph_signal',request:{...graphSignalArgs,account:'finance_account'}}});
 check(nestedFinance.status==='FAILED'&&nestedFinance.reason==='RESEARCH_OPERATION_FORBIDDEN',
  'nested account in graph signal cannot reach Research native socket');
 for(const injected of [{available_at_ms:120000},{bars:graphSignalArgs.bars},
  {action:'record_decision'},{account:'finance_account'},{operator_governance:{}}]){
  const invalid:any=await owner.dispatch({schema:'okx.agent.request/v1',
   request_id:'forbidden_captured_graph_injected_field',target_owner:'research',
   operation:{type:EVALUATE_CAPTURED_GRAPH_SIGNAL,request:{...capturedGraphRequest,...injected}}});
  check(invalid.status==='FAILED'&&['INVALID_REQUEST','RESEARCH_OPERATION_FORBIDDEN'].includes(invalid.reason),
   'forged captured graph fields cannot pass typed DO admission');
 }
 check(sent.length===8,"forged owner/account selection cannot reach WSS");
 const researchStatus:any=await(await owner.fetch(new Request("https://runtime.internal/status?probe=1&owner=research"))).json();
 const engineStatus:any=await(await owner.fetch(new Request("https://runtime.internal/status?probe=1"))).json();
 check(researchStatus.status==="PASS"&&researchStatus.owner==="research"&&
  engineStatus.status==="OFFLINE"&&engineStatus.connected===false,
  "public Research works while the Engine remains stopped");
 connected=false;
 for(const [action,values] of cases){
  const result=await call(action,values);
  check(result.status==="failed"&&result.reason_code==="RESEARCH_RUNTIME_OFFLINE"&&
   result.retryable===true,`market.${action} offline must fail closed without Engine fallback`);
 }
 for(const [type,request] of [[EVALUATE_CAPTURED_GRAPH_SIGNAL,capturedGraphRequest],...namedReads] as const){
  const offlineCapture=(await callCaptured(type,request)).result?.structuredContent;
  check(offlineCapture?.status==='failed'&&offlineCapture.reason_code==='RESEARCH_RUNTIME_OFFLINE'&&
   offlineCapture.scope==='research'&&offlineCapture.data===null,
   'captured graph fails closed when the Research socket is offline');
 }
 check(sent.length===8,"offline public calls must not dispatch to a stale Research socket");
}

// Windows CONTROL is the sole owner of native binary installation evidence.
// Runtime status reports authenticated liveness, not independent file proof.
const now=Date.now();
let online=true;
const socket:any={...attachment,agentPid:5551,agentBinarySha256:'b'.repeat(64),
 agentIncarnation:'ctl_'+'1'.repeat(32),installationId:'okx-clean-398-20261023',
 connectedAtMs:now-10000,lastPongAtMs:now};
const owner=new RuntimeSession({
 storage:{get:async()=>null},
 getWebSockets:()=>online?[{deserializeAttachment:()=>socket}]:[],
} as any,{} as any);
const ready:any=await(await owner.fetch(new Request('https://runtime.internal/status'))).json();
check(ready.status==='PASS'&&ready.agent_pid===5551&&ready.agent_incarnation===socket.agentIncarnation,
 'transport returns Agent-reported identity without claiming CONTROL proof');
socket.generation=5;
socket.connectedAtMs=now-5000;
const reconnected:any=await(await owner.fetch(new Request('https://runtime.internal/status'))).json();
check(reconnected.status==='PASS'&&reconnected.connection_generation===5,
 'same child WSS reconnect has no GitHub REST dependency');
online=false;
const offline:any=await(await owner.fetch(new Request('https://runtime.internal/status'))).json();
check(offline.status==='OFFLINE'&&offline.connected===false,
 'offline transport stays offline independently of native installation');
console.log('runtime_native_owner_and_wss_separation PASS');

// The bearer-authenticated scope is a namespace claim, not key attestation.
{
 let stored:any={runtimeId:"windows-primary",sessionId:"session_research_0123",generation:9,hello:false,credentialOwner:"research",connectedAtMs:Date.now()};
 let closed=""; const sent:any[]=[]; let instance:any;
 const ws:any={deserializeAttachment:()=>({...stored}),serializeAttachment:(v:any)=>{stored=v;},close:(_:number,why:string)=>{closed=why;},send:(text:string)=>{
   const frame=JSON.parse(text);sent.push(frame);
   if(frame.type==="ping")queueMicrotask(()=>instance.resolvePending(`pong:${frame.nonce}`,9,{}));
   if(frame.type==="request")queueMicrotask(()=>{instance.resolvePending(`ack:${frame.request.request_id}`,9,{});instance.resolvePending(`response:${frame.request.request_id}`,9,{status:"completed"});});
 }};
 instance=new RuntimeSession({storage:{get:async()=>undefined},getWebSockets:()=>[ws]} as any,{} as any);
 const hello:any={type:"hello_research",schema:FRAME_SCHEMA,runtime_id:"windows-primary",connection_id:"native_0123456789abcdef0123456789abcdef",runtime_profile:"research",host_scope:"a".repeat(64),contract:"okx.product/v1",agent_pid:12,agent_binary_sha256:"b".repeat(64),agent_incarnation:"ctl_"+"c".repeat(32)};
 await instance.webSocketMessage(ws,JSON.stringify({...hello,installation_id:"fake_install"}));
 check(closed==="invalid research hello"&&!stored.hello,"mixed finance claim rejected");
 closed="";await instance.webSocketMessage(ws,JSON.stringify({...hello,host_scope:"BAD"}));
 check(closed==="invalid research hello"&&!stored.hello,"invalid scope rejected");
 closed="";await instance.webSocketMessage(ws,JSON.stringify({...hello,connection_id:""}));
 check(closed==="invalid research hello"&&!stored.hello,"invalid connection id rejected");
 closed="";await instance.webSocketMessage(ws,JSON.stringify(hello));
 check(stored.hello&&stored.sessionMode==="research_only"&&!stored.installationId,"research namespace only");
 check(sent.some(f=>f.type==="hello_ack")&&!sent.some(f=>f.type==="policy_snapshot"),"no policy");
 instance.state.storage.get=async()=>{throw new Error("research must not read governance");};
 const req=(operation:any,target_owner?:string)=>({schema:"okx.agent.request/v1",request_id:"request_research_012345",...(target_owner?{target_owner}:{}),operation});
 check((await instance.dispatch(req({type:"trade",request:{action:"status"}},"research"))).reason==="RESEARCH_OPERATION_FORBIDDEN","trade status denied");
 check((await instance.dispatch(req({type:"portfolio",request:{action:"summary"}},"research"))).reason==="RESEARCH_OPERATION_FORBIDDEN","portfolio denied");
 check((await instance.dispatch(req({type:"diagnostics",request:{view:"finance"}},"research"))).reason==="RESEARCH_OPERATION_FORBIDDEN","finance diagnostics denied");
 check((await instance.dispatch(req({type:"research",request:{action:"capabilities"}}))).status==="completed","research reaches session");
 for(const request of [
  ...["backtest","grid","cancel","record_decision"].map(action=>({action})),
  {action:"retention",operation:{type:"inspect",job_id:"a".repeat(64)}},
  {action:"retention",operation:{type:"collect",limit:8,dry_run:true}},
  {action:"retention",operation:{type:"collect",limit:8,dry_run:false}},
 ]){
   check((await instance.dispatch(req({type:"research",request}))).status==="completed",
    `Research ${request.action} reaches research session without finance`);
 }
 check(sent.filter(f=>f.type==="request").length===8,"all research requests delivered");
 check(sent.filter(f=>f.type==="request").every(f=>!("operator_governance" in f)),"no governance delivered");
 await instance.webSocketMessage(ws,JSON.stringify({type:"ping",schema:FRAME_SCHEMA,session_id:stored.sessionId,connection_generation:8,nonce:"stale"}));
 check(closed==="stale generation","stale generation denied");
}

// Distinct owner sockets coexist. Research reconnect must not revoke the
// financial lane; owner-directed reads never silently fall back to Engine.
{
 const finance={...attachment,sessionMode:"finance" as const,generation:15,sessionId:"finance_15"};
 const research={...attachment,sessionMode:"research_only" as const,runtimeProfile:"research" as const,credentialOwner:"research" as const,generation:16,sessionId:"research_16"};
 const sent:{owner:string;frame:any}[]=[];
 let owner:any;
 let financeClosed="",researchClosed="";
 const mk=(ownerName:string,initial:any)=>{
   let stored={...initial};
   return {
     deserializeAttachment:()=>({...stored}),
     serializeAttachment:(value:any)=>{stored=value;},
     close:(_:number,why:string)=>{if(ownerName==="finance")financeClosed=why;else researchClosed=why;},
     send:(message:string)=>{
       const frame=JSON.parse(message);sent.push({owner:ownerName,frame});
       if(frame.type==="ping")queueMicrotask(()=>owner.resolvePending(`pong:${frame.nonce}`,stored.generation,{}));
       if(frame.type==="request")queueMicrotask(()=>{
         owner.resolvePending(`ack:${frame.request.request_id}`,stored.generation,{});
         owner.resolvePending(`response:${frame.request.request_id}`,stored.generation,{status:"completed",owner:ownerName});
       });
     },
   };
 };
 const financeWs=mk("finance",finance);
 const researchWs=mk("research",research);
 let sockets:any[]=[financeWs,researchWs];
 const state={storage:{get:async(k:string)=>k==="account_access_v1"?{...initial,revision:1,accounts:[account]}:undefined},getWebSockets:()=>sockets};
 const ownerEnv:any={};
 owner=new RuntimeSession(state as DurableObjectState,ownerEnv);
 const req=(id:string,target_owner:string,operation:any)=>({schema:"okx.agent.request/v1",request_id:id,target_owner,operation});
 check((await owner.dispatch(req("direct_research_1","research",{type:"research",request:{action:"capabilities"}}))).owner==="research",
   "direct Research routed only to research owner");
 check((await owner.dispatch(req("direct_finance_1","engine",{type:"portfolio",request:{action:"summary"}}))).owner==="finance",
   "Engine financial reads stay on finance owner");
 check(sent.filter(s=>s.frame.type==="request").map(s=>s.owner).join(",")==="research,finance",
   "distinct owner routes share DO without accidental cross-delivery");
 // Edge's target_owner is an internal routing decision. Native Rust uses
 // #[serde(deny_unknown_fields)] AgentRequest, so even a correctly routed
 // frame fails parsing if the routing hint crosses the WSS boundary.
 const nativeRequestKeys=["schema","request_id","operation"];
 const nativeRequests=()=>sent.filter(s=>s.frame.type==="request");
 check(nativeRequests().every(s=>JSON.stringify(Object.keys(s.frame.request).sort())===JSON.stringify([...nativeRequestKeys].sort())),
   "Research and Engine native AgentRequest contain only Rust contract fields");
 check(nativeRequests()[0].frame.request.operation.type==="research"&&
       nativeRequests()[1].frame.request.operation.type==="portfolio",
   "removing routing metadata preserves each native operation unchanged");

 // A valid Research hello replaces only the Research generation.
 const nextResearch=mk("research",{runtimeId:"windows-primary",sessionId:"research_17",generation:17,hello:false,credentialOwner:"research",connectedAtMs:Date.now()});
 sockets.push(nextResearch);
 const hello={type:"hello_research",schema:FRAME_SCHEMA,runtime_id:"windows-primary",connection_id:"native_0123456789abcdef0123456789abcdef",runtime_profile:"research",host_scope:"a".repeat(64),contract:"okx.product/v1",agent_pid:12,agent_binary_sha256:"b".repeat(64),agent_incarnation:"ctl_"+"c".repeat(32)};
 await owner.webSocketMessage(nextResearch,JSON.stringify(hello));
 check(researchClosed==="owner new generation"&&!financeClosed,"Research reconnect leaves Engine running");
 sockets=[financeWs,nextResearch];
 check((await owner.dispatch(req("direct_research_2","research",{type:"research",request:{action:"capabilities"}}))).owner==="research",
   "Research reconnect continues serving independently");

 // Reconnecting the financial owner must not close Research either.
 researchClosed="";
 const nextFinance=mk("finance",{runtimeId:"windows-primary",sessionId:"finance_18",generation:18,hello:false,connectedAtMs:Date.now()});
 sockets.push(nextFinance);
 await owner.webSocketMessage(nextFinance,JSON.stringify({type:"hello",schema:FRAME_SCHEMA,runtime_id:"windows-primary",connection_id:"native_0123456789abcdef0123456789abcdef",runtime_profile:"engine",contract:"okx.product/v1",installation_id:initial.installation_id,agent_pid:13,agent_binary_sha256:"b".repeat(64),agent_incarnation:"ctl_"+"d".repeat(32)}));
 check(financeClosed==="owner new generation"&&!researchClosed,"Engine reconnect leaves Research alive");
 const researchWithFinanceHello=mk("research",{runtimeId:"windows-primary",sessionId:"research_invalid",generation:19,hello:false,credentialOwner:"research",connectedAtMs:Date.now()});
 let invalidClosed="";
 researchWithFinanceHello.close=(_:number,why:string)=>{invalidClosed=why;};
 const invalidFinanceHello={type:"hello",schema:FRAME_SCHEMA,runtime_id:"windows-primary",connection_id:"native_0123456789abcdef0123456789abcdef",runtime_profile:"engine",contract:"okx.product/v1",installation_id:initial.installation_id,agent_pid:14,agent_binary_sha256:"b".repeat(64),agent_incarnation:"ctl_"+"e".repeat(32)};
 financeClosed="";
 await owner.webSocketMessage(researchWithFinanceHello,JSON.stringify(invalidFinanceHello));
 check(invalidClosed==="installation or contract mismatch"&&!financeClosed&&!researchClosed,
   "Research credential cannot replace finance session");
 sockets=[nextFinance,nextResearch];
 check((await owner.dispatch(req("direct_research_4","research",{type:"research",request:{action:"capabilities"}}))).owner==="research",
   "Research survives Engine reconnect");

 // With only Engine present, explicitly owner-scoped Research must fail closed.
 sockets=[financeWs];
 check((await owner.dispatch(req("direct_research_3","research",{type:"research",request:{action:"capabilities"}}))).reason==="RESEARCH_RUNTIME_OFFLINE",
   "Research offline must never route through Agent");
 check((await owner.dispatch(req("direct_finance_2","engine",{type:"portfolio",request:{action:"summary"}}))).owner==="finance",
   "Research loss cannot disable Engine reads");
 check((await owner.dispatch(req("direct_finance_3","research",{type:"trade",request:{action:"status"}}))).reason==="RESEARCH_OPERATION_FORBIDDEN",
   "finance operations cannot target Research even if offline");
 check((await owner.dispatch(req("direct_finance_4","unknown",{type:"portfolio",request:{action:"summary"}}))).reason==="INVALID_OWNER",
   "unknown owner cannot route to any session");
 sockets=[nextResearch];
 check((await owner.dispatch(req("direct_finance_5","engine",{type:"portfolio",request:{action:"summary"}}))).reason==="RUNTIME_OFFLINE",
   "Engine does not fall back to Research if its own lane is offline");

 // Legacy Engine-authenticated research_only sessions do not represent an
 // independent Research owner, even when they are the latest socket.
 const legacyResearch=mk("legacy",{...attachment,sessionMode:"research_only",runtimeProfile:"engine",credentialOwner:"engine",generation:20,sessionId:"legacy_research_20"});
 let legacyClosed="";
 legacyResearch.close=(_:number,why:string)=>{legacyClosed=why;};
 sockets=[financeWs,legacyResearch];
 check((await owner.dispatch(req("direct_research_6","research",{type:"research",request:{action:"capabilities"}}))).reason==="RESEARCH_RUNTIME_OFFLINE",
   "Engine bearer research_only never masquerades as independent Research");
 sockets=[legacyResearch];
 const legacyRequest={schema:"okx.agent.request/v1",request_id:"legacy_research_21",operation:{type:"research",request:{action:"capabilities"}}};
 check((await owner.dispatch(legacyRequest)).reason==="RESEARCH_RUNTIME_OFFLINE",
   "unmarked Research never falls back to legacy Engine sessions");
 const nextIndependent=mk("research",{runtimeId:"windows-primary",sessionId:"research_22",generation:22,hello:false,credentialOwner:"research",connectedAtMs:Date.now()});
 sockets.push(nextIndependent);
 await owner.webSocketMessage(nextIndependent,JSON.stringify(hello));
 check(!legacyClosed,"new independent Research hello does not evict legacy Engine-owned research_only");
 check((await owner.dispatch(req("direct_research_7","research",{type:"research",request:{action:"capabilities"}}))).owner==="research",
   "explicit Research route chooses separately credentialed Research, not legacy");

 // Separation holds even with no Research credential configured.
 sockets=[financeWs,legacyResearch];
 const unmarked=(id:string,operation:any,account?:string)=>({schema:"okx.agent.request/v1",request_id:id,
   ...(account?{account}:{}),operation});
 const countSent=()=>sent.filter(s=>s.frame.type==="request").length;
 const sentBeforeOffline=countSent();
 check((await owner.dispatch(unmarked("configured_research_offline",{type:"research",request:{action:"capabilities"}}))).reason==="RESEARCH_RUNTIME_OFFLINE",
   "configured Research outage never silently falls back to Engine or legacy Engine-bearer Research");
 check((await owner.dispatch(unmarked("configured_market_offline",{type:"market_capabilities"}))).reason==="RESEARCH_RUNTIME_OFFLINE",
   "configured Market read is independent from financial Engine liveness");
 check((await owner.dispatch(unmarked("configured_scenario_offline",{type:"portfolio_scenario",request:{equity_usd:"100",positions:[],correlations:[]}}))).reason==="RESEARCH_RUNTIME_OFFLINE",
   "virtual portfolio scenario cannot fall back to finance when Research is offline");
 check(countSent()===sentBeforeOffline,"configured Research outage sends no data to finance or legacy socket");
 check((await owner.dispatch(unmarked("configured_finance_online",{type:"portfolio",request:{action:"summary"}}))).owner==="finance",
   "financial reads continue when configured Research is offline");
 check((await owner.dispatch(req("configured_forced_engine","engine",{type:"research",request:{action:"capabilities"}}))).reason==="RESEARCH_OWNER_REQUIRED",
   "explicit Engine override cannot bypass configured Research ownership");
 check((await owner.dispatch(req("configured_finance_direct","engine",{type:"portfolio",request:{action:"summary"}}))).owner==="finance",
   "explicit Engine finance route remains permitted after Research owner cutover");
 check(nativeRequests().every(s=>!("target_owner" in s.frame.request)),
   "configured and legacy Engine paths also strip owner hint from native frames");
 sockets=[financeWs,nextResearch];
 check((await owner.dispatch(unmarked("configured_research_online",{type:"research",request:{action:"capabilities"}}))).owner==="research",
   "configured unmarked Research reaches independent owner while finance is online");
 check((await owner.dispatch(unmarked("configured_diagnostics_online",{type:"diagnostics",request:{view:"research"}}))).owner==="research",
   "Research diagnostics do not silently use Engine");
 check((await owner.dispatch(unmarked("configured_scenario_online",{type:"portfolio_scenario",request:{equity_usd:"100",positions:[],correlations:[]}}))).owner==="research",
   "pure virtual portfolio scenario uses independent Research without finance credentials");
 check(nativeRequests().every(s=>!("target_owner" in s.frame.request)) &&
       nativeRequests().filter(s=>s.owner==="research").every(s=>!("account" in s.frame.request)&&!("operator_governance" in s.frame)),
   "Research native frames expose neither routing hints, finance accounts nor governance");
 const sentBeforeForged=countSent();
 check((await owner.dispatch(unmarked("configured_nested_account",{type:"market",request:{action:"screen",account:"finance_account"}}))).reason==="RESEARCH_OPERATION_FORBIDDEN",
   "nested finance account in Research operation fails closed instead of being reclassified as Engine");
 check((await owner.dispatch(unmarked("configured_top_account",{type:"research",request:{action:"capabilities"}},"finance_account"))).reason==="RESEARCH_OPERATION_FORBIDDEN",
   "top-level finance account in Research operation fails closed before socket delivery");
 check(countSent()===sentBeforeForged,"forged account selector never reaches either owner");
 // Research cancellation needs priority even while ordinary job admissions
 // saturate; protecting it must never make an Engine command cross owners.
 owner.admissions.research.normalInflight=10;
 const cancelBefore=countSent();
 check((await owner.dispatch(unmarked("research_priority_cancel",{type:"research",request:{action:"cancel",job_id:"a".repeat(64)}}))).owner==="research",
   "Research cancellation remains deliverable above normal Research saturation");
 check(countSent()===cancelBefore+1&&nativeRequests().at(-1)?.owner==="research",
   "priority cancellation cannot route through financial Engine");
 owner.admissions.research.normalInflight=0;
}
