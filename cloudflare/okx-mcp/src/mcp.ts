import {EVALUATE_CAPTURED_GRAPH_SIGNAL,EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL,REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL,PUBLIC_TOOLS,SUPPORTED_CANDLE_TIMEFRAMES_MS,isScopedResearchAction,invalidToolDiagnostic,isExecutionMutation,validTool,type InvalidToolDiagnostic} from './execution_tools.js';
import {isGovernanceReason} from './account_governance_reasons.js';
import {validAccount,validGovernance,type Account} from './account_governance.js';
import {CAPTURED_GRAPH_NATIVE_WORK_MS,CONTROL_ATTEST_DEADLINE_MS,dispatchRuntime,type Env,isObject,type Json,jsonRpc,jsonRpcError,MAX_BODY_BYTES,MCP_PROTOCOL_VERSION,MCP_SERVER_VERSION,TOOL_CONTRACT_VERSION,requestId,runtimeFetch,toolResult as baseToolResult,sha256Hex,transportFailure,workerReleaseSourceTree} from './shared.js';
import type {OAuthResourceContext} from '@cloudflare/workers-oauth-provider';
import toolPagination from './tools.pagination.json' with {type:'json'};
const NORMAL_RESULT_BYTES=12_288;
const RESEARCH_OWNER = {target_owner:'research'} as const;
const toolPageCursors=toolPagination.pages.slice(1).map((_,index)=>`${toolPagination.cursorPrefix}${index+2}`);
// OAuthProvider types apiHandler as the platform ExecutionContext while it
// injects an OAuthResourceContext.auth at runtime. Optional platform methods
// allow direct scope-only negative fixtures; authorization still fails closed.
type McpContext=Partial<ExecutionContext>&{
 readonly auth?:Pick<OAuthResourceContext<unknown>['auth'],'scope'>;
};
function hasMcpScope(ctx:McpContext):boolean{
 return !!ctx&&isObject(ctx.auth)&&Array.isArray(ctx.auth.scope)&&
   ctx.auth.scope.includes('mcp:use');
}
function publishedToolName(tool:Json):string|null{
 return isObject(tool)&&typeof tool.name==='string'?tool.name:null;
}
// JSON-RPC input errors are operator-facing, not a copy of native exceptions
// or caller-supplied values. Only bounded, schema-owned diagnostic facts are
// sent. A rejected invocation never reaches the native dispatch boundary.
function invalidCall(id:Json,diagnostic:{reason_code:string;field_path:string;
 expected:string;next_action:string;allowed?:readonly string[]},message='invalid tool action payload'):Response{
 const allowed=diagnostic.allowed?.slice(0,6).filter(value=>/^[a-zA-Z0-9_.-]{1,32}$/.test(value));
 const data={reason_code:/^[A-Z][A-Z0-9_]{1,63}$/.test(diagnostic.reason_code)
     ?diagnostic.reason_code:'INVALID_TOOL_ACTION_PAYLOAD',
   field_path:/^(?:\$|[a-z][a-z0-9_]*(?:(?:\.[a-z][a-z0-9_]*)|(?:\[[0-9]{1,3}\]))*)$/.test(diagnostic.field_path)
     &&diagnostic.field_path.length<=96?diagnostic.field_path:'arguments',
   expected:diagnostic.expected.slice(0,96),
   ...(allowed?.length?{allowed}:{}),
   next_action:/^[a-z][a-z_]{0,95}$/.test(diagnostic.next_action)
     ?diagnostic.next_action:'review_declared_tool_schema'};
 // Some MCP clients surface only the JSON-RPC message, not error.data.
 // Use the already bounded, schema-owned facts, never the caller payload.
 const publicMessage=`${message}: ${data.reason_code} at ${data.field_path}; expected ${data.expected}`;
 return Response.json({jsonrpc:'2.0',id,error:{code:-32602,message:publicMessage,data}});
}
// Finite read-only catalogues carry their complete typed descriptors. Their
// existing transport frame limit is sufficient; do not impose a second,
// smaller catalogue quota. Normal result pages keep their ordinary budget.
function hasOnlyKeys(v:Record<string,unknown>,keys:string[]){return Object.keys(v).every(k=>keys.includes(k));}
function canonical(v:unknown):string{if(Array.isArray(v))return '['+v.map(canonical).join(',')+']';if(isObject(v))return '{'+Object.keys(v).sort().map(k=>JSON.stringify(k)+':'+canonical(v[k])).join(',')+'}';return JSON.stringify(v);}
function bytes(value:Json):number{return new TextEncoder().encode(JSON.stringify(value)).byteLength;}
function stringField(value:Record<string,unknown>,field:string):string|undefined{return typeof value[field]==='string'?value[field]:undefined;}
function numericField(value:Record<string,unknown>,field:string):number|undefined{return typeof value[field]==='number'&&Number.isFinite(value[field])?value[field]:undefined;}
function warnings(...sources:Record<string,unknown>[]):string[]{return sources.flatMap(source=>Array.isArray(source.warnings)?source.warnings.filter((v):v is string=>typeof v==='string'):[]);}
// Safe public reason syntax is shared by the native and legacy business
// projections. Research deliberately owns one exact colon-bearing limit.
function publicReason(value:unknown):string|undefined{
 return typeof value==='string'&&(/^[A-Z][A-Z0-9_]{0,95}$/.test(value)||
   value==='GLOBAL_RANK_UNIVERSE_LIMIT:512')?value:undefined;
}
function publicRequestId(value:unknown):string|undefined{
 return typeof value==='string'&&/^[A-Za-z0-9_.:-]{1,128}$/.test(value)?value:undefined;
}
function publicFailureScope(value:unknown):string{
 return typeof value==='string'&&[
   'request','transport','response','research','engine','trade','intent',
   'account','strategy','governance','research_evidence_json_only',
 ].includes(value)?value:'request';
}
function publicFailureAction(value:unknown,status:string):string{
 return typeof value==='string'&&[
   'inspect_diagnostics','inspect_exact_intent','inspect_exact_account_governance_receipt',
   'inspect_research_job_or_idempotency_receipt',
   'inspect_retention_or_collect_dry_run_before_retry',
   'inspect_original_order_status_do_not_resend',
   'inspect_original_and_replacement_status_do_not_resend',
   'read_trade_status_for_authoritative_result','choose_supported_graph_operator',
   'research.result','research.status','trade.status','diagnostics.explain',
 ].includes(value)
   ?value:status==='unknown'?'inspect_exact_intent':'inspect_diagnostics';
}
// An uncertain native business result is not an arbitrary passthrough. Keep
// only the finite receipt fields needed for read-only reconciliation; neither
// nested exception text nor unknown private attributes can enter MCP data.
type UnknownTradeReceipt={
 status:'unknown';retryable:false;reason_code:string;intent_id?:string;
 scope?:string;next_action?:string;as_of_ms?:number;
 unsent_resolution?:{state:'NOT_PROVEN';reason_code:string;send_permission:'NOT_GRANTED'};
};
function publicUnknownBusinessData(row:Record<string,unknown>):UnknownTradeReceipt{
 const receipt:UnknownTradeReceipt={status:'unknown',retryable:false,
   reason_code:publicReason(row.reason_code??row.reason)??'REQUEST_FAILED'};
 if(typeof row.intent_id==='string'&&/^[A-Za-z0-9_:-]{1,128}$/.test(row.intent_id))
   receipt.intent_id=row.intent_id;
 if(typeof row.scope==='string'&&/^[a-z][a-z_]{0,63}$/.test(row.scope))
   receipt.scope=publicFailureScope(row.scope);
 if(typeof row.next_action==='string')receipt.next_action=publicFailureAction(row.next_action,'unknown');
 if(typeof row.as_of_ms==='number'&&Number.isSafeInteger(row.as_of_ms)&&row.as_of_ms>=0)
   receipt.as_of_ms=row.as_of_ms;
 // The Engine can attest that an unsent resolution remains unproved.
 // Preserve only that negative receipt, never an inferred send permission.
 const resolution=row.unsent_resolution;
 if(isObject(resolution)&&exactKeys(resolution,['state','reason_code','send_permission'])&&
    resolution.state==='NOT_PROVEN'&&resolution.send_permission==='NOT_GRANTED'){
   const reason=publicReason(resolution.reason_code);
   if(reason)receipt.unsent_resolution={state:'NOT_PROVEN',reason_code:reason,send_permission:'NOT_GRANTED'};
 }
 return receipt;
}
// Catalog State is a closed Rust enum. Partial/expired are result-view
// classifications, not additional persisted job states.
type JobState='queued'|'running'|'completed'|'failed'|'cancelled'|'interrupted';
type ResearchResultState=JobState|'partial'|'expired';
function jobState(value:Record<string,unknown>):ResearchResultState|undefined{
 switch(value.state){
   case 'queued':case 'running':case 'completed':case 'failed':
   case 'cancelled':case 'interrupted':case 'partial':case 'expired':return value.state;
   default:return undefined;
 }
}
type JobObservation={id:string;state:ResearchResultState};
function jobObservation(value:Record<string,unknown>|undefined):JobObservation|null|undefined{
 if(!value)return undefined;
 const state=jobState(value);
 // No identity field means this is an unrelated business/diagnostic state.
 if(!state||(!Object.hasOwn(value,'job_id')&&!Object.hasOwn(value,'id')))return undefined;
 const id=publicRequestId(value.job_id??value.id);
 // Null is a contradictory receipt, not the absence of a job observation.
 if(!id||(Object.hasOwn(value,'job_id')&&Object.hasOwn(value,'id')&&value.job_id!==value.id))
   return null;
 return {id,state};
}
function partialQuality(value:unknown):boolean {
 if(typeof value==='string')return ['partial','missing','stale','degraded','not_ready','unavailable'].includes(value.toLowerCase());
 // Inspect real result rows as well as the top-level quality. A bounded walk
 // prevents adversarially deep or oversized native JSON from blocking the Worker.
 const stack:[unknown,number][]=[[value,0]];let visited=0;
 while(stack.length){
   const [next,depth]=stack.pop()!;
   if(++visited>4096||depth>24)return true;
   if(!isObject(next)&&!Array.isArray(next))continue;
   if(Array.isArray(next)){for(const child of next)stack.push([child,depth+1]);continue;}
   for(const [key,child] of Object.entries(next)){
     if((key==='quality'||key==='coverage')&&typeof child==='string'&&
       ['partial','missing','stale','degraded','not_ready','unavailable'].includes(child.toLowerCase()))return true;
     if(key==='state'&&typeof child==='string'&&child.toLowerCase()==='partial')return true;
     if(isObject(child)||Array.isArray(child))stack.push([child,depth+1]);
   }
 }
 return false;
}
function readOnlyRetention(action:unknown,operation:unknown):boolean{
 return action==='retention'&&isObject(operation)&&
   (operation.type==='inspect'||(operation.type==='collect'&&
     (operation.dry_run===undefined||operation.dry_run===true)));
}
function dispatchIsMutation(request:Record<string,unknown>):boolean{
 const operation=isObject(request.operation)?request.operation:{};
 const details=isObject(operation.request)?operation.request:{};
 if(operation.type==='research'&&readOnlyRetention(details.action,details.operation))return false;
 return isExecutionMutation(operation.type,details.action)||
   operation.type==='connect_account'||operation.type==='market'&&details.action==='screen';
}
function invalidRuntimeResult(request:Record<string,unknown>,reason:string):Json{
 const research=request.target_owner==='research';
 const mutation=dispatchIsMutation(request);
 const operation=isObject(request.operation)?request.operation:{};
 const details=isObject(operation.request)?operation.request:{};
 const retention=research&&operation.type==='research'&&details.action==='retention';
 return {schema:'okx.direct-transport.result/v1',request_id:String(request.request_id),
   status:mutation?'UNKNOWN':'FAILED',data:null,
   reason:mutation?'INVALID_RUNTIME_RESULT_OUTCOME_UNKNOWN':reason,retryable:false,
   scope:research?'research':'engine',
   next_action:mutation?(retention?'inspect_retention_or_collect_dry_run_before_retry':
     research?'inspect_research_job_or_idempotency_receipt':'inspect_exact_intent'):'inspect_diagnostics'};
}
// Match the native Rust status/result/failure invariant at the single Edge
// boundary. The product stays opaque until its operation-specific consumer.
type NativeQuality='NOT_READY'|'FRESH'|'STALE'|'DEGRADED';
// The native Research compiler owns these finite diagnostic facts. Validate
// the entire closed DTO before projecting it; never recover them from message.
const compositionFields=['id','input','other','when','period','threshold','factor','quantile_bps'] as const;
const compositionUnits=['price','contracts','native_volume','ratio','boolean','event',
 'outcome_ratio','annualized_ratio','coefficient','index','bps','quantity','quote_currency'] as const;
const compositionRules=['price','ratio','boolean','boolean_or_event','causal_numeric','price_or_contracts_or_native_volume',
 'price_or_ratio_or_contracts_or_native_volume_or_coefficient','numeric_or_boolean',
 'price_or_ratio_or_native_volume_or_coefficient','causal_series','same_as_input',
 'coefficient','event','outcome_ratio'] as const;
const compositionSimpleReasons=['UNSUPPORTED','COUNT_LIMIT','CELLS_OVERFLOW','CELLS_LIMIT',
 'INVALID','DUPLICATE','UNKNOWN_OR_FORWARD_STEP','UNEXPECTED','FINITE_REQUIRED','QUANTILE_REQUIRED',
 'REQUIRED','DEPTH_LIMIT','REQUIRED_BOOLEAN','REQUIRED_EVENT','WORK_OVERFLOW','WORK_LIMIT',
 'INVALID_REFERENCE','SOURCE_CELLS_LIMIT','SOURCE_UNAVAILABLE','UNUSED_PORT'] as const;
type CompositionLocation =
 {kind:'graph'|'version'|'steps'|'results'} |
 {kind:'step';index:number;field:typeof compositionFields[number]|null} |
 {kind:'result';index:number};
type CompositionReason =
 {reason_code:typeof compositionSimpleReasons[number]} |
 {reason_code:'UNIT_MISMATCH';expected_rule:typeof compositionRules[number];
  same_as?:typeof compositionUnits[number];actual_unit:typeof compositionUnits[number]} |
 {reason_code:'INVALID_PERIOD';minimum:number;maximum:number;actual:number|null} |
 {reason_code:'UNBOUND_DIMENSIONAL_PORT';actual_unit:typeof compositionUnits[number]};
type CompositionDiagnostic={location:CompositionLocation;reason:CompositionReason;port_index?:number;variant_index?:number};
const finiteCompositionMember=<T extends string>(values:readonly T[],value:unknown):value is T=>
 typeof value==='string'&&(values as readonly string[]).includes(value);
const boundedCompositionIndex=(value:unknown,limit:number):value is number=>
 typeof value==='number'&&Number.isInteger(value)&&value>=0&&value<limit;
function validCompositionLocation(value:unknown):value is CompositionLocation{
 if(!isObject(value))return false;
 if(value.kind==='step')return exactKeys(value,['kind','index','field'])&&
   boundedCompositionIndex(value.index,32)&&
   (value.field===null||finiteCompositionMember(compositionFields,value.field));
 if(value.kind==='result')return exactKeys(value,['kind','index'])&&boundedCompositionIndex(value.index,14);
 return exactKeys(value,['kind'])&&finiteCompositionMember(['graph','version','steps','results'],value.kind);
}
function compositionPath(location:CompositionLocation):string{
 switch(location.kind){
  case 'graph':return 'composition';
  case 'version':return 'composition.version';
  case 'steps':return 'composition.steps';
  case 'results':return 'composition.result_steps';
  case 'step':return 'composition.steps['+location.index+']'+(location.field?'.'+location.field:'');
  case 'result':return 'composition.result_steps['+location.index+']';
 }
}
function validCompositionReason(value:unknown):value is CompositionReason{
 if(!isObject(value))return false;
 if(value.reason_code==='UNIT_MISMATCH'){
   if(!finiteCompositionMember(compositionRules,value.expected_rule)||
      !finiteCompositionMember(compositionUnits,value.actual_unit))return false;
   if(value.expected_rule==='causal_numeric'&&
      !finiteCompositionMember(['boolean','event','outcome_ratio'],value.actual_unit))return false;
   if(value.expected_rule==='boolean_or_event'&&
      finiteCompositionMember(['boolean','event'],value.actual_unit))return false;
   return value.expected_rule==='same_as_input'
    ?exactKeys(value,['reason_code','expected_rule','actual_unit','same_as'])&&
      finiteCompositionMember(compositionUnits,value.same_as)&&value.same_as!==value.actual_unit
    :exactKeys(value,['reason_code','expected_rule','actual_unit']);
 }
 if(value.reason_code==='UNBOUND_DIMENSIONAL_PORT')return exactKeys(value,['reason_code','actual_unit'])&&
   finiteCompositionMember(compositionUnits,value.actual_unit)&&
   !finiteCompositionMember(['ratio','coefficient','boolean','event'],value.actual_unit);
 if(value.reason_code==='INVALID_PERIOD')return exactKeys(value,['reason_code','minimum','maximum','actual'])&&
   boundedCompositionIndex(value.minimum,1001)&&value.minimum>0&&
   boundedCompositionIndex(value.maximum,1001)&&value.maximum>=value.minimum&&
   (value.actual===null||boundedCompositionIndex(value.actual,65536)&&
     (value.actual<value.minimum||value.actual>value.maximum));
 return exactKeys(value,['reason_code'])&&finiteCompositionMember(compositionSimpleReasons,value.reason_code);
}
function validCompositionDiagnostic(value:unknown):value is CompositionDiagnostic{
 if(!isObject(value)||!validCompositionLocation(value.location)||!validCompositionReason(value.reason))return false;
 if(value.reason.reason_code==='UNUSED_PORT'||value.reason.reason_code==='UNBOUND_DIMENSIONAL_PORT'){
   return exactKeys(value,['location','reason','port_index'])&&boundedCompositionIndex(value.port_index,8)&&
     (value.reason.reason_code==='UNUSED_PORT'?value.location.kind==='graph':
       value.location.kind==='result'&&value.location.index===0);
 }
 return (exactKeys(value,['location','reason'])||
    exactKeys(value,['location','reason','port_index'])&&boundedCompositionIndex(value.port_index,8)||
    exactKeys(value,['location','reason','variant_index'])&&boundedCompositionIndex(value.variant_index,100));
}
type NativeFailure = {code:string;message:string;retryable:boolean;composition_diagnostic?:CompositionDiagnostic};
type NativeResponse = Record<string,unknown> & {
 schema:'okx.agent.response/v1';request_id:string;generated_at:string;
 quality:NativeQuality;result_schema:'okx.product/v1';warnings:string[];
} & (
 {status:'completed';result:unknown;failure:null} |
 {status:'failed'|'rejected';result:null;failure:NativeFailure}
);
// Rust jiff serializes the owner's UTC timestamp with up to 9 fractional
// digits. Reject impossible calendar dates instead of Date.parse rollover.
function nativeGeneratedAt(value:unknown):number|undefined{
 if(typeof value!=='string'||
    !/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,9})?Z$/.test(value))return undefined;
 const ms=Date.parse(value);
 return Number.isSafeInteger(ms)&&ms>0&&
   new Date(ms).toISOString().slice(0,19)===value.slice(0,19)?ms:undefined;
}
function validNativeResult(value:Record<string,unknown>):value is NativeResponse{
 if(value.schema!=='okx.agent.response/v1'||publicRequestId(value.request_id)===undefined||
    !exactKeys(value,['schema','request_id','status','generated_at','quality','result_schema','result','failure','warnings'])||
    value.result_schema!=='okx.product/v1'||nativeGeneratedAt(value.generated_at)===undefined||
    (value.quality!=='NOT_READY'&&value.quality!=='FRESH'&&value.quality!=='STALE'&&value.quality!=='DEGRADED')||
    !Array.isArray(value.warnings)||!value.warnings.every(w=>typeof w==='string'))return false;
 if(value.status==='completed')return value.failure===null;
 if(value.status!=='failed'&&value.status!=='rejected')return false;
 // A failure carrying business data is contradictory, just as in Rust.
 if(value.result!==null||!isObject(value.failure)||
    publicReason(value.failure.code)===undefined||
    typeof value.failure.message!=='string'||typeof value.failure.retryable!=='boolean')return false;
 const failure=value.failure;
 if(exactKeys(failure,['code','message','retryable']))return true;
 const diagnostic=failure.composition_diagnostic;
 return value.status==='failed'&&failure.retryable===false&&
   exactKeys(failure,['code','message','retryable','composition_diagnostic'])&&
   validCompositionDiagnostic(diagnostic)&&
   failure.code==='GRAPH_PREFLIGHT_'+diagnostic.reason.reason_code&&
   failure.message===compositionPath(diagnostic.location);
}
type DirectFailure = Record<string,unknown> & {
 schema:'okx.direct-transport.result/v1';status:'FAILED'|'UNKNOWN';
 reason:string;request_id?:string;retryable?:boolean;data?:null;
 scope?:string;next_action?:string;
};
function validDirectFailure(value:Record<string,unknown>):value is DirectFailure{
 return value.schema==='okx.direct-transport.result/v1'&&
   (value.status==='FAILED'||value.status==='UNKNOWN')&&
   (value.request_id===undefined||typeof value.request_id==='string')&&
   typeof value.reason==='string'&&/^[A-Z][A-Z0-9_]{0,95}$/.test(value.reason)&&
   (value.data===undefined||value.data===null)&&
   (value.retryable===undefined||typeof value.retryable==='boolean')&&
   (value.scope===undefined||typeof value.scope==='string'&&/^[a-z][a-z_]{0,63}$/.test(value.scope))&&
   (value.next_action===undefined||typeof value.next_action==='string'&&/^[a-z][a-z_]{0,95}$/.test(value.next_action))&&
   Object.keys(value).every(key=>['schema','request_id','status','reason','retryable','data','scope','next_action'].includes(key));
}
// The account-governance DO has its own finite, typed business result owner.
// An unrecognized owner reply after POST cannot establish whether the account
// mutation committed; a fake success must never be projected as completed.
function configuredGovernance(value:unknown):value is Record<string,unknown>&{accounts:Account[]} {
 if(!isObject(value)||value.status!=='CONFIGURED'||!hasOnlyKeys(value,[
   'schema','revision','installation_id','campaign_id','campaign_loss_limit_usd',
   'campaign_entry_limit_usd','max_total_modelled_loss_usdt','accounts',
   'status','access','readiness','last_admission','complete_all_account_census',
   'available_for_new_risk_usdt']))return false;
 const policy:Record<string,unknown>={schema:value.schema,revision:value.revision,
   installation_id:value.installation_id,campaign_id:value.campaign_id,
   campaign_loss_limit_usd:value.campaign_loss_limit_usd,
   max_total_modelled_loss_usdt:value.max_total_modelled_loss_usdt,accounts:value.accounts};
 if('campaign_entry_limit_usd' in value)policy.campaign_entry_limit_usd=value.campaign_entry_limit_usd;
 if(!validGovernance(policy)||!isObject(value.readiness)||
    !hasOnlyKeys(value.readiness,['state','reason'])||value.readiness.state!=='not_evaluated'||
    value.readiness.reason!==null||value.last_admission!==null||
    value.complete_all_account_census!=='not_evaluated'||
    value.available_for_new_risk_usdt!==null||!Array.isArray(value.access)||
    value.access.length!==policy.accounts.length)return false;
 return value.access.every((row,i)=>isObject(row)&&
   hasOnlyKeys(row,['account','enabled','explicit_pause','policy_revision'])&&
   row.account===policy.accounts[i].id&&row.enabled===policy.accounts[i].enabled&&
   row.explicit_pause===policy.accounts[i].explicit_pause&&
   row.policy_revision===policy.accounts[i].policy_revision);
}
function connectedGovernance(value:unknown):value is Record<string,unknown>&{account:Account}{
 if(!isObject(value)||value.status!=='CONNECTED'||!isObject(value.account)||
    !isObject(value.readiness)||!hasOnlyKeys(value.readiness,['state'])||
    value.readiness.state!=='not_evaluated'||
    (value.reattached_existing!==undefined&&value.reattached_existing!==true)||
    !Object.keys(value).every(k=>['status','account','configuration','readiness','reattached_existing'].includes(k)))return false;
 const account=value.account;
 return validAccount(account)&&account.venue==='okx'&&account.identity_verified===true&&
   (value.configuration===undefined||(configuredGovernance(value.configuration)&&
     value.configuration.accounts.some(row=>row.id===account.id&&canonical(row)===canonical(account))));
}
function publicGovernanceFailure(value:unknown):Json|null{
 if(!isObject(value)||String(value.status).toUpperCase()!=='FAILED')return null;
 const reason=value.reason??value.reason_code;
 return isGovernanceReason(reason)?{status:'FAILED',reason,data:null,retryable:false}:null;
}
function governanceMutationUnknown():Json{
 return {status:'UNKNOWN',reason:'GOVERNANCE_MUTATION_RESULT_UNVERIFIED',data:null,
   retryable:false,next_action:'inspect_exact_account_governance_receipt'};
}
function checkedGovernanceMutation(value:Json,kind:'configured'|'connected'):Json{
 const failure=publicGovernanceFailure(value);
 if(failure)return failure;
 if(kind==='configured'&&configuredGovernance(value))return value as Json;
 if(kind==='connected'&&connectedGovernance(value))return value as Json;
 return governanceMutationUnknown();
}
function checkedConfiguredMutation(value:Json,account:unknown,revision:unknown,
 action:'pause'|'resume'|'set_limits',limits?:unknown):Json{
 const checked=checkedGovernanceMutation(value,'configured');
 if(!configuredGovernance(checked))return checked;
 if(typeof account!=='string'||!Number.isSafeInteger(revision)||
    !Number.isSafeInteger((revision as number)+1)||checked.revision!==(revision as number)+1)
   return governanceMutationUnknown();
 const selected=checked.accounts.filter(row=>row.id===account||row.account_key===account);
 if(selected.length!==1)return governanceMutationUnknown();
 const row=selected[0];
 if(row.policy_revision!==checked.revision||
    action==='pause'&&row.explicit_pause!==true||
    action==='resume'&&row.explicit_pause!==false||
    action==='set_limits'&&canonical(row.limits)!==canonical(limits))return governanceMutationUnknown();
 return checked;
}
/** Bind an early transport failure to the same request as the native call.
 * Never accept a different native response identity as mutation proof.
 */
async function dispatchCorrelated(env:Env,request:Record<string,unknown>):Promise<Json>{
 const expected=String(request.request_id);
 const raw=await dispatchRuntime(env,request);
 if(!isObject(raw))return invalidRuntimeResult(request,'INVALID_RUNTIME_RESULT');
 if(raw.request_id!==undefined&&raw.request_id!==expected){
   const research=request.target_owner==='research';
   return {schema:'okx.direct-transport.result/v1',request_id:expected,
     status:'UNKNOWN',data:null,reason:'RESPONSE_REQUEST_ID_MISMATCH',retryable:false,
     scope:research?'research':'engine',
     next_action:research?'inspect_research_job_or_idempotency_receipt':'inspect_exact_intent'};
 }
 // RuntimeSession returns the native response directly, or its own
 // transport failure. A wrapper is not a third result protocol.
 if(validNativeResult(raw)){
   if(raw.status==='completed'&&(raw.result===null||
      (isObject(raw.result)&&jobObservation(raw.result)===null)))
     return invalidRuntimeResult(request,'INVALID_RUNTIME_RESULT');
 }else if(!validDirectFailure(raw)){
   return invalidRuntimeResult(request,'INVALID_RUNTIME_RESULT');
 }
 // A pre-delivery typed transport error has no native request_id and is safe
 // to bind. A malformed native envelope fails validation at projection.
 return {...raw,request_id:expected} as Json;
}
type ProjectedStatus='completed'|'accepted'|'partial'|'failed'|'rejected'|'unknown';
function normalizedStatus(frame:Record<string,unknown>,result:Record<string,unknown>|undefined,
 job:JobObservation|undefined):ProjectedStatus{
 const frameStatus=stringField(frame,'status')?.toLowerCase();
 const resultStatus=stringField(result??{},'status')?.toLowerCase();
 const reason=stringField(frame,'reason')??stringField(frame,'reason_code')??'';
 // Only the canonical delivery-unknown code means an uncertain exchange POST.
 // UNKNOWN_ACCOUNT, UNKNOWN_FIELD, etc. are ordinary deterministic failures.
 if([frameStatus,resultStatus].includes('unknown')||
    reason==='MUTATION_OUTCOME_UNKNOWN_RECONCILE_EXACT_INTENT')return 'unknown';
 if(frameStatus==='failed'||frameStatus==='rejected')return frameStatus;
 if(resultStatus==='failed'||resultStatus==='rejected')return resultStatus;
 if(job?.state==='queued'||job?.state==='running')return 'accepted';
 if(job?.state==='failed'||job?.state==='cancelled'||job?.state==='interrupted'||job?.state==='expired')return 'failed';
 if(job?.state==='partial'||partialQuality(frame.quality)||partialQuality(result))return 'partial';
 if(resultStatus==='accepted'||frameStatus==='accepted')return 'accepted';
 if(['completed','configured','connected','observed','updated'].includes(frameStatus??''))return 'completed';
 // A missing or unrecognized owner status is not evidence of success.
 return 'failed';
}
/** One legacy TradeService/Strategies completion shell inside the typed AgentResponse.
 * Exact field and status validation prevents arbitrary business objects being unwrapped.
 * The native AgentResponse remains the only status and identity owner.
 */
type CompletedBusiness = {status:'completed';as_of_ms:number;data:unknown;
 quality:Record<string,unknown>;warnings:string[]};
function completedBusinessEnvelope(value:unknown):CompletedBusiness|undefined{
 if(!isObject(value)||value.status!=='completed'||!('data' in value)||
    typeof value.as_of_ms!=='number'||!Number.isSafeInteger(value.as_of_ms)||value.as_of_ms<0||
    !isObject(value.quality)||!Array.isArray(value.warnings)||
    !value.warnings.every(w=>typeof w==='string')||
    !Object.keys(value).every(k=>['status','as_of_ms','data','quality','warnings'].includes(k)))
    return undefined;
 return {status:'completed',as_of_ms:value.as_of_ms,data:value.data,
   quality:value.quality,warnings:value.warnings};
}
/** Normalize exactly one native product response, not a nested JSON passthrough. */
export function projectNativeResponse(value:Json):Record<string,Json>{
 const frame=isObject(value)?value:{data:value};
 const native=frame.schema==='okx.agent.response/v1';
 const direct=frame.schema==='okx.direct-transport.result/v1';
 if((native&&!validNativeResult(frame))||(direct&&!validDirectFailure(frame))){
   return {request_id:publicRequestId(frame.request_id)??requestId(),status:'failed',as_of_ms:Date.now(),
     data:null,quality:'NOT_READY',warnings:[],reason_code:native?'INVALID_NATIVE_ENVELOPE':'INVALID_RUNTIME_RESULT',
     scope:'transport',retryable:false,next_action:'inspect_diagnostics'};
 }
 const supplied=native?frame.result:('result' in frame?frame.result:'data' in frame?frame.data:frame);
 // Rust TradeService can return a completed product inside AgentResponse.
 // Project its business data once rather than sending duplicate envelopes.
 const completedInner=native&&frame.status==='completed'&&!isObject(frame.failure)
   ?completedBusinessEnvelope(supplied):undefined;
 const rawResult=completedInner?completedInner.data:supplied;
 const result=isObject(rawResult)?rawResult:undefined;
 const failure=isObject(frame.failure)?frame.failure:undefined;
 const job=jobObservation(result);
 if(native&&job===null){
   return {request_id:publicRequestId(frame.request_id)??requestId(),status:'failed',
     as_of_ms:nativeGeneratedAt(frame.generated_at)??Date.now(),data:null,
     quality:'NOT_READY',warnings:[],reason_code:'INVALID_NATIVE_JOB_IDENTITY',
     scope:'research',retryable:false,next_action:'inspect_diagnostics'};
 }
 const status=normalizedStatus(frame,result,job??undefined);
 // Only this versioned native preflight failure carries a bounded, typed
 // operator identity. Never copy an arbitrary native failure message to MCP.
 const graphRejection=native&&frame.status==='failed'&&status==='failed'&&
   frame.result===null&&failure?.retryable===false&&
   failure.code==='GRAPH_OPERATOR_NOT_INCREMENTAL'&&typeof failure.message==='string'&&failure.message.length<=96
   ?/^graph_preflight:steps\[([a-z0-9_]{1,32})\]\.op=(rolling_pearson|rolling_stddev|rolling_zscore)$/.exec(failure.message)
   :null;
 // A batch wrapper has no leaf trades/equity/variants without an instrument
 // selector; aggregate export remains partial. Expose a fixed navigation hint
 // only for the exact native, non-retryable refusal.
 const batchSelectionRequired=native&&frame.status==='failed'&&status==='failed'&&
   frame.result===null&&failure?.retryable===false&&
   failure.code==='BATCH_INSTRUMENT_SELECTION_REQUIRED'&&
   failure.message==='Research request unavailable';
 const rawReason=stringField(failure??{},'code')??stringField(result??{},'reason_code')??
   stringField(result??{},'reason')??stringField(frame,'reason_code')??stringField(frame,'reason');
 const terminal=['failed','rejected','unknown'].includes(status);
 const directFailure=direct;
 const nonNativeFailure=!native&&terminal;
 const untrustedOwnerFailure=nonNativeFailure&&!directFailure;
 // An unversioned owner frame has no authority to mint arbitrary public
 // code-shaped strings; only the Governance owner's finite vocabulary can
 // survive projection, along with exact Edge-owned fail-closed reasons.
 // Native and validated direct transport own their separate codes.
 const edgeGovernanceFailure=['GOVERNANCE_MUTATION_RESULT_UNVERIFIED',
   'ACCOUNT_CONNECT_RESULT_UNVERIFIED','ACCOUNT_CONNECT_GOVERNANCE_UNVERIFIED',
   'INVALID_GOVERNANCE_RESULT','INVALID_RUNTIME_STATUS','UNKNOWN_ACCOUNT'];
 const recognizedReason=untrustedOwnerFailure
   ?isGovernanceReason(rawReason)||edgeGovernanceFailure.includes(String(rawReason))
     ?rawReason as string:undefined
   :publicReason(rawReason);
 const reason=recognizedReason??(job?.state==='cancelled'?'JOB_CANCELLED':'REQUEST_FAILED');
 const businessStatus=stringField(result??{},'status')?.toLowerCase();
 // Rejects carry null product data, never an entire AgentResponse nested inside
 // data. Completed research results preserve their bounded typed product fields.
 const unknownReceipt=native&&!failure&&businessStatus==='unknown'&&result
   ?publicUnknownBusinessData(result):undefined;
 const data=nonNativeFailure?null:native?(failure?null:
   unknownReceipt??(businessStatus==='failed'||businessStatus==='rejected'?null:rawResult??null)):rawResult;
 const quality=(terminal?{state:'not_evaluated'}:
   status==='partial'?'partial':result?.quality??completedInner?.quality??frame.quality??{state:'not_evaluated'}) as Json;
 const projected:Record<string,Json>={
   request_id:untrustedOwnerFailure?requestId():
     publicRequestId(frame.request_id)??requestId(),
   status,as_of_ms:unknownReceipt?.as_of_ms??completedInner?.as_of_ms??
     (native?nativeGeneratedAt(frame.generated_at):numericField(frame,'as_of_ms'))??Date.now(),
   data:data as Json,quality,warnings:terminal?[]:
     [...warnings(frame),...(completedInner?.warnings??[])]
 };
 if(terminal){
   projected.reason_code=reason;
   projected.scope=unknownReceipt?.scope??publicFailureScope(frame.scope);
   projected.retryable=untrustedOwnerFailure||status==='unknown'?false:
     (native?failure?.retryable:frame.retryable)===true;
   projected.next_action=unknownReceipt?.next_action??publicFailureAction(frame.next_action,status);
   const composition=failure?.composition_diagnostic;
   if(native&&validCompositionDiagnostic(composition)){
     projected.diagnostic={stage:'graph_preflight',...composition,field_path:compositionPath(composition.location)};
     projected.scope='research';
     projected.next_action='correct_composition';
   }
   if(graphRejection){
     projected.diagnostic={stage:'graph_preflight',step_id:graphRejection[1],operator:graphRejection[2]};
     projected.next_action='choose_supported_graph_operator';
   }
   if(batchSelectionRequired){
     projected.diagnostic={stage:'result_selection',hint:'use_instrument_cursor_from_summary',
       cursor_format:'instrument:<index>:0'};
     projected.next_action='research.result';
   }
 }
 if(!terminal){
   const jobId=job?.id??publicRequestId(result?.job_id)??publicRequestId(frame.job_id);
   if(jobId)projected.job_id=jobId;
   const cursor=stringField(result??{},'cursor')??stringField(frame,'cursor');if(cursor)projected.cursor=cursor;
   const artifact=stringField(result??{},'artifact_id')??stringField(result??{},'artifact')??stringField(frame,'artifact_id');
   if(artifact)projected.artifact_id=artifact;
 }else if(native&&!failure&&job){
   // A terminal Research job state may still be inspected by its immutable
   // owner ID. Never promote arbitrary business tokens into MCP metadata.
   if(/^[0-9a-f]{64}$/.test(job.id))projected.job_id=job.id;
 }
 return projected;
}
type TraceSubject=
 | {kind:'research_job';job_id:string}
 | {kind:'trade_intent';intent_id:string}
 | {kind:'cancel_operation';operation_id:string}
 | {kind:'close_intent';intent_id:string}
 | {kind:'terminal_release';intent_id:string}
 | {kind:'protection_operation';operation_id:string};
type TraceReferenceKind='request_id'|'job_id'|'trade_intent'|'idempotency_key'|
 'terminal_release'|'protection_operation';
type TraceOwner='research_job_catalog'|'trading_engine';
type TraceState='OBSERVED'|'NOT_EVALUATED';
export type OperationTraceSummary={schema:'okx.operation-trace-summary/v1';owner:TraceOwner;
 reference_kind:TraceReferenceKind;diagnostic_request_id:string|null;
 origin_request_id:string|null;job_id:string|null;subject:TraceSubject|null;
 state:TraceState;observed_stage:string;first_unproven_fact:string;reason_code:string;
 quality:'partial';history:'UNKNOWN';read_only:true;next_action:string};
const subjectId=(id:unknown):id is string=>typeof id==='string'&&
 id.length>=1&&id.length<=128&&/^[A-Za-z0-9_-]+$/.test(id);
const intentStates=new Set(['PREPARED','RESERVED','POSTING','UNKNOWN','ACKNOWLEDGED',
 'PARTIALLY_FILLED','FILLED','CANCELLED','REJECTED']);
type ReasonCode=string&{readonly __reasonCode:unique symbol};
const validReason=(v:unknown):v is ReasonCode=>typeof v==='string'&&/^[A-Z0-9_]{1,96}$/.test(v);
const validStage=(v:unknown):v is string=>typeof v==='string'&&/^[A-Za-z0-9_]{1,64}$/.test(v);
const validNextAction=(v:unknown):v is string=>typeof v==='string'&&/^[a-z_.]{1,80}$/.test(v);
/** A typed subject is emitted only when the owner snapshot proves its exact ID.
 * A request ID is never itself an intent, and a protection alias is not the
 * protection operation's ID. Domain IDs never come from a guessed mapping.
 */
function traceSubject(view:'operation'|'research',reference:string|undefined,
 data:Record<string,unknown>|undefined,job:Record<string,unknown>|undefined,
 trusted:boolean,observed:boolean):TraceSubject|null{
 if(!trusted||!observed||!data)return null;
 if(view==='research')return typeof job?.id==='string'&&/^[a-f0-9]{64}$/.test(job.id)
   ?{kind:'research_job',job_id:job.id}:null;
 if(data.family==='native_intent'){
   const intent=isObject(data.intent)?data.intent:undefined;
   const resolved=reference?.startsWith('request:')?data.resolved_intent_reference:reference;
   const id=typeof resolved==='string'&&resolved.startsWith('intent:')?resolved.slice(7):null;
   return subjectId(id)&&intent?.intent_id===id?{kind:'trade_intent',intent_id:id}:null;
 }
 // New owner-specific finance operation identities are durable SQL subjects,
 // not aliases of the incoming MCP request or reconstructed venue outcomes.
 if(data.family==='cancel'||data.family==='close'||data.family==='replace'){
   if(data.family==='replace')return null; // Original reference binding is unverified.
   const prefix=`${data.family}:`;
   const key=reference?.startsWith(prefix)?reference.slice(prefix.length):null;
   const scoped=data.owner==='execution.unified_finance'&&
     typeof data.account==='string'&&data.account.length>0&&data.account.length<=256&&
     typeof data.installation_id==='string'&&data.installation_id.length>0&&
     data.reference_kind==='idempotency_key'&&data.read_only===true&&
     data.state==='OBSERVED'&&data.quality==='partial'&&data.history==='UNKNOWN'&&
     data.causal_history==='NOT_RECONSTRUCTED';
   if(!scoped||!subjectId(key)||key.length<8)return null;
   if(data.family==='cancel'){
     const operation=isObject(data.operation)?data.operation:undefined;
     return operation?.kind==='cancel'&&operation.operation_id===key
       ?{kind:'cancel_operation',operation_id:key}:null;
   }
   const intent=isObject(data.intent)?data.intent:undefined;
   return intent?.operation==='close'&&intent.idempotency_key===key&&subjectId(intent.intent_id)
     ?{kind:'close_intent',intent_id:intent.intent_id}:null;
 }
 if(data.family==='terminal_release'&&reference?.startsWith('terminal_release:')){
   const id=reference.slice('terminal_release:'.length);
   const operation=isObject(data.operation)?data.operation:undefined;
   const snapshot=operation&&isObject(operation.snapshot)?operation.snapshot:undefined;
   return subjectId(id)&&snapshot?.intent_id===id?{kind:'terminal_release',intent_id:id}:null;
 }
 // The remaining legacy projection is protection cleanup. Do not interpret
 // a new owner family (cancel/replace/close/strategy) as cleanup before its
 // exact identity and durable semantics have a dedicated contract.
 if(data.family!==undefined)return null;
 const operation=isObject(data.operation)?data.operation:undefined;
 const snapshot=operation&&isObject(operation.snapshot)?operation.snapshot:undefined;
 const exactReference=reference===snapshot?.operation_id||reference===snapshot?.intent_id||
   reference===snapshot?.client_order_id;
 return data.state==='OBSERVED'&&subjectId(snapshot?.operation_id)&&exactReference
   ?{kind:'protection_operation',operation_id:snapshot.operation_id}:null;
}
/** One read-only summary over owner evidence, never a reconstructed history.
 * Foreign/failed envelopes must not be promoted to an observed operation.
 */
export function operationTrace(view:'operation'|'research',reference:string|undefined,
 projected:Record<string,Json>):OperationTraceSummary{
 const owner=view==='research'?'research_job_catalog':'trading_engine';
 const data=isObject(projected.data)?projected.data:undefined;
 const job=data&&isObject(data.job)?data.job:undefined;
 const researchRequest=view==='research'&&reference?.startsWith('request:')?reference.slice(8):undefined;
 // A retry legitimately has a different request ID from the original job.
 // Only the Research owner may attest that its bounded lookup matched the
 // exact queried ID. Older Research owners remain valid for the *original*
 // invocation alone; a present but mismatched attestation fails closed.
 const matchedResearchRequest=researchRequest!==undefined&&
   /^[A-Za-z0-9_.:-]{1,128}$/.test(researchRequest)&&
   data?.reference_kind==='request_id'&&data.matched_request_id===researchRequest;
 const originalResearchRequest=researchRequest!==undefined&&
   data?.matched_request_id===undefined&&job?.origin_invocation===researchRequest;
 const bound=view==='research'?data?.state!=='OBSERVED'||
   (job&&typeof job.id==='string'&&job.id.length===64&&/^[a-f0-9]+$/.test(job.id)&&
    (researchRequest!==undefined?(matchedResearchRequest||originalResearchRequest):job.id===reference)):
   !!data&&data.reference===reference&&(!reference?.startsWith('request:')||
    (data.origin_request_id===reference.slice(8)&&
     (data.state==='NOT_OBSERVED'||
      (typeof data.resolved_intent_reference==='string'&&
       /^intent:[a-zA-Z0-9_-]{1,128}$/.test(data.resolved_intent_reference)))));
 const trusted=!['unknown','failed','rejected'].includes(String(projected.status))&&
   data?.schema===(view==='research'
   ?'okx.research-job-diagnostics/v1':'okx.operation-diagnostics/v1')&&!!bound;
 const engineObserved=data?.family==='native_intent'?typeof data.state==='string'&&
   intentStates.has(data.state.toUpperCase()):data?.state==='OBSERVED';
 // Every OBSERVED summary must have a concrete owner-attested domain subject.
 // Mismatched nested IDs (or an absent durable row) are not enough evidence.
 const candidateObserved=!!trusted&&(view==='research'?data?.state==='OBSERVED':engineObserved);
 const subject=traceSubject(view,reference,data,job,!!trusted,!!candidateObserved);
 const observed=candidateObserved&&subject!==null;
 const reason=validReason(projected.reason_code)
   ?projected.reason_code:'OWNER_EVIDENCE_UNAVAILABLE';
 const nativeReason=validReason(data?.reason_code)
   ?data.reason_code:'NOT_RECONSTRUCTED';
 let firstMissing='CORRELATED_OWNER_DIAGNOSTIC';
 let nextAction=view==='research'?'retry_read_only_diagnostic':'trade.status';
 let stage='NOT_EVALUATED';
 let ownerReason=trusted?nativeReason:reason;
 if(trusted&&data){
   if(view==='research'){
     const jobStage=job?jobState(job):undefined;
     stage=observed?(jobStage??'JOB_SNAPSHOT'):'NOT_EVALUATED';
     firstMissing=observed?(jobStage==='queued'||jobStage==='running'
       ?'TERMINAL_RESEARCH_OUTCOME':'FULL_CAUSAL_HISTORY'):'RETAINED_JOB_SNAPSHOT';
     nextAction=observed?(jobStage==='completed'?'research.result':
       jobStage==='queued'||jobStage==='running'?'research.status':
       'inspect_research_job_snapshot'):
       data.reason_code==='AMBIGUOUS_REQUEST_ORIGIN'?'supply_exact_job_id':'retry_read_only_diagnostic';
   }else{
     const operation=isObject(data.operation)?data.operation:undefined;
     const snapshot=operation&&isObject(operation.snapshot)?operation.snapshot:undefined;
     stage=validStage(data.observed_stage)?data.observed_stage:
       validStage(data.stage)?data.stage:validStage(snapshot?.stage)?snapshot.stage:
       observed?'OPERATION_SNAPSHOT':'NOT_EVALUATED';
     const missing=Array.isArray(data.missing_evidence)?data.missing_evidence:[];
     const required=validReason(operation?.required_evidence)?operation.required_evidence:
       typeof operation?.required_evidence==='string'&&
       /^[a-z_]{1,96}$/.test(operation.required_evidence)?operation.required_evidence.toUpperCase():undefined;
     firstMissing=validReason(data.first_unproven_fact)?data.first_unproven_fact:
       validReason(missing[0])?missing[0]:
       validReason(snapshot?.first_unproven_boundary)?snapshot.first_unproven_boundary:
       required??(observed?'FULL_CAUSAL_HISTORY':'ACCOUNT_OPERATION_SNAPSHOT');
     nextAction=validNextAction(data.next_action)?data.next_action:
       validNextAction(operation?.next_action)?operation.next_action:
       validNextAction(snapshot?.next_action)?snapshot.next_action:'trade.status';
     if(!validReason(data.reason_code)&&validReason(snapshot?.reason_code))
       ownerReason=snapshot.reason_code;
   }
 }
 // A schema-less preflight refusal is NOT operation evidence. However, the
 // installed Engine can explicitly reject an explain request without an
 // account before it reaches account-owned diagnostics. Preserve that denial
 // and the missing input without making up a financial state or intent.
 const accountRefusal=!trusted&&view==='operation'&&data?.scope==='engine'&&
   data.stage==='operation'&&data.quality==='partial'&&data.retryable===false&&
   data.reason_code==='ACCOUNT_REQUIRED'&&Array.isArray(data.blockers)&&
   data.blockers.length===1&&data.blockers[0]==='ACCOUNT_REQUIRED';
 if(accountRefusal){
   ownerReason='ACCOUNT_REQUIRED';
   firstMissing='AUTHORIZED_ACCOUNT_AND_OPERATION_REFERENCE';
   nextAction='supply_authorized_account_and_operation_reference';
 }
 return {schema:'okx.operation-trace-summary/v1',owner,
   reference_kind:view==='research'?(reference?.startsWith('request:')?'request_id':'job_id'):
     reference?.startsWith('request:')?'request_id':reference?.startsWith('intent:')?'trade_intent':
     reference?.startsWith('cancel:')||reference?.startsWith('close:')||reference?.startsWith('replace:')
       ?'idempotency_key':reference?.startsWith('terminal_release:')?'terminal_release':'protection_operation',
   diagnostic_request_id:typeof projected.request_id==='string'?projected.request_id:null,
   origin_request_id:trusted&&observed&&view==='research'&&job&&
     typeof job.origin_invocation==='string'?job.origin_invocation:
     trusted&&observed&&view==='operation'&&reference?.startsWith('request:')?reference.slice(8):null,
   job_id:observed&&view==='research'&&job&&typeof job.id==='string'?job.id:null,
   subject,
   state:observed?'OBSERVED':'NOT_EVALUATED',observed_stage:stage,
   first_unproven_fact:firstMissing,reason_code:ownerReason,
   quality:'partial',history:'UNKNOWN',read_only:true,
   next_action:nextAction};
}
function toolResult(value:Json,resultBudgetBytes=NORMAL_RESULT_BYTES,
 trace?:{view:'operation'|'research';reference?:string}):Json{
 const projected=projectNativeResponse(value);
 if(trace)projected.operation_trace=operationTrace(trace.view,trace.reference,projected);
 if(bytes(projected)<=resultBudgetBytes)return baseToolResult(projected);
 const status=projected.status==='unknown'?'unknown':'failed';
 return baseToolResult({request_id:projected.request_id,status,as_of_ms:Date.now(),data:{response_bytes:bytes(projected),response_budget_bytes:resultBudgetBytes},quality:{state:'partial'},warnings:['RESPONSE_BUDGET_EXCEEDED'],reason_code:'RESPONSE_TOO_LARGE',scope:'response',retryable:false,next_action:status==='unknown'?'inspect_exact_intent':'inspect_diagnostics'});
}
function exactKeys(value:Record<string,unknown>,keys:string[]):boolean{
 return Object.keys(value).length===keys.length&&keys.every(key=>Object.hasOwn(value,key));
}
const GRAPH_SIGNAL_REASONS=new Set(['insufficient_warmup','source_unavailable','resource_busy',
 'invalid_input','invalid_graph','evaluation_failed']);
// Graph outcomes use the same finite compiler facts as failed job admission.
 // Only deterministic errors may carry those facts, and the outer reason
 // must agree with the canonical source/graph classification.
function validGraphCompositionDiagnostic(data:Record<string,unknown>,kind:unknown):boolean{
 const diagnostic=data.composition_diagnostic;
 return kind==='error'&&validCompositionDiagnostic(diagnostic)&&
   diagnostic.port_index===undefined&&diagnostic.variant_index===undefined&&
   data.reason===(diagnostic.reason.reason_code==='SOURCE_UNAVAILABLE'?'source_unavailable':'invalid_graph');
}
const GRAPH_PROPOSAL_FIELDS=[
 'schema','strategy_id','strategy_version','instrument','timeframe_ms',
 'graph_sha256','source_sha256','last_closed_ms','available_at_ms',
 'produced_at_ms','observed_bars','signal_known','action',
];
const graphDigest=(value:unknown)=>typeof value==='string'&&/^[0-9a-f]{64}$/.test(value);
function projectGraphCompositionDiagnostic(projected:Record<string,Json>,outcome:Record<string,unknown>):void{
 const data=outcome.data;
 if(!isObject(data)||!validGraphCompositionDiagnostic(data,outcome.kind)||
    !validCompositionDiagnostic(data.composition_diagnostic))return;
 const diagnostic=data.composition_diagnostic;
 projected.diagnostic={stage:'graph_preflight',...diagnostic,field_path:compositionPath(diagnostic.location)};
 projected.next_action='correct_composition';
}
function validGraphProposalAction(data:Record<string,unknown>,input?:Record<string,unknown>):boolean{
 const action=data.action;
 if(typeof data.signal_known!=='boolean'||!isObject(action))return false;
 const held=exactKeys(action,['action'])&&action.action==='hold';
 const targeted=exactKeys(action,['action','position'])&&action.action==='set_target'&&
   typeof action.position==='string'&&['flat','long','short'].includes(action.position);
 if(!held&&!targeted)return false;
 if(!input)return data.signal_known?targeted:held||(targeted&&action.position==='flat');
 const spec=isObject(input.spec)?input.spec:null;
 if(data.signal_known){
   const position=action.position==='long'?1:action.position==='short'?-1:0;
   return targeted&&!!spec&&
     (position===spec.target_if_true||position===spec.target_if_false);
 }
 const missing=spec?.missing;
 return missing==='hold'?held:missing==='flat'&&targeted&&action.position==='flat';
}
function validGraphSignalOutcome(outcome:Record<string,unknown>,input:Record<string,unknown>):boolean{
 if(!exactKeys(outcome,['kind','data'])||!isObject(outcome.data))return false;
 const data=outcome.data;
 if(outcome.kind==='unknown'||outcome.kind==='error')
   return typeof data.reason==='string'&&GRAPH_SIGNAL_REASONS.has(data.reason)&&
    (exactKeys(data,['reason'])||
     exactKeys(data,['reason','composition_diagnostic'])&&validGraphCompositionDiagnostic(data,outcome.kind));
 if(outcome.kind!=='proposal'||!exactKeys(data,GRAPH_PROPOSAL_FIELDS))return false;
 const bars=Array.isArray(input.bars)?input.bars:[];
 const last=bars.at(-1);
 if(data.schema!=='okx.research.graph-proposal/v1'||
   data.strategy_id!==input.strategy_id||data.strategy_version!==input.strategy_version||
   data.instrument!==input.instrument||data.timeframe_ms!==input.timeframe_ms||
   data.available_at_ms!==input.available_at_ms||
   !isObject(last)||data.last_closed_ms!==last.time_ms||
   data.observed_bars!==bars.length||!graphDigest(data.graph_sha256)||!graphDigest(data.source_sha256)||
   typeof data.produced_at_ms!=='number'||!Number.isSafeInteger(data.produced_at_ms)||
   data.produced_at_ms<(data.available_at_ms as number))return false;
 return validGraphProposalAction(data,input);
}
/** Validate a Research-native graph product independently of owner freshness.
 * Transport authentication binds a session; it does not certify decision
 * identity, typed outcomes or risk. This is diagnostic projection only.
 */
function graphSignalToolResult(value:Json,input:Record<string,unknown>):Json{
 const projected=projectNativeResponse(value);
 const fail=():Json=>baseToolResult({request_id:projected.request_id,status:'failed',
   as_of_ms:Date.now(),data:null,quality:'NOT_READY',warnings:[],
   reason_code:'RESEARCH_GRAPH_SIGNAL_OUTCOME_INVALID',scope:'research',retryable:false,
   next_action:'inspect_diagnostics'});
 // Native partial/degraded is not a waiver of DTO validation. Only a genuine
 // transport or native terminal failure may use the generic failure projector.
 if(['failed','unknown','rejected'].includes(String(projected.status)))return toolResult(value);
 if(projected.status!=='completed'&&projected.status!=='partial')return fail();
 if(!isObject(projected.data)||!validGraphSignalOutcome(projected.data,input))return fail();
 if(projected.data.kind==='unknown'||projected.data.kind==='error'||
   (projected.data.kind==='proposal'&&isObject(projected.data.data)&&
    projected.data.data.signal_known===false)){
   projected.status='partial';
   projected.quality={state:'partial'};
   projected.warnings=[];
   projected.reason_code=projected.data.kind==='unknown'?'RESEARCH_GRAPH_SIGNAL_UNKNOWN':
     projected.data.kind==='error'?'RESEARCH_GRAPH_SIGNAL_EVALUATION_ERROR':
     'RESEARCH_GRAPH_SIGNAL_POLICY_FALLBACK';
   projected.scope='research';projected.retryable=false;projected.next_action='inspect_diagnostics';
 }
 projectGraphCompositionDiagnostic(projected,projected.data);
 if(bytes(projected)>NORMAL_RESULT_BYTES)return fail();
 return baseToolResult(projected);
}
type CapturedGraphOutcome='known'|'fallback'|'unknown'|'error'|null;
function capturedGraphOutcome(outcome:unknown,input:Record<string,unknown>,generatedAt:number):CapturedGraphOutcome{
 if(!isObject(outcome)||!exactKeys(outcome,['kind','data'])||!isObject(outcome.data))return null;
 const data=outcome.data;
 if(outcome.kind==='unknown'||outcome.kind==='error'){
   const reasons=outcome.kind==='unknown'
     ?['insufficient_warmup','source_unavailable','resource_busy']
     :['invalid_input','invalid_graph','evaluation_failed','source_unavailable'];
   return typeof data.reason==='string'&&reasons.includes(data.reason)&&
     (exactKeys(data,['reason'])||
      exactKeys(data,['reason','composition_diagnostic'])&&validGraphCompositionDiagnostic(data,outcome.kind))
     ?outcome.kind:null;
 }
 if(outcome.kind!=='proposal'||!exactKeys(data,['schema','source_kind','proposal'])||
    data.schema!=='okx.research.captured-graph-signal-evidence/v1'||
    data.source_kind!=='verified_research_capture'||!isObject(data.proposal))return null;
 return capturedGraphProposal(data.proposal,generatedAt,input);
}
function capturedGraphProposal(proposal:Record<string,unknown>,generatedAt:number,
 input?:Record<string,unknown>):CapturedGraphOutcome{
 const identity=(value:unknown)=>typeof value==='string'&&/^[A-Za-z0-9_.:-]{1,128}$/.test(value);
 if(!exactKeys(proposal,GRAPH_PROPOSAL_FIELDS)||
    proposal.schema!=='okx.research.graph-proposal/v1'||
    (input ? proposal.strategy_id!==input.strategy_id||proposal.strategy_version!==input.strategy_version||
      proposal.instrument!==input.instrument||proposal.timeframe_ms!==input.timeframe_ms :
      !identity(proposal.strategy_id)||!identity(proposal.strategy_version)||
      typeof proposal.instrument!=='string'||!/^[A-Z0-9-]{1,64}$/.test(proposal.instrument)||
      !SUPPORTED_CANDLE_TIMEFRAMES_MS.some(period=>period===proposal.timeframe_ms))||
    !graphDigest(proposal.graph_sha256)||!graphDigest(proposal.source_sha256)||
    !validGraphProposalAction(proposal,input))return null;
 // Research binds the exact digest of the Rust-serialized typed graph.
 // JSON.stringify may encode f64 values differently. The authenticated and
 // request-correlated Research response supplies that digest to Edge.
 const {last_closed_ms:last,available_at_ms:captured,produced_at_ms:produced,observed_bars:count}=proposal;
 const limit=Number(input?.limit??1000),period=Number(proposal.timeframe_ms);
 // All three clocks are on Research's host. The owner checks that acquisition
 // followed admission, using its own clock instead of synchronization to Edge.
 if(typeof count!=='number'||!Number.isSafeInteger(count)||count<1||count>limit||
    (input&&limit>100&&count!==limit)||
    typeof last!=='number'||!Number.isSafeInteger(last)||last<=(count-1)*period||
    typeof captured!=='number'||!Number.isSafeInteger(captured)||last>captured-period||
    typeof produced!=='number'||!Number.isSafeInteger(produced)||produced<captured||produced>generatedAt||
    produced-captured>CAPTURED_GRAPH_NATIVE_WORK_MS)return null;
 return proposal.signal_known?'known':'fallback';
}
const namedReplayRevisionFailure=(detail:unknown):detail is string=>
 detail==='COMPOSITION_REVISIONS_UNAVAILABLE'||detail==='COMPOSITION_REVISION_MISMATCH';
function namedCapturedGraphOutcome(outcome:unknown,input:Record<string,unknown>,
 generatedAt:number,replay:boolean):CapturedGraphOutcome{
 if(!isObject(outcome)||!exactKeys(outcome,['kind','data'])||!isObject(outcome.data))return null;
 const data=outcome.data;
 if(outcome.kind==='unknown'||outcome.kind==='error'){
   const reasons=outcome.kind==='unknown'
     ?['insufficient_warmup','source_unavailable','resource_busy']
     :['invalid_input','invalid_graph','evaluation_failed','source_unavailable'];
   // Native diagnostics contain bounded schema paths, validated identifiers and
   // reason codes. Reject keys or characters outside that diagnostic grammar.
   const detail=data.detail;
   if(namedReplayRevisionFailure(detail)){
     return replay&&outcome.kind==='error'&&data.reason==='invalid_graph'&&
       exactKeys(data,['reason','detail'])?'error':null;
   }
   const validDetail=typeof detail==='string'&&detail.length<=1024&&
     /^[a-zA-Z0-9_:.\[\]@/=, ()-]+$/.test(detail)&&
     /^(?:INVALID_CAPTURED_NAMED_GRAPH_SIGNAL_(?:REPLAY_)?INPUT$|NAMED_GRAPH_ARTIFACT_(?:INVALID|NOT_FOUND|REPLAY_MISMATCH|PUBLISH_FAILED|QUOTA)$|(?:snapshot|spec|named_series|composition|graph_signal)[a-z0-9_.\[\]]*:(?:REQUIRED_0\.\.10000|[A-Z][A-Z_0-9]*)(?::|$))/.test(detail);
   const typed=validGraphCompositionDiagnostic(data,outcome.kind);
   return typeof data.reason==='string'&&reasons.includes(data.reason)&&
    (exactKeys(data,['reason'])||exactKeys(data,['reason','detail'])&&validDetail||
     exactKeys(data,['reason','composition_diagnostic'])&&typed||
     exactKeys(data,['reason','detail','composition_diagnostic'])&&validDetail&&typed)
     ?outcome.kind:null;
 }
 const artifactDigest=(value:unknown)=>typeof value==='string'&&/^sha256:[0-9a-f]{64}$/.test(value);
 if(outcome.kind!=='proposal'||
    !exactKeys(data,['schema','artifact_id','definition_snapshot_sha256','proposal'])||
    data.schema!=='okx.research.captured-named-graph-signal-evidence/v1'||
    !artifactDigest(data.artifact_id)||!artifactDigest(data.definition_snapshot_sha256)||
    (replay?data.artifact_id!==input.artifact_id:
      !isObject(input.snapshot)||data.definition_snapshot_sha256!==input.snapshot.content_sha256)||
    !isObject(data.proposal))return null;
 return capturedGraphProposal(data.proposal,generatedAt,replay?undefined:input);
}
function capturedGraphToolResult(value:Json,input:Record<string,unknown>,named?:{replay:boolean}):Json{
 const projected=projectNativeResponse(value);
 const reasonPrefix=named?'RESEARCH_CAPTURED_NAMED_GRAPH':'RESEARCH_CAPTURED_GRAPH';
 const invalid=()=>baseToolResult({request_id:projected.request_id,status:'failed',
   as_of_ms:Date.now(),data:null,quality:'NOT_READY',warnings:[],
   reason_code:reasonPrefix+'_OUTCOME_INVALID',scope:'research',retryable:false,
   next_action:'inspect_diagnostics'});
 if(isObject(value)&&value.schema==='okx.direct-transport.result/v1'&&validDirectFailure(value))
   return baseToolResult({...projected,scope:'research',next_action:'inspect_diagnostics'});
 if(!isObject(value)||value.schema!=='okx.agent.response/v1'||!validNativeResult(value))return invalid();
 if(value.status==='failed'||value.status==='rejected')
   return baseToolResult({...projected,scope:'research'});
 if(value.status!=='completed'||!['completed','partial'].includes(String(projected.status))||
    projected.data!==value.result)return invalid();
 const generatedAt=Date.parse(value.generated_at);
 const outcome=named?namedCapturedGraphOutcome(value.result,input,generatedAt,named.replay):
   capturedGraphOutcome(value.result,input,generatedAt);
 if(!outcome||value.quality!==(outcome==='known'?(named?.replay?'STALE':'FRESH'):'DEGRADED'))return invalid();
 projected.as_of_ms=generatedAt;
 if(named?.replay&&(outcome==='known'||outcome==='fallback')&&
    isObject(value.result)&&isObject(value.result.data)&&isObject(value.result.data.proposal)){
   const {available_at_ms}=value.result.data.proposal;
   if(typeof available_at_ms!=='number')return invalid();
   projected.as_of_ms=available_at_ms;
 }
 if(named?.replay&&outcome==='known'){
   projected.quality={state:'stale'};
   projected.warnings=['RESEARCH_CAPTURED_NAMED_GRAPH_ARCHIVED_REPLAY'];
 }
 if(outcome!=='known'){
   projected.status=outcome==='error'?'failed':'partial';
   projected.quality={state:outcome==='error'?'not_evaluated':'partial'};
   projected.warnings=[];
   projected.reason_code=reasonPrefix+(outcome==='unknown'?'_UNKNOWN':
     outcome==='error'?'_EVALUATION_ERROR':'_POLICY_FALLBACK');
   projected.scope='research';projected.retryable=false;projected.next_action='inspect_diagnostics';
 }
 if(isObject(value.result)){
   projectGraphCompositionDiagnostic(projected,value.result);
   if(named?.replay&&outcome==='error'&&isObject(value.result.data)&&
      namedReplayRevisionFailure(value.result.data.detail))
     projected.reason_code=value.result.data.detail;
 }
 if(bytes(projected)>NORMAL_RESULT_BYTES)return invalid();
 return baseToolResult(projected);
}
// Read at most one MCP request budget before materializing or parsing JSON.
// Content-Length is not trusted; chunked streams are subject to the same limit.
async function boundedRequestText(request:Request):Promise<string|null>{
 const reader=request.body?.getReader();if(!reader)return '';
 const chunks:Uint8Array[]=[];let length=0;
 try{
  while(true){
   const {done,value}=await reader.read();if(done)break;
   length+=value.byteLength;
   if(length>MAX_BODY_BYTES){await reader.cancel().catch(()=>{});return null;}
   chunks.push(value);
  }
 }finally{reader.releaseLock();}
 const bytes=new Uint8Array(length);let offset=0;
 for(const chunk of chunks){bytes.set(chunk,offset);offset+=chunk.byteLength;}
 return new TextDecoder().decode(bytes);
}
export const mcpApi={async fetch(request:Request,env:Env,ctx:McpContext):Promise<Response>{
 if(!hasMcpScope(ctx))return new Response('insufficient scope',{status:403});
 if(request.method!=='POST')return new Response('method not allowed',{status:405});
 let raw:string|null;
 try{raw=await boundedRequestText(request);}catch{return jsonRpcError(null,-32700,'request body unavailable');}
 if(raw===null)return new Response('request too large',{status:413});
 let parsed:unknown;try{parsed=JSON.parse(raw);}catch{return jsonRpcError(null,-32700,'parse error');}
 if(!isObject(parsed)||parsed.jsonrpc!=='2.0'||typeof parsed.method!=='string')
  return jsonRpcError(null,-32600,'invalid request');
 if(parsed.method==='notifications/initialized')
  return 'id'in parsed?jsonRpcError(null,-32600,'invalid request'):new Response(null,{status:202});
 const validId=parsed.id===null||typeof parsed.id==='string'||
  (typeof parsed.id==='number'&&Number.isSafeInteger(parsed.id));
 if(!validId)return jsonRpcError(null,-32600,'invalid request');
 const rpc=parsed,id=rpc.id as Json;
 if(rpc.method==='initialize')return jsonRpc(id,{protocolVersion:MCP_PROTOCOL_VERSION,capabilities:{tools:{}},serverInfo:{name:'okx-cloudflare-mcp',version:MCP_SERVER_VERSION}});
 if(rpc.method==='ping')return jsonRpc(id,{});
 if(rpc.method==='tools/list'){
  // Fixed, stateless catalog pages keep every strict input schema below the
  // existing 24 KiB response budget. Cursors are opaque and versioned; an
  // unknown or retired cursor is rejected so clients can restart the listing.
  const params=rpc.params;
  if(params!==undefined&&(!isObject(params)||
    Object.keys(params).some(key=>key!=='cursor')||
    ('cursor'in params&&(typeof params.cursor!=='string'||!toolPageCursors.includes(params.cursor)))))
   return jsonRpcError(id,-32602,'invalid tools/list cursor');
  const cursor=isObject(params)?params.cursor:undefined;
  const page=typeof cursor==='string'?toolPageCursors.indexOf(cursor)+1:0;
  const names=toolPagination.pages[page];
  const tools=PUBLIC_TOOLS.filter(tool=>{
   const name=publishedToolName(tool);
   return name!==null&&names.includes(name);
  });
  const nextCursor=toolPageCursors[page];
  return jsonRpc(id,nextCursor===undefined?{tools}:{tools,nextCursor});
 }
 if(rpc.method!=='tools/call')return jsonRpcError(id,-32601,'method not found');
 if(!isObject(rpc.params))return invalidCall(id,{reason_code:'INVALID_TOOL_CALL_PARAMS',
   field_path:'params',expected:'object with name and arguments',
   next_action:'supply_tool_name_and_arguments'},'invalid params');
 const name=rpc.params.name,args=rpc.params.arguments;
 if(typeof name!=='string')return invalidCall(id,{reason_code:'INVALID_TOOL_NAME',
   field_path:'name',expected:'published MCP tool name',next_action:'consult_tools_list'});
 if(!isObject(args))return invalidCall(id,{reason_code:'INVALID_TOOL_ARGUMENTS',
   field_path:'arguments',expected:'object of declared tool arguments',
   next_action:'supply_tool_arguments_object'});
 // Validate the actual public descriptor first. Retired generic "trade"
 // is not a hidden mutation route; trade.execute remains explicitly high-risk.
 const published=PUBLIC_TOOLS.some(tool=>publishedToolName(tool)===name);
 const scopedOwner=name.startsWith('trade.')?'trade':
  name.startsWith('research.')?'research':null;
 const scopedAction=scopedOwner===null?null:name.slice(scopedOwner.length+1);
 const nativeName=scopedOwner??name;
 const nativeArgs=scopedAction===null?args:{...args,action:scopedAction};
 if(name==='strategies'&&isObject(args)&&args.action==='start'&&
    (!('expected_revision' in args)||!('configuration_digest' in args)))
   return invalidCall(id,{reason_code:'STRATEGY_CONFIRMATION_REQUIRED',
     field_path:'arguments',expected:'expected_revision and configuration_digest from strategies.status',
     next_action:'inspect_strategy_status_then_supply_confirmation'},
    'strategy start requires expected_revision and configuration_digest from status');
 if(!published)return invalidCall(id,{reason_code:'UNKNOWN_TOOL',field_path:'name',
   expected:'one of the published tool names',next_action:'consult_tools_list'});
 if(scopedAction!==null&&'action' in args)
   return invalidCall(id,{reason_code:'FORBIDDEN_ACTION_SELECTOR',field_path:'arguments.action',
     expected:'action is selected by the tool name',
     next_action:'omit_action_selector'});
 if(name==='research'&&isScopedResearchAction(args.action))
   return invalidCall(id,{reason_code:'SCOPED_RESEARCH_TOOL_REQUIRED',field_path:'arguments.action',
     expected:'use the published scoped Research tool',
     next_action:'consult_tools_list'});
 if(!validTool(nativeName,nativeArgs)){
   const diagnostic:InvalidToolDiagnostic|undefined=invalidToolDiagnostic(nativeName,nativeArgs)??undefined;
   return invalidCall(id,diagnostic??{reason_code:'INVALID_TOOL_ACTION_PAYLOAD',
     field_path:'arguments',expected:'valid public tool arguments',
     next_action:'review_declared_tool_schema'});
 }
 const edgeRequestId=requestId();
 try{
      if (name === "accounts") {
        if((args.action==="list"||args.action==="status")&&hasOnlyKeys(args,["action","account"])){
          const state=await runtimeFetch(env,"/account-governance");
          if(!configuredGovernance(state))
            return jsonRpc(id,toolResult(publicGovernanceFailure(state)??
              {status:'FAILED',reason:'INVALID_GOVERNANCE_RESULT',data:null,retryable:false}));
          if(args.action==="status"){
            const account=state.accounts.find(a=>isObject(a)&&
              (a.id===args.account||a.account_key===args.account));
            return jsonRpc(id,toolResult(account?{status:'completed',data:{account,readiness:state.readiness as Json,last_admission:state.last_admission as Json}}
              :{status:"FAILED",reason:"ACCOUNT_NOT_FOUND"}));
          }
          return jsonRpc(id,toolResult(state));
        }
        if((args.action==="pause"||args.action==="resume")&&hasOnlyKeys(args,["action","account","expected_revision","idempotency_key"])){
          return jsonRpc(id,toolResult(checkedConfiguredMutation(await runtimeFetch(env,"/account-governance/pause",{method:"POST",
            headers:{"content-type":"application/json"},body:JSON.stringify({account:args.account,
              expected_revision:args.expected_revision,idempotency_key:args.idempotency_key,explicit_pause:args.action==="pause"})}),
              args.account,args.expected_revision,args.action==='pause'?'pause':'resume')));
        }
        if(args.action==="connect"&&hasOnlyKeys(args,["action","alias","label","limits","enabled","credential_ref","idempotency_key"])){
          if(typeof args.alias!=="string"||typeof args.credential_ref!=="string"||typeof args.idempotency_key!=="string"
            ||typeof args.enabled!=="boolean"||!isObject(args.limits))return jsonRpcError(id,-32602,"invalid account connection");
          const request_digest=await sha256Hex(canonical(args));
          const snapshot=await dispatchCorrelated(env,{schema:"okx.agent.request/v1",request_id:edgeRequestId,
            operation:{type:"connect_account",credential_ref:args.credential_ref,alias:args.alias,operation_id:args.idempotency_key,request_digest}});
          if(!isObject(snapshot)||snapshot.status!=="completed")
            return jsonRpc(id,toolResult(snapshot));
          if(!isObject(snapshot.result)||!isObject(snapshot.result.account_key)
            ||snapshot.result.configuration_digest!==request_digest||snapshot.result.alias!==args.alias||snapshot.result.credential_ref!==args.credential_ref
            ||snapshot.result.connect_operation_id!==args.idempotency_key||snapshot.result.account_key.venue!=="okx"
            ||!["real","demo"].includes(String(snapshot.result.account_key.environment))
            ||typeof snapshot.result.account_key.verified_uid!=="string"||!/^[0-9a-f]{64}$/.test(snapshot.result.account_key.verified_uid))
            return jsonRpc(id,toolResult({status:'UNKNOWN',reason:'ACCOUNT_CONNECT_RESULT_UNVERIFIED',
              data:null,retryable:false,next_action:'inspect_exact_account_governance_receipt'}));
          const enrollment={venue:"okx",environment:snapshot.result.account_key.environment,
            uid_fingerprint:snapshot.result.account_key.verified_uid,alias:args.alias,label:args.label??args.alias,
            credential_ref:args.credential_ref,limits:args.limits,enabled:args.enabled,idempotency_key:args.idempotency_key};
          const observedKey="okx:"+snapshot.result.account_key.environment+":"+snapshot.result.account_key.verified_uid;
          const enroll=async()=>{
            const checked=checkedGovernanceMutation(await runtimeFetch(env,"/account-governance/enroll",{method:"POST",
              headers:{"content-type":"application/json"},body:JSON.stringify(enrollment)}),'connected');
            if(isObject(checked)&&checked.status==='FAILED')return checked as Json;
            if(!connectedGovernance(checked)||checked.account.id!==args.alias||
               checked.account.account_key!==observedKey||checked.account.enabled!==args.enabled||
               checked.account.label!==(args.label??args.alias)||
               canonical(checked.account.limits)!==canonical(args.limits))
              return governanceMutationUnknown();
            return checked as Json;
          };
          // One owner, one account. A clean local Windows catalog may be
          // attached to the verified account already held by this same DO.
          // Never reenroll the same venue identity or reset its RiskBook.
          const central=await runtimeFetch(env,"/account-governance");
          if(!configuredGovernance(central))
            return jsonRpc(id,toolResult({status:'UNKNOWN',reason:'ACCOUNT_CONNECT_GOVERNANCE_UNVERIFIED',
              data:null,retryable:false,next_action:'inspect_exact_account_governance_receipt'}));
          const existing=central.accounts.filter((row:unknown)=>isObject(row)&&
            (row.id===args.alias||row.account_key===observedKey));
          if(existing.length){
            const old=existing[0];
            if(existing.length!==1||!isObject(old)||old.id!==args.alias||old.account_key!==observedKey||
              old.uid_fingerprint!==snapshot.result.account_key.verified_uid||old.venue!=="okx"||
              old.environment!==snapshot.result.account_key.environment||old.identity_verified!==true||
              typeof old.enabled!=="boolean"||typeof old.explicit_pause!=="boolean")
              return jsonRpc(id,toolResult({status:"failed",reason_code:"EXISTING_ACCOUNT_IDENTITY_MISMATCH",retryable:false}));
            // Reattachment never enables real trading. Existing limits,
            // strategies and financial data remain under the same DO.
            // The exact original enabled enrollment may be replayed through
            // the DO's existing body-bound durable receipt. A different key
            // still rejects ACCOUNT_ALREADY_CONNECTED; no new risk grant.
            if(args.enabled!==false)
              return jsonRpc(id,toolResult(await enroll()));
            let stopped:Record<string,unknown>=central;
            if(old.enabled===true&&old.explicit_pause!==true){
              const pause=checkedConfiguredMutation(await runtimeFetch(env,"/account-governance/pause",{method:"POST",
                headers:{"content-type":"application/json"},body:JSON.stringify({
                  account:args.alias,expected_revision:central.revision,
                  explicit_pause:true,idempotency_key:args.idempotency_key,
                })}),args.alias,central.revision,'pause');
              if(!configuredGovernance(pause))
                return jsonRpc(id,toolResult(pause));
              stopped=pause;
            }
            const retained=Array.isArray(stopped.accounts)?stopped.accounts.filter((row:unknown)=>isObject(row)&&
              (row.id===args.alias||row.account_key===observedKey)):[];
            const attached=retained[0];
            if(!Number.isSafeInteger(stopped.revision)||retained.length!==1||
              !isObject(attached)||attached.id!==args.alias||attached.account_key!==observedKey||
              attached.uid_fingerprint!==snapshot.result.account_key.verified_uid||attached.identity_verified!==true||
              !(attached.enabled===false||attached.explicit_pause===true)||
              !Array.isArray(stopped.accounts)||stopped.accounts.length!==central.accounts.length)
              return jsonRpc(id,toolResult({status:"failed",reason_code:"EXISTING_ACCOUNT_STOP_UNVERIFIED",retryable:false}));
            return jsonRpc(id,toolResult({status:"CONNECTED",account:attached as Json,configuration:stopped as Json,
              readiness:{state:"not_evaluated"},reattached_existing:true}));
          }
          return jsonRpc(id,toolResult(await enroll()));
        }
        if(args.action==="set_limits"){
          return jsonRpc(id,toolResult(checkedConfiguredMutation(await runtimeFetch(env,"/account-governance/limits",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify(args)}),
            args.account,args.expected_revision,'set_limits',args.limits)));
        }
        return jsonRpcError(id,-32602,"invalid accounts request");
      }

      if(name==='diagnostics'&&args.action==='runtime'){
        // The Durable Object owns the authenticated transport session. Query
        // it directly; never synthesize readiness from a cached Agent reply.
        const observed=await runtimeFetch(env,'/status?probe=1');
        if(!isObject(observed)||observed.schema!=='okx.direct-transport.status/v1'||
          typeof observed.connected!=='boolean'||typeof observed.session_fresh!=='boolean'||
          !['PASS','STALE','OFFLINE'].includes(String(observed.status))){
          return jsonRpc(id,toolResult({status:'failed',data:null,quality:'not_ready',
            reason_code:'INVALID_RUNTIME_STATUS',scope:'transport',retryable:false,
            next_action:'inspect_diagnostics'}));
        }
        const fresh=observed.status==='PASS'&&observed.connected===true&&observed.session_fresh===true;
        // CONTROL verifies the installed file locally. The Worker only proves
        // authenticated WSS freshness and reports Agent identity as untrusted claims.
        return jsonRpc(id,toolResult({status:fresh?'completed':'partial',
          data:{schema:'okx.runtime-status/v1',
            worker_version:MCP_SERVER_VERSION,tool_contract:TOOL_CONTRACT_VERSION,
            release_source_tree:workerReleaseSourceTree(env),
            transport:{schema:'okx.direct-transport.status/v1',status:stringField(observed,'status')??'OFFLINE',connected:observed.connected,
              session_fresh:observed.session_fresh,runtime_id:stringField(observed,'runtime_id')??null,
              runtime_profile:stringField(observed,'runtime_profile')??null,
              connection_generation:numericField(observed,'connection_generation')??null,
              inflight:numericField(observed,'inflight')??null,
              readonly_inflight:numericField(observed,'readonly_inflight')??null,
              normal_inflight:numericField(observed,'normal_inflight')??null,
              readonly_queue_depth:numericField(observed,'readonly_queue_depth')??null,
              readonly_queue_capacity:numericField(observed,'readonly_queue_capacity')??null,
              agent_reported_pid:numericField(observed,'agent_pid')??null,
              agent_reported_binary_sha256:stringField(observed,'agent_binary_sha256')??null,
              agent_reported_incarnation:stringField(observed,'agent_incarnation')??null,
              agent_reported_installation_id:stringField(observed,'installation_id')??null},
            installation_verification:{owner:'WINDOWS_CONTROL',worker_independent_proof:'NOT_PERFORMED'},
            reason_code:fresh?null:'RUNTIME_SESSION_NOT_FRESH'},
          quality:fresh?'fresh':'partial',
          warnings:fresh?[]:['RUNTIME_SESSION_NOT_FRESH']}));
      }
 if(name==='diagnostics'&&args.action==='explain'&&args.view==='research'&&args.reference==='deployment'){
   if(args.account!==undefined||args.cycle_id!==undefined||args.limit!==undefined)
     return jsonRpc(id,toolResult(transportFailure('RESEARCH_OPERATION_FORBIDDEN',false)));
   const observed=await runtimeFetch(env,'/status?probe=1&owner=research');
   if(!isObject(observed)||observed.schema!=='okx.direct-transport.status/v1'||
      observed.owner!=='research'||(observed.connected===true&&observed.runtime_profile!=='research')||
      typeof observed.connected!=='boolean'||typeof observed.session_fresh!=='boolean'||
      !['PASS','STALE','OFFLINE'].includes(String(observed.status)))
     return jsonRpc(id,toolResult({status:'failed',data:null,quality:'not_ready',reason_code:'INVALID_RUNTIME_STATUS'}));
   const edgeFresh=observed.status==='PASS'&&observed.connected===true&&observed.session_fresh===true;
   // Optional CONTROL attestation is an independent, live read-only challenge
   // in the SAME Durable Object. With no dedicated credential configured this
   // remains the historical Edge-only partial response, byte-for-byte in its
   // status/verification semantics and without another DO request.
   const controlConfigured=typeof env.CONTROL_ATTEST_TOKEN_SHA256==='string'&&
     /^[0-9a-f]{64}$/.test(env.CONTROL_ATTEST_TOKEN_SHA256);
   let attestation:Record<string,unknown>|null=null;
   if(controlConfigured&&edgeFresh){
     try {
       const candidate=await runtimeFetch(env,'/attestation/research');
       if(isObject(candidate)&&candidate.schema==='okx.research.attestation/v1')attestation=candidate;
     }catch{
       attestation={reason_code:'CONTROL_ATTEST_UNAVAILABLE'};
     }
   }
   // A challenge may last at most CONTROL_ATTEST_DEADLINE_MS; its host clock
   // may differ from Edge by the existing 3s protocol allowance. A stale or
   // internally contradictory PASS is not independent process evidence.
   const observedAt=attestation?.observed_at_ms;
   const now=Date.now();
   const bound=!!(attestation&&attestation.status==='PASS'&&attestation.reason_code===null&&
     attestation.pid===observed.agent_pid&&
     attestation.active_worker_sha256===observed.agent_binary_sha256&&
     attestation.installed_worker_sha256===observed.agent_binary_sha256&&
     attestation.research_connection_generation===observed.connection_generation&&
     Number.isSafeInteger(attestation.process_generation)&&Number(attestation.process_generation)>0&&
     Number.isSafeInteger(observedAt)&&Number(observedAt)>0&&
     Number(observedAt)>=now-CONTROL_ATTEST_DEADLINE_MS-3_000&&
     Number(observedAt)<=now+3_000);
   const controlReason=bound?null:!controlConfigured?'CONTROL_EVIDENCE_UNAVAILABLE':
     !edgeFresh?'RESEARCH_EDGE_SESSION_NOT_FRESH':
     typeof attestation?.reason_code==='string'&&/^[A-Z0-9_]{1,128}$/.test(attestation.reason_code)
       ?attestation.reason_code:'CONTROL_ATTEST_INVALID_RESPONSE';
   // These fields are authenticated Edge session observations. A PID and SHA
   // carried in a hello frame are claims from that process, not independent
   // installed-image evidence. Only Windows CONTROL can establish that proof.
   return jsonRpc(id,toolResult({status:bound?'completed':'partial',quality:bound?'fresh':'partial',
     warnings:bound?[]:[controlReason!],
     data:{schema:'okx.research.deployment-edge/v1',owner:'research',
       verification:{edge_authenticated_session:edgeFresh?'PASS':'UNVERIFIED',
         control_process_proof:bound?'PASS':controlConfigured?'UNVERIFIED':'NOT_PERFORMED',
         first_unproven_stage:bound?null:edgeFresh?'CONTROL_PID_SHA_GENERATION':'EDGE_AUTHENTICATED_SESSION',
         next_action:bound?null:edgeFresh?'inspect_control_research_status':'inspect_research_connection'},
       edge:{worker_version:MCP_SERVER_VERSION,
       release_source_tree:workerReleaseSourceTree(env),research_transport:{
         schema:'okx.direct-transport.status/v1',owner:'research',status:stringField(observed,'status')??'OFFLINE',
         connected:observed.connected,session_fresh:observed.session_fresh,
         connection_generation:numericField(observed,'connection_generation')??null,
         agent_reported_pid:numericField(observed,'agent_pid')??null,
         agent_reported_binary_sha256:stringField(observed,'agent_binary_sha256')??null,
         agent_reported_incarnation:stringField(observed,'agent_incarnation')??null}},
       control:{status:bound?'verified':'unavailable',
         evidence:bound?'CONTROL_RESEARCH_PROCESS_OBSERVATION':controlConfigured&&edgeFresh?'UNVERIFIED':'NOT_PERFORMED',
         reason_code:controlReason,
         pid:bound?numericField(attestation!,'pid')??null:null,
         active_worker_sha256:bound?stringField(attestation!,'active_worker_sha256')??null:null,
         installed_worker_sha256:bound?stringField(attestation!,'installed_worker_sha256')??null:null,
         process_generation:bound?numericField(attestation!,'process_generation')??null:null}}}));
 }
 if(name==='market'&&args.action==='instruments'){
   return jsonRpc(id,toolResult(await dispatchCorrelated(env,{schema:'okx.agent.request/v1',request_id:edgeRequestId,
     ...RESEARCH_OWNER,
     operation:{type:'find_instruments',asset:args.asset,settle_currency:args.settle_currency??null,instrument_type:null}})));
 }
 if(name==='market'&&args.action==='snapshot'){
   return jsonRpc(id,toolResult(await dispatchCorrelated(env,{schema:'okx.agent.request/v1',request_id:edgeRequestId,
     ...RESEARCH_OWNER,
     operation:{type:'market_overview',instrument:args.instrument}})));
 }
 if(name==='market'&&args.action==='microstructure'){
   return jsonRpc(id,toolResult(await dispatchCorrelated(env,{schema:'okx.agent.request/v1',request_id:edgeRequestId,
     ...RESEARCH_OWNER,
     operation:{type:'market_microstructure',instrument:args.instrument,
       size_contracts:args.size_contracts??null}})));
 }
 if(name==='market'&&args.action==='capabilities'){
   return jsonRpc(id,toolResult(await dispatchCorrelated(env,{schema:'okx.agent.request/v1',request_id:edgeRequestId,
     ...RESEARCH_OWNER,
     operation:{type:'market_capabilities'}}),MAX_BODY_BYTES));
 }
 if(name==='portfolio'&&args.action==='scenario'){
   const {action:scopedAction,...scenario}=args;
   return jsonRpc(id,toolResult(await dispatchCorrelated(env,{schema:'okx.agent.request/v1',request_id:edgeRequestId,
      ...RESEARCH_OWNER,
      operation:{type:'portfolio_scenario',request:scenario}})));
 }
 if(name==='research'&&args.action==='evaluate_graph_signal'){
   // Read-only, bounded Research evidence. Keep the existing Research owner,
   // credentials and session generation; no Engine, account or order route.
   const {action:scopedAction,...request}=args;
   return jsonRpc(id,graphSignalToolResult(await dispatchCorrelated(env,{schema:'okx.agent.request/v1',request_id:edgeRequestId,
     ...RESEARCH_OWNER,
     operation:{type:'evaluate_graph_signal',request}}),request));
 }
 if(name==='research'&&args.action===EVALUATE_CAPTURED_GRAPH_SIGNAL){
   const {action:_action,...request}=args;
   const response=await dispatchCorrelated(env,{schema:'okx.agent.request/v1',request_id:edgeRequestId,
     ...RESEARCH_OWNER,operation:{type:EVALUATE_CAPTURED_GRAPH_SIGNAL,request}});
   return jsonRpc(id,capturedGraphToolResult(response,request));
 }
 if(name==='research'&&
    (args.action===EVALUATE_CAPTURED_NAMED_GRAPH_SIGNAL||args.action===REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL)){
   const {action,...request}=args;
   const response=await dispatchCorrelated(env,{schema:'okx.agent.request/v1',request_id:edgeRequestId,
     ...RESEARCH_OWNER,operation:{type:action,request}});
   return jsonRpc(id,capturedGraphToolResult(response,request,{replay:action===REPLAY_CAPTURED_NAMED_GRAPH_SIGNAL}));
 }
 const {account,...body}=nativeArgs;
 const payload=nativeName==='portfolio'?nativeArgs:nativeName==='diagnostics'?{reference:nativeArgs.reference??null,account:nativeArgs.account??null,view:nativeArgs.view??null,cycle_id:nativeArgs.cycle_id??null,limit:nativeArgs.limit??null}:body;
 const operation={type:nativeName,request:payload};
 const nativeRequestId=edgeRequestId;
 const researchRoute=nativeName==='research'||nativeName==='market'||
   (nativeName==='diagnostics'&&nativeArgs.view==='research')
   ?RESEARCH_OWNER:{};
 const reply=await dispatchCorrelated(env,{schema:'okx.agent.request/v1',request_id:nativeRequestId,
   ...researchRoute,...(typeof account==='string'?{account}:{}),operation});
 return jsonRpc(id,toolResult(reply,
   nativeName==='research'&&nativeArgs.action==='capabilities'?MAX_BODY_BYTES:NORMAL_RESULT_BYTES,
   nativeName==='diagnostics'&&nativeArgs.action==='explain'&&
   (nativeArgs.view==='research'||nativeArgs.view==='operation')
     ?{view:nativeArgs.view,reference:typeof nativeArgs.reference==='string'?nativeArgs.reference:undefined}:undefined));
 }catch(error){
   const research=nativeName==='research'||nativeName==='market'||
     (nativeName==='diagnostics'&&nativeArgs.view==='research')||
     (nativeName==='portfolio'&&nativeArgs.action==='scenario');
   const retentionRead=nativeName==='research'&&
     readOnlyRetention(nativeArgs.action,nativeArgs.operation);
   const retentionMutation=nativeName==='research'&&nativeArgs.action==='retention'&&!retentionRead;
   const mutation=(!retentionRead&&isExecutionMutation(nativeName,nativeArgs.action))||
     (nativeName==='accounts'&&!['list','status'].includes(String(nativeArgs.action)))||
     (nativeName==='market'&&nativeArgs.action==='screen');
   // Structured, fixed-field diagnostic only: do not log exception messages,
   // request payloads, bearer material, account labels or response bodies.
   console.error(JSON.stringify({event:'edge_dispatch_unavailable',request_id:edgeRequestId,
     tool:nativeName,action:String(nativeArgs.action),owner:research?'research':'engine',
     outcome:mutation?'unknown':'failed',
     error_class:error instanceof TypeError?'TypeError':error instanceof SyntaxError?'SyntaxError':
       error instanceof Error?'Error':'non_error'}));
   return jsonRpc(id,toolResult({schema:'okx.direct-transport.result/v1',request_id:edgeRequestId,
     status:mutation?'UNKNOWN':'FAILED',data:null,
     reason:mutation?(retentionMutation?'RESEARCH_RETENTION_OUTCOME_UNKNOWN_RECONCILE_CATALOG':
       research?'RESEARCH_MUTATION_OUTCOME_UNKNOWN_CHECK_JOB':
       'MUTATION_OUTCOME_UNKNOWN_RECONCILE_EXACT_INTENT'):'EDGE_DISPATCH_UNAVAILABLE',
     retryable:!mutation,scope:research?'research':'engine',
     next_action:mutation?(retentionMutation?'inspect_retention_or_collect_dry_run_before_retry':
       research?'inspect_research_job_or_idempotency_receipt':'inspect_exact_intent'):
       'inspect_diagnostics'}));
 }
}};
