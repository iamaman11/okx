#!/usr/bin/env python3
"""Executable contract guard for the clean Engine production surface."""
import argparse
import json
import pathlib
import re
import sys
ROOT = pathlib.Path(__file__).resolve().parents[1]
FORBIDDEN = re.compile(r'\b(?:DurableExecutionLedger|ExecutionLedgerStore|ExecutionRuntimeMode|ProductionTradingPolicy|BeginStrategyPeriod|FinalizeStrategyPeriod|PrepareExecution|SubmitExecution|RecoverReadOnlySelection|SelectAccount|StoredState|sealed_pre_v14)\b')
# A per-action trading interface makes read-only and consequential
# financial operations independently inspectable by the MCP host.
TRADE_ACTIONS = ('preview','execute','status','cancel','close','capabilities','preflight')
CORE_TOOLS = {'accounts','strategies','market','research','portfolio','diagnostics'}
TOOLS = CORE_TOOLS | {'trade.' + action for action in TRADE_ACTIONS}
READ_TRADE = {'preview','status','capabilities','preflight'}
WRITE_TRADE = {'execute','cancel','close'}
def check_source(text):
    return sorted(set(FORBIDDEN.findall(text)))

def closed_strategy_union(schema):
    common = {'idempotency_key', 'instance_id'}

    def action(branch):
        return (
            set(branch) == {'properties', 'required'} and
            'action' in branch['properties'] and
            'action' in branch['required'] and
            'account' not in branch['properties']
        )

    def mutation_group(branch):
        return (
            set(branch) == {'properties', 'required', 'oneOf'} and
            set(branch['properties']) == common and
            set(branch['required']) == common and
            bool(branch['oneOf']) and
            all(action(child) and not common.intersection(child['properties'])
                for child in branch['oneOf'])
        )

    return (
        schema.get('type') == 'object' and
        schema.get('unevaluatedProperties') is False and
        set(schema.get('properties', {})) == {'account'} and
        schema.get('required') == ['account'] and
        bool(schema.get('oneOf')) and
        all(action(branch) or mutation_group(branch) for branch in schema['oneOf'])
    )

def check(root):
    errors=[]
    for base in ['crates/okx-trading-engine/src','crates/okx-trade-execution/src','crates/okx-ipc-contracts/src','crates/okx-host-controller/src','cloudflare/okx-mcp/src']:
        for path in (root/base).rglob('*'):
            if path.suffix not in {'.rs','.ts'} or '.test.' in path.name:continue
            for symbol in check_source(path.read_text(encoding='utf-8-sig')):errors.append(f'{path.relative_to(root)}: obsolete production API {symbol}')
    schema=json.loads((root/'cloudflare/okx-mcp/contracts/tools.schema.json').read_text(encoding='utf-8-sig'))
    tools=schema['tools']
    if {t['name'] for t in tools}!=TOOLS or len(tools)!=len(TOOLS):
        errors.append('public tool set must expose six core tools and seven explicit trade operations')
    # MCP tools/list is standard cursor-paginated. Check actual page envelopes,
    # not an artificial all-tools response which this server never emits.
    # The complete allowlist is still checked above; no schema is truncated.
    first_names=('accounts','strategies','market')
    second_names=('research',)
    third_names=('portfolio','diagnostics')
    first=[t for t in tools if t['name'] in first_names]
    second=[t for t in tools if t['name'] in second_names]
    third=[t for t in tools if t['name'] in third_names or t['name'].startswith('trade.')]
    pages=[{'tools':first,'nextCursor':'v2:p2'},
           {'tools':second,'nextCursor':'v2:p3'},
           {'tools':third}]
    if ([t['name'] for t in first]!=list(first_names) or
        [t['name'] for t in second]!=list(second_names) or
        [t['name'] for t in third]!=[*third_names,*('trade.'+action for action in TRADE_ACTIONS)]):
        errors.append('tools/list pagination lost, reordered, or duplicated a public tool')
    for page in pages:
        response={'jsonrpc':'2.0','id':1,'result':page}
        if len(json.dumps(response,ensure_ascii=False,separators=(',',':')).encode())>24576-512:
            errors.append('tools/list page exceeds 24 KiB minus 512-byte reserve')
    mcp_source=(root/'cloudflare/okx-mcp/src/mcp.ts').read_text(encoding='utf-8-sig')
    if (not all(token in mcp_source for token in (
        "secondCursor='v2:p2'", "thirdCursor='v2:p3'",
        'nextCursor:secondCursor', 'nextCursor:thirdCursor',
        "name==='accounts'", "name==='strategies'", "name==='market'",
        "name==='research'", "name==='portfolio'", "name==='diagnostics'",
        "name.startsWith('trade.')")) or
        'okx.mcp.tools.v1:trade' in mcp_source):
        errors.append('tools/list cursor contract missing from actual transport')
    for tool in tools:
        name=tool['name']
        ann=tool.get('annotations',{})
        if any(type(ann.get(key)) is not bool for key in ('readOnlyHint','destructiveHint','openWorldHint')):
            errors.append(f'{name}: explicit boolean risk annotations required')
        if not tool.get('description') or len(tool['description'])>200:
            errors.append(f'{name}: missing or overly long behavior description')
        if name.startswith('trade.'):
            action=name.split('.',1)[1]
            if ('action' in tool['inputSchema'].get('properties',{}) or
                'action' in tool['inputSchema'].get('required',[])):
                errors.append(f'{name}: caller must not override tool identity with action')
            if (ann.get('readOnlyHint')!=(action in READ_TRADE) or
                ann.get('destructiveHint')!=(action in WRITE_TRADE) or
                ann.get('openWorldHint') is not False):
                errors.append(f'{name}: unsafe or misleading trading risk annotation')
            variants=[tool['inputSchema']]
        else:
            variants=tool['inputSchema'].get('oneOf',[])
            if not variants:errors.append(f'{name}: missing strict action union')
        for variant in variants:
            if (variant.get('additionalProperties') is not False and
                not (name == 'strategies' and closed_strategy_union(tool['inputSchema']))):
                errors.append(f'{name}: action accepts unknown fields')
    # Generated MCP contract must reflect the live Rust strategy v1 and
    # all five read-only research result views (one source, no stale snapshot).
    catalog={t['name']:t for t in tools}
    def variant(tool,action):
        branches = catalog[tool]['inputSchema']['oneOf']
        if tool == 'strategies':
            branches = [child for branch in branches for child in branch.get('oneOf', [branch])]
        return next((v for v in branches if v.get('properties',{}).get('action',{}).get('const')==action),None)
    view=variant('research','result')
    if (view is None or view['properties'].get('view',{}).get('enum')!=
        ['summary','trades','equity','variants','export']):
        errors.append('research.result is missing one or more supported result views')
    for action in ('create','update'):
        rule=variant('strategies',action)
        if rule is None:
            errors.append('strategies.'+action+' missing')
            continue
        parameters=rule['properties'].get('parameters',{})
        if '$ref' in parameters:
            prefix='#/$defs/'
            ref=parameters['$ref']
            parameters=(catalog['strategies']['inputSchema'].get('$defs',{}).get(ref[len(prefix):],{})
                        if isinstance(ref,str) and ref.startswith(prefix) else {})
        params=parameters.get('properties',{})
        if (parameters.get('type')!='object' or
            parameters.get('additionalProperties') is not False or
            parameters.get('required')!=['fast','slow'] or
            params.get('fast',{}).get('minimum')!=1 or
            params.get('fast',{}).get('maximum')!=999 or
            params.get('slow',{}).get('minimum')!=2 or
            params.get('slow',{}).get('maximum')!=1000):
            errors.append('strategies.'+action+' does not match Rust StrategyParametersV1 bounds')
        if action=='create' and rule['properties'].get('version',{}).get('maximum')!=1:
            errors.append('strategies.create must reject unsupported version > 1')
    start=variant('strategies','start') or {}
    start_fields=start.get('properties',{})
    if (not {'expected_revision','configuration_digest'} <= set(start.get('required',[])) or
        start_fields.get('configuration_digest',{}).get('pattern')!='^[0-9a-f]{64}$'):
        errors.append('strategies.start must confirm revision and configuration digest')
    restore=variant('strategies','restore_configuration') or {}
    if not {'expected_revision','source_revision'} <= set(restore.get('required',[])):
        errors.append('strategies.restore_configuration must name current and source revisions')
    return errors
if __name__=='__main__':
    parser=argparse.ArgumentParser();parser.add_argument('--self-test',action='store_true');args=parser.parse_args()
    if args.self_test:
        assert check_source('pub struct ExecutionLedgerStore;')==['ExecutionLedgerStore']
        assert not check_source('pub struct AccountStore;')
        strict = {
            'type':'object', 'unevaluatedProperties':False,
            'properties':{'account':{'type':'string'}}, 'required':['account'],
            'oneOf':[{'properties':{'action':{'const':'start'}},'required':['action']}],
        }
        assert closed_strategy_union(strict)
        assert not closed_strategy_union({**strict, 'unevaluatedProperties': True})
        assert not closed_strategy_union({**strict, 'properties': {'account': {}, 'extra': {}}})
        group = {'properties': {'idempotency_key': {}, 'instance_id': {}},
                 'required': ['idempotency_key', 'instance_id'], 'oneOf': strict['oneOf']}
        assert closed_strategy_union({**strict, 'oneOf': [group]})
        assert not closed_strategy_union({**strict, 'oneOf': [{**group, 'required': ['instance_id']}]})
        print('PRODUCT_CONTRACT_SELF_TEST=PASS');sys.exit(0)
    errors=check(ROOT)
    for error in errors:print(error,file=sys.stderr)
    print('PRODUCT_CONTRACT='+('FAIL' if errors else 'PASS'));sys.exit(bool(errors))
