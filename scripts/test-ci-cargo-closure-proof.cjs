'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {verify} = require('./ci-cargo-closure-proof.cjs');

const root = path.join(os.tmpdir(), 'ci-head');
const base = path.join(os.tmpdir(), 'ci-base');
const owners = ['okx-trading-engine', 'okx-trade-execution', 'okx-host-controller',
  'okx-host-launcher', 'okx-host-protocol', 'okx-bridge-mcp', 'okx-cli', 'okx-native-finance-check',
  'okx-research-service', 'okx-research', 'okx-strategy-core',
  'okx-ipc-contracts', 'okx-research-protocol', 'okx-research-domain'];
const external = name => `registry+https://github.com/rust-lang/crates.io-index#${name}@1.0.0`;
const edge = (pkg, kind = null, target = null) => ({name: pkg.split('#')[0], pkg,
  dep_kinds: [{kind, target}]});
const dependencies = {
  'okx-trading-engine': [edge('okx-trade-execution'), edge('okx-ipc-contracts'), edge(external('sqlite'))],
  'okx-trade-execution': [edge(external('serde'), 'dev')],
  'okx-host-controller': [edge('okx-host-launcher'), edge('okx-host-protocol'), edge('okx-ipc-contracts')],
  'okx-host-protocol': [edge('okx-ipc-contracts')],
  'okx-bridge-mcp': [edge('okx-host-protocol'), edge('okx-ipc-contracts')],
  'okx-research-service': [edge('okx-research'), edge('okx-strategy-core'), edge('okx-ipc-contracts')],
  'okx-research': [edge('okx-strategy-core')],
  'okx-research-protocol': [edge('okx-research-domain')],
};
function metadata(workspaceRoot = root) {
  const externalNames = ['sqlite', 'serde'];
  const packages = [
    ...owners.map(name => ({id: name, name, version: '0.1.0', source: null,
      manifest_path: path.join(workspaceRoot, 'crates', name, 'Cargo.toml'),
      edition: '2024', rust_version: null, links: null,
      features: {default: []},
      targets: [{name, kind: ['lib'], crate_types: ['lib'], edition: '2024',
        src_path: path.join(workspaceRoot, 'crates', name, 'src', 'lib.rs')}]})),
    ...externalNames.map(name => ({id: external(name), name, version: '1.0.0',
      source: 'registry+https://github.com/rust-lang/crates.io-index',
      checksum: name.repeat(4), manifest_path: path.join(os.tmpdir(), 'registry', name, 'Cargo.toml'),
      features: {}, targets: [{name, kind: ['lib'], crate_types: ['lib'],
        src_path: path.join(os.tmpdir(), 'registry', name, 'src', 'lib.rs')}]})),
  ];
  return {workspace_root: workspaceRoot, workspace_members: owners,
    packages, resolve: {nodes: packages.map(pkg => ({id: pkg.id,
      features: ['default'].filter(f => Object.hasOwn(pkg.features, f)),
      deps: dependencies[pkg.id] ?? []}))}};
}
const files = (...names) => [names.map(filename => ({filename, status: 'modified'}))];
const research = files('crates/okx-research-service/Cargo.toml', 'Cargo.lock');
const host = files('crates/okx-host-controller/Cargo.toml', 'Cargo.lock');
const researchSourceAdditions = ['named_graph', 'named_historical', 'future_research_module'].map(module =>
  ({filename: `crates/okx-research-protocol/src/${module}.rs`, status: 'added'}));
const namedDiff = added => [[added, ...files('crates/okx-research-protocol/src/lib.rs',
  'cloudflare/okx-mcp/src/tools.pagination.json')[0]]];
const head = metadata(), before = metadata(base);

assert.equal(verify(before, head, research, 'research').protected_closures_identical, true);
assert.ok(verify(before, head, research, 'research').protected_roots.includes('okx-bridge-mcp'),
  'RESEARCH_WIRE_MUST_PRESERVE_BRIDGE_MCP_CONSUMER');
assert.equal(verify(before, head, files('crates/okx-research-protocol/src/analytics.rs'),
  'research').protected_closures_identical, true);
assert.equal(verify(before, head, files('crates/okx-research-domain/src/numeric.rs'),
  'research').protected_closures_identical, true);
for (const added of researchSourceAdditions) {
  const diff = namedDiff(added);
  assert.equal(verify(before, head, diff, 'research').protected_closures_identical, true);
  for (const unsafePath of [
    'scripts/check_product_contract.py',
    'scripts/check_ci_native_scope.py',
    'scripts/ci-cargo-closure-proof.cjs',
    'scripts/unknown_checker.py',
  ]) {
    assert.throws(() => verify(before, head,
      [[...diff[0], {filename: unsafePath, status: 'modified'}]], 'research'),
    /MIXED_OR_UNSAFE_CARGO_DIFF/);
  }
  assert.equal(verify(before, head, [[{...added, status: 'removed'}]], 'research')
    .protected_closures_identical, true);
  assert.throws(() => verify(before, head, [[{...added, status: 'modified',
    previous_filename: 'crates/okx-trading-engine/src/research_client.rs'}]], 'research'),
  /CARGO_DIFF_NOT_VERIFIED/);
  assert.throws(() => verify(before, head, [[...diff[0],
    {filename: 'crates/okx-trading-engine/src/main.rs', status: 'modified'}]], 'research'));
  assert.equal(verify(before, head, [[...diff[0],
    {filename: 'crates/okx-research-protocol/src/another_module.rs', status: 'added'}]], 'research')
    .protected_closures_identical, true);
}
// A filename-only list discards GH status and previous_filename provenance;
// it must never stand in for the verified immutable compare API pages.
assert.throws(() => verify(before, head,
  ['crates/okx-research-protocol/src/analytics.rs'], 'research'),
  /CARGO_DIFF_NOT_VERIFIED/);
assert.equal(verify(before, head, files('crates/okx-research-service/Cargo.toml',
  'crates/okx-research-service/src/edge_runtime.rs',
  'crates/okx-research-service/tests/edge_wss.rs'), 'research').protected_closures_identical, true);
assert.equal(verify(before, head, host, 'host-controller').target, 'x86_64-pc-windows-msvc');
const releasePath = 'crates/okx-host-controller/src/artifact/release_github.rs';
assert.equal(verify(before, head, files(releasePath), 'host-controller').protected_closures_identical, true);
assert.throws(() => verify(before, head, files(releasePath, 'crates/okx-trading-engine/src/lib.rs'), 'host-controller'));
const readbackPath = 'crates/okx-host-controller/src/lifecycle_executor/status_readback.rs';
const readback = files(readbackPath, 'docs/windows-installation.md');
assert.equal(verify(before, head, readback, 'host-controller').protected_closures_identical, true);
for (const status of ['added', 'removed'])
  assert.throws(() => verify(before, head, [[{filename: readbackPath, status}]],
    'host-controller'), /CARGO_PROOF_REQUIRES_EXISTING_MODIFIED_OWNER_INPUT/);
for (const file of [
  'crates/okx-host-controller/src/lifecycle_executor.rs',
  'crates/okx-host-controller/src/lifecycle_executor/finance_release.rs',
  'crates/okx-host-controller/src/owner_diagnostics.rs',
  'crates/okx-host-controller/Cargo.toml',
  'Cargo.lock',
  'crates/okx-trading-engine/src/query.rs',
]) assert.throws(() => verify(before, head, files(readbackPath, file), 'host-controller'),
  /MIXED_OR_UNSAFE_CARGO_DIFF/);
const engineConsumesHost = structuredClone(head);
engineConsumesHost.resolve.nodes.find(node => node.id === 'okx-trading-engine')
  .deps.push(edge('okx-host-controller', 'dev'));
assert.throws(() => verify(before, engineConsumesHost, readback, 'host-controller'));
const alreadyConsumesHost = structuredClone(before);
alreadyConsumesHost.resolve.nodes.find(node => node.id === 'okx-trading-engine')
  .deps.push(edge('okx-host-controller', 'dev'));
assert.throws(() => verify(alreadyConsumesHost, engineConsumesHost, readback, 'host-controller'));
assert.equal(verify(before, head, files('crates/okx-host-controller/Cargo.toml', 'Cargo.lock',
  'cloudflare/okx-mcp/src/mcp.ts'), 'host-controller').protected_closures_identical, true);
assert.equal(verify(before, head, files('crates/okx-host-controller/Cargo.toml',
  'crates/okx-host-controller/src/research_supervisor.rs',
  'crates/okx-host-protocol/src/lib.rs'), 'host-controller').protected_closures_identical, true);
assert.equal(verify(before, head, files('crates/okx-host-controller/Cargo.toml',
  'crates/okx-host-controller/tests/research_process.rs',
  'crates/okx-host-protocol/tests/research_wire.rs'), 'host-controller').protected_closures_identical, true);
for (const unsafeHostDiff of [
  files('crates/okx-host-controller/Cargo.toml', 'crates/okx-ipc-contracts/src/lib.rs'),
  files('crates/okx-host-controller/Cargo.toml', 'crates/okx-research-service/src/edge_runtime.rs'),
  files('crates/okx-host-controller/Cargo.toml', 'crates/okx-host-controller/src/research_supervisor.json'),
]) assert.throws(() => verify(before, head, unsafeHostDiff, 'host-controller'),
  /MIXED_OR_UNSAFE_CARGO_DIFF/);
assert.equal(verify(before, head, files('crates/okx-host-launcher/Cargo.toml'),
  'host-launcher').protected_closures_identical, true);

// A valid but unrelated Research version update leaves Engine/host binaries
// unchanged. Different worktree roots must not change the workspace IDs.
const researchOnly = structuredClone(head);
researchOnly.resolve.nodes.find(node => node.id === 'okx-research-service')
  .deps.push(edge(external('serde')));
assert.equal(verify(before, researchOnly, research, 'research').protected_closures_identical, true);

const reject = (mutation, scope = 'research', diff = research) => {
  const changed = structuredClone(head);
  mutation(changed);
  assert.throws(() => verify(before, changed, diff, scope));
};
reject(m => m.resolve.nodes.find(n => n.id === 'okx-trading-engine')
  .features.push('new_feature'));
reject(m => m.resolve.nodes.find(n => n.id === 'okx-trading-engine')
  .deps.push(edge(external('serde'), 'dev')));
reject(m => m.resolve.nodes.find(n => n.id === 'okx-trading-engine')
  .deps[0].dep_kinds[0].target = 'cfg(windows)');
reject(m => m.packages.find(p => p.id === external('sqlite')).checksum = 'other-sha');
reject(m => m.packages.find(p => p.id === 'okx-trade-execution').features.new = ['ipc']);
reject(m => m.packages.find(p => p.id === 'okx-trading-engine').targets[0]
  ['required-features'] = ['instrumented']);
reject(m => m.packages.find(p => p.id === 'okx-trading-engine').targets[0]
  .src_path = path.join(root, 'crates', 'okx-trading-engine', 'src', 'alternate.rs'));
reject(m => m.packages.find(p => p.id === 'okx-research-service').targets[0]
  .src_path = path.join(root, 'crates', 'okx-trading-engine', 'src', 'main.rs'));
reject(m => m.packages.find(p => p.id === 'okx-trading-engine').targets[0]
  .src_path = '../outside.rs');
reject(m => m.packages.find(p => p.id === 'okx-trading-engine').targets[0]
  .src_path = null);
reject(m => m.resolve.nodes.find(n => n.id === 'okx-trading-engine').deps[0].name = 'renamed');
reject(m => m.resolve.nodes.find(n => n.id === 'okx-host-controller')
  .deps.push(edge(external('serde'))));
reject(m => m.resolve.nodes.find(n => n.id === 'okx-trading-engine')
  .deps.push(edge('okx-research')));
reject(m => m.resolve.nodes.splice(m.resolve.nodes.findIndex(n => n.id === 'okx-trading-engine'), 1));
reject(m => m.packages.push({...m.packages[0], id: 'x', source: null}));
reject(m => m.resolve.nodes.find(n => n.id === 'okx-trading-engine').deps[0]
  .dep_kinds = []);
reject(m => m.resolve.nodes.find(n => n.id === 'okx-research-service')
  .deps.push(edge(external('sqlite'))), 'host-controller', host);
reject(m => m.resolve.nodes.find(n => n.id === 'okx-research-service')
  .features.push('research_change'), 'host-controller', host);
reject(m => m.resolve.nodes.find(n => n.id === 'okx-host-protocol')
  .features.push('new_host_wire'), 'research', research);

for (const diff of [
  files('Cargo.lock'),
  files('crates/okx-research-service/Cargo.toml', '.github/workflows/ci.yml'),
  files('crates/okx-research-service/Cargo.toml', 'crates/okx-host-controller/Cargo.toml'),
  files('crates/okx-research-service/Cargo.toml', 'crates/okx-ipc-contracts/src/lib.rs'),
  files('crates/okx-research-service/Cargo.toml', 'crates/okx-research-service/build.rs'),
  files('crates/okx-research-service/Cargo.toml', 'crates/okx-research-service/config/edge_wss.json'),
  files('crates/okx-research-service/Cargo.toml', 'crates/okx-research-service/src/runtime.json'),
  files('crates/okx-research-service/Cargo.toml', 'crates/okx-analysis/README.md'),
  files('crates/okx-research-service/Cargo.toml', 'crates/okx-strategy-core/examples/strategy.rs'),
  [[{filename: 'crates/okx-research-service/Cargo.toml', status: 'renamed', previous_filename: 'x'}]],
  [[{filename: 'crates/okx-research-protocol/src/analytics.rs', status: 'renamed',
    previous_filename: 'crates/okx-trading-engine/src/research_client.rs'}]],
  [[{filename: 'crates/okx-research-protocol/src/analytics.rs', status: 'modified',
    previous_filename: 'crates/okx-trading-engine/src/research_client.rs'}]],
  [[{filename: 'crates/okx-research-protocol/src/analytics.rs', status: 'added'},
    {filename: 'crates/okx-trading-engine/src/research_client.rs', status: 'removed'}]],
  [[{filename: '../Cargo.toml', status: 'modified'}]],
  [[]], [],
]) assert.throws(() => verify(before, head, diff, 'research'));
for (const [scope, pathName] of [
  ['research', 'crates/okx-research-service/Cargo.toml'],
  ['host-controller', 'crates/okx-host-controller/Cargo.toml'],
  ['host-launcher', 'crates/okx-host-launcher/Cargo.toml'],
  ['research', 'Cargo.lock'],
]) {
  const candidate = scope === 'research' && pathName === 'Cargo.lock'
    ? 'crates/okx-research-service/Cargo.toml' : pathName;
  for (const status of ['added', 'removed']) {
    const entries = [{filename: candidate, status: 'modified'}];
    if (candidate === pathName) entries[0].status = status;
    else entries.push({filename: pathName, status});
    assert.throws(() => verify(before, head, [entries], scope),
      /CARGO_PROOF_REQUIRES_EXISTING_MODIFIED_OWNER_INPUT/);
  }
}

const included = structuredClone(head);
included.resolve.nodes.find(n => n.id === 'okx-trading-engine').deps.push(edge('okx-research-service'));
const includedBefore = structuredClone(before);
includedBefore.resolve.nodes.find(n => n.id === 'okx-trading-engine').deps.push(edge('okx-research-service'));
assert.throws(() => verify(includedBefore, included,
  files('crates/okx-research-service/Cargo.toml'), 'research'),
  /EDITED_SOURCE_IN_PROTECTED_CARGO_CLOSURE/);

// A source-only Research protocol change cannot skip Engine if the protocol
// remains in *any* Engine closure, including dev-only test dependencies. This
// explicitly protects the temporary legacy T06–T10 Rust test arrangement.
const legacyBase = structuredClone(before), legacyHead = structuredClone(head);
for (const graph of [legacyBase, legacyHead]) {
  graph.resolve.nodes.find(n => n.id === 'okx-trading-engine')
    .deps.push(edge('okx-research-protocol', 'dev'));
}
for (const source of ['crates/okx-research-protocol/src/analytics.rs',
  'crates/okx-research-domain/src/numeric.rs']) {
  assert.throws(() => verify(legacyBase, legacyHead, files(source), 'research'),
    /EDITED_SOURCE_IN_PROTECTED_CARGO_CLOSURE/);
  // The *transition commit* removing Engine's legacy dev dependency is itself
  // a full Native change. Scope can narrow only on a later exact base/head
  // pair whose protected Engine closure was already independent in both.
  assert.throws(() => verify(legacyBase, head, files(source), 'research'),
    /PROTECTED_WINDOWS_CARGO_CLOSURE_CHANGED:okx-trading-engine/);
  assert.throws(() => verify(before, legacyHead, files(source), 'research'),
    /PROTECTED_WINDOWS_CARGO_CLOSURE_CHANGED:okx-trading-engine/);
}
for (const [owner, kind] of [
  ['okx-trading-engine', 'dev'],
  ['okx-host-controller', 'build'],
  ['okx-host-launcher', 'dev'],
  ['okx-bridge-mcp', null],
  ['okx-native-finance-check', 'dev'],
]) {
  const protectedBase = structuredClone(before), protectedHead = structuredClone(head);
  for (const graph of [protectedBase, protectedHead]) {
    graph.resolve.nodes.find(node => node.id === owner)
      .deps.push(edge('okx-research-protocol', kind));
  }
  for (const added of researchSourceAdditions) {
    const diff = namedDiff(added);
    assert.throws(() => verify(protectedBase, protectedHead, diff, 'research'),
      /EDITED_SOURCE_IN_PROTECTED_CARGO_CLOSURE/);
    assert.throws(() => verify(before, protectedHead, diff, 'research'),
      /PROTECTED_WINDOWS_CARGO_CLOSURE_CHANGED/);
    const removed = [[{...added, status: 'removed'}]];
    assert.throws(() => verify(protectedBase, protectedHead, removed, 'research'),
      /EDITED_SOURCE_IN_PROTECTED_CARGO_CLOSURE/);
  }
}
// Bridge also consumes the IPC contract and participates in Windows Host
// regressions. An Engine-independent Research source cannot skip that consumer
// if its test/dev closure still includes the changing Research protocol.
const bridgeBase = structuredClone(before), bridgeHead = structuredClone(head);
for (const graph of [bridgeBase, bridgeHead]) {
  graph.resolve.nodes.find(n => n.id === 'okx-bridge-mcp')
    .deps.push(edge('okx-research-protocol', 'dev'));
}
for (const source of ['crates/okx-research-protocol/src/analytics.rs',
  'crates/okx-research-domain/src/numeric.rs']) {
  assert.throws(() => verify(bridgeBase, bridgeHead, files(source), 'research'),
    /EDITED_SOURCE_IN_PROTECTED_CARGO_CLOSURE/);
  assert.throws(() => verify(bridgeBase, head, files(source), 'research'),
    /PROTECTED_WINDOWS_CARGO_CLOSURE_CHANGED:okx-bridge-mcp/);
}

const tools = files('crates/okx-bridge-mcp/src/lib.rs', 'crates/okx-cli/Cargo.toml',
  'Cargo.lock', 'cloudflare/okx-mcp/src/runtime_session.ts');
const toolProof = verify(before, head, tools, 'edge-tools');
assert.equal(toolProof.protected_closures_identical, true);
assert.ok(toolProof.protected_roots.includes('okx-native-finance-check'));
for (const owner of toolProof.protected_roots) {
  const changed = structuredClone(head);
  changed.resolve.nodes.find(n => n.id === owner).features.push('changed');
  assert.throws(() => verify(before, changed, tools, 'edge-tools'),
    /PROTECTED_WINDOWS_CARGO_CLOSURE_CHANGED/);
  const old = structuredClone(before), next = structuredClone(head);
  for (const graph of [old, next]) graph.resolve.nodes.find(n => n.id === owner)
    .deps.push(edge('okx-bridge-mcp', 'dev'));
  assert.throws(() => verify(old, next, tools, 'edge-tools'),
    /EDITED_SOURCE_IN_PROTECTED_CARGO_CLOSURE/);
}
for (const extra of ['crates/okx-trading-engine/src/main.rs',
  'crates/okx-ipc-contracts/src/lib.rs', 'crates/okx-cli/build.rs', '.github/workflows/ci.yml']) {
  assert.throws(() => verify(before, head, [tools[0].concat(files(extra)[0])], 'edge-tools'));
}
assert.throws(() => verify(before, head, files('Cargo.lock'), 'edge-tools'));
assert.throws(() => verify(before, head,
  [[{filename: 'crates/okx-bridge-mcp/src/lib.rs', status: 'removed'}]], 'edge-tools'));

console.log('CI_WINDOWS_CARGO_CLOSURE_NEGATIVE_CONTROLS=PASS');
if (process.argv[2]) {
  // The existing dependency-audit already resolved this complete Cargo.lock;
  // also exercise the verifier on real Cargo package/node schema. This does
  // not authorize any scoped CI route or introduce another cargo invocation.
  const actual = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));
  for (const [scope, diff] of [
    ['research', files('crates/okx-research-service/Cargo.toml')],
    ['host-controller', files('crates/okx-host-controller/Cargo.toml')],
    ['edge-tools', tools],
  ]) {
    assert.equal(verify(actual, actual, diff, scope).protected_closures_identical, true);
  }
  console.log('CI_REAL_CARGO_GRAPH_SCHEMA=PASS');

  // Exercise the *actual resolved workspace graph*, not only a synthetic
  // graph. A manifest may change the owner-specific metadata while leaving
  // every protected consumer closure intact. Conversely, even a declaration
  // change in a shared dependency must force the full financial matrix.
  const declaredFeature = (meta, name) => {
    const owners = meta.packages.filter(pkg => pkg.source == null && pkg.name === name);
    assert.equal(owners.length, 1, `CI_REAL_CARGO_OWNER_MISSING:${name}`);
    assert.ok(owners[0].features && typeof owners[0].features === 'object');
    owners[0].features.ci_560_closure_test = [];
  };
  for (const [scope, owner, diff] of [
    ['research', 'okx-research-service', files('crates/okx-research-service/Cargo.toml')],
    ['host-controller', 'okx-host-controller', files('crates/okx-host-controller/Cargo.toml')],
    ['host-launcher', 'okx-host-launcher', files('crates/okx-host-launcher/Cargo.toml')],
  ]) {
    const ownerOnly = structuredClone(actual);
    declaredFeature(ownerOnly, owner);
    assert.equal(verify(actual, ownerOnly, diff, scope).protected_closures_identical, true,
      `CI_REAL_CARGO_OWNER_SCOPING_FAILED:${scope}`);
  }
  for (const shared of ['okx-trading-engine', 'okx-ipc-contracts']) {
    const changedShared = structuredClone(actual);
    declaredFeature(changedShared, shared);
    for (const [scope, diff] of [
      ['research', files('crates/okx-research-service/Cargo.toml', 'Cargo.lock')],
      ['host-controller', files('crates/okx-host-controller/Cargo.toml', 'Cargo.lock')],
    ]) {
      assert.throws(() => verify(actual, changedShared, diff, scope),
        /PROTECTED_WINDOWS_CARGO_CLOSURE_CHANGED/,
        `CI_REAL_CARGO_SHARED_CHANGE_MUST_RUN_NATIVE:${shared}:${scope}`);
    }
  }
  console.log('CI_REAL_CARGO_CLOSURE_POSITIVE_NEGATIVE_CONTROLS=PASS');
}
