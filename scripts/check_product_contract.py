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
TOOL_ORDER = ('accounts', 'strategies', 'market', 'research', 'portfolio', 'diagnostics',
              *('trade.' + action for action in TRADE_ACTIONS))
TOOLS = set(TOOL_ORDER)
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

def check_tool_pages(tools, pagination, expected_names=TOOL_ORDER):
    if (not isinstance(pagination, dict) or set(pagination) != {'cursorPrefix', 'pages'}
            or pagination['cursorPrefix'] != 'v2:p'):
        return ['tools/list cursor contract missing from pagination manifest']
    pages = pagination['pages']
    if (not isinstance(pages, list) or not pages
            or not all(isinstance(page, list) and page for page in pages)
            or [name for page in pages for name in page] != list(expected_names)):
        return ['tools/list pagination lost, reordered, or duplicated a public tool']
    catalog = {tool['name']: tool for tool in tools}
    if set(catalog) != set(expected_names) or len(tools) != len(expected_names):
        return ['tools/list pagination does not match the public catalog']
    errors = []
    for index, names in enumerate(pages, 1):
        page = {'tools': [catalog[name] for name in names]}
        if index < len(pages):
            page['nextCursor'] = f"{pagination['cursorPrefix']}{index + 1}"
        response = {'jsonrpc': '2.0', 'id': 1, 'result': page}
        if len(json.dumps(response, ensure_ascii=False, separators=(',', ':')).encode()) > 24576 - 512:
            errors.append(f'tools/list page {index} exceeds 24 KiB minus 512-byte reserve')
    return errors


def check(root):
    errors=[]
    for base in ['crates/okx-trading-engine/src','crates/okx-trade-execution/src','crates/okx-ipc-contracts/src','crates/okx-host-controller/src','cloudflare/okx-mcp/src']:
        for path in (root/base).rglob('*'):
            if path.suffix not in {'.rs','.ts'} or '.test.' in path.name:continue
            for symbol in check_source(path.read_text(encoding='utf-8-sig')):errors.append(f'{path.relative_to(root)}: obsolete production API {symbol}')
    schema=json.loads((root/'cloudflare/okx-mcp/contracts/tools.schema.json').read_text(encoding='utf-8-sig'))
    tools=schema['tools']
    names = [tool['name'] for tool in tools]
    extensions = [name for name in names if re.fullmatch(r'research\.[a-z][a-z0-9_]{0,63}', name)]
    expected = (*TOOL_ORDER[:4], *extensions, *TOOL_ORDER[4:])
    if names != list(expected) or len(names) != len(set(names)):
        errors.append('public tool set must preserve the core and financial operations; only explicit Research extensions may be added')
    # The live Worker consumes the same manifest. Its transport tests exercise
    # actual cursors and full envelopes while this guard checks the catalog.
    pagination = json.loads((root/'cloudflare/okx-mcp/src/tools.pagination.json').read_text(encoding='utf-8'))
    errors.extend(check_tool_pages(tools, pagination, expected))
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
        elif name in extensions:
            rule=tool['inputSchema']
            if (rule.get('type')!='object' or 'action' in rule.get('properties',{})
                    or 'action' in rule.get('required',[])
                    or ann.get('readOnlyHint') is not False
                    or ann.get('destructiveHint') is not False
                    or ann.get('openWorldHint') is not False):
                errors.append(f'{name}: scoped Research job contract must be closed and non-financial')
            variants=[rule]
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
        definitions=catalog['strategies']['inputSchema'].get('$defs',{})
        def expand(node, seen=()):
            if isinstance(node,list):
                return [expand(value,seen) for value in node]
            if not isinstance(node,dict):
                return node
            if '$ref' in node:
                prefix='#/$defs/'
                ref=node['$ref']
                if (set(node)!={'$ref'} or not isinstance(ref,str) or
                    not ref.startswith(prefix) or ref in seen or
                    ref[len(prefix):] not in definitions):
                    return {}
                return expand(definitions[ref[len(prefix):]],seen+(ref,))
            return {key:expand(value,seen) for key,value in node.items()}
        def integer(lo,hi):
            return {'type':'integer','minimum':lo,'maximum':hi}
        def enum(*values):
            return {'enum':list(values)}
        def strict(properties):
            return {'type':'object','additionalProperties':False,
                    'properties':properties,'required':list(properties)}
        ref=integer(0,31)
        target=enum('hold','flat','long','short')
        legacy=strict({'fast':integer(1,999),'slow':integer(2,1000)})
        steps=[
            strict({'op':enum('close')}),
            strict({'op':enum('lag','return'),'input':ref,'bars':integer(1,999)}),
            strict({'op':enum('rolling_mean'),'input':ref,'period':integer(1,1000)}),
            strict({'op':enum('greater','less','and','or'),'left':ref,'right':ref}),
            strict({'op':enum('not','rising_edge','falling_edge'),'input':ref}),
            strict({'op':enum('greater_bps','less_bps'),'input':ref,
                    'threshold_bps':integer(-2147483648,2147483647)}),
        ]
        plan=strict({
            'steps':{'type':'array','items':{'oneOf':steps},'minItems':1,'maxItems':32},
            'decision':{'oneOf':[
                strict({'condition':ref,'when_true':target,'when_false':target}),
                strict({'long_if':ref,'short_if':ref,'flat_if':ref}),
            ]},
        })
        policy=strict({
            'entry_order':enum('fok'),'exit_order':enum('ioc'),
            'entry_slippage_bps':integer(0,10000),'exit_slippage_bps':integer(0,10000),
            'stop_distance_bps':integer(1,10000),'expires_in_ms':integer(1,30000),
        })
        configured=strict({'rule':{'oneOf':[legacy,plan]},'execution_policy':policy})
        if expand(parameters)!={'oneOf':[legacy,plan,configured]}:
            errors.append('strategies.'+action+' must match strict native rule and policy contracts')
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
        test_names = ('accounts', 'research', 'portfolio', 'trade.preview')
        tools = [{'name': name} for name in test_names]
        pagination = {'cursorPrefix': 'v2:p', 'pages': [['accounts'], ['research'], ['portfolio', 'trade.preview']]}
        assert not check_tool_pages(tools, pagination, test_names)
        for valid_pages in (
            [list(test_names)],
            [['accounts', 'research'], ['portfolio', 'trade.preview']],
            [[name] for name in test_names],
        ):
            assert not check_tool_pages(tools, {**pagination, 'pages': valid_pages}, test_names)
        assert check_tool_pages(tools, {**pagination, 'pages': []}, test_names)
        assert check_tool_pages(tools, {**pagination, 'cursorPrefix': 'legacy:'}, test_names)
        assert check_tool_pages(tools[:-1], pagination, test_names)
        for invalid_pages in (
            [['accounts'], ['research']],
            [['accounts'], ['research'], []],
            [['accounts'], ['research'], ['portfolio']],
            [['accounts'], ['research', 'research'], ['portfolio', 'trade.preview']],
            [['accounts'], ['research'], ['trade.preview', 'portfolio']],
            [['accounts'], ['unknown'], ['portfolio', 'trade.preview']],
        ):
            assert check_tool_pages(tools, {**pagination, 'pages': invalid_pages}, test_names)
        oversized = [tools[0], {**tools[1], 'description': '€' * 8192}, *tools[2:]]
        assert check_tool_pages(oversized, pagination, test_names) == [
            'tools/list page 2 exceeds 24 KiB minus 512-byte reserve',
        ]
        print('PRODUCT_CONTRACT_SELF_TEST=PASS');sys.exit(0)
    errors=check(ROOT)
    for error in errors:print(error,file=sys.stderr)
    print('PRODUCT_CONTRACT='+('FAIL' if errors else 'PASS'));sys.exit(bool(errors))
