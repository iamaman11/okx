'use strict';

// One required status (`ci`) checks scoped owners directly. Research Ready v4
// preserves exact provenance after the separately staged CONTROL migration.
const assert = require('node:assert/strict');
const {execFileSync} = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const root = path.join(__dirname, '..', '.github', 'workflows');
const workflows = fs.readdirSync(root).filter(x => /\.ya?ml$/.test(x));
const source = fs.readFileSync(path.join(root, 'ci.yml'), 'utf8').replaceAll('\r\n', '\n');
const componentPublisher = fs.readFileSync(path.join(root, '..', '..', 'scripts', 'publish-accepted-component.sh'), 'utf8').replaceAll('\r\n', '\n');
const researchRelease = fs.readFileSync(path.join(root, '..', '..', 'scripts', 'prepare-research-release.ps1'), 'utf8').replaceAll('\r\n', '\n');
const researchFingerprint = fs.readFileSync(path.join(root, '..', '..', 'scripts',
  'research-cargo-fingerprint-evidence.ps1'), 'utf8').replaceAll('\r\n', '\n');
const researchFingerprintFixture = fs.readFileSync(path.join(root, '..', '..', 'scripts',
  'test-research-cargo-fingerprint-evidence.ps1'), 'utf8').replaceAll('\r\n', '\n');
const trustedCargoFreshness = fs.readFileSync(path.join(root, '..', '..', 'scripts',
  'research-trusted-cargo-freshness.cjs'), 'utf8').replaceAll('\r\n', '\n');
const ipcProcess = fs.readFileSync(path.join(root, '..', '..', 'crates',
  'okx-research-service', 'tests', 'ipc_process.rs'), 'utf8').replaceAll('\r\n', '\n');
const financeCollector = fs.readFileSync(path.join(root, '..', '..', 'crates',
  'okx-native-finance-check', 'src', 'main.rs'), 'utf8').replaceAll('\r\n', '\n');
const mainCacheWriter = "${{ github.ref == 'refs/heads/main' }}";
const warmPrefix = "${{ matrix.profile == 'portable' && 'v1-portable' || matrix.profile == 'tests' && 'v3-rust' || matrix.profile == 'research' && 'v3-research-sccache' || 'v1-rust' }}";
const warmSharedKey = "${{ matrix.profile == 'portable' && 'portable-tests-linux' || matrix.profile == 'research' && 'research-service-windows' || format('trading-engine-{0}-windows', matrix.profile) }}";
// Mixed Research+Host must keep its live transport witnesses in the owner
// runner; Research-only executes them in the separately required IPC runner.
const researchTransportCondition = "needs.component_impact.outputs.component_scope == 'research-host'";
// Unknown/missing manual choices produce an empty matrix (hard CI failure),
// never an implicit two-runner cache warmup.
const selectedCacheMatrix = "        profile: ${{ fromJSON(inputs.cache_profile == 'tests' && '[\"tests\"]' || inputs.cache_profile == 'release' && '[\"release\"]' || inputs.cache_profile == 'research' && '[\"research\"]' || inputs.cache_profile == 'portable' && '[\"portable\"]' || inputs.cache_profile == 'both' && '[\"tests\",\"release\"]' || '[]') }}";
// Full CI requires all four owner cells. Pure Engine changes use only
// Engine/Execution; Clippy remains mandatory in the corresponding owner cell.
const regressionSuites = ['engine', 'host', 'execution', 'research'];
const ownerRegressionMatrix = "        suite: ${{ fromJSON(needs.component_impact.outputs.component_scope == 'engine' && '[\"engine\",\"execution\"]' || '[\"engine\",\"host\",\"execution\",\"research\"]') }}";
const releaseGates = ['engine-finance',
  ...regressionSuites.map(suite => `windows-tests (${suite})`),
  'windows-build'];
// Invoke the real Python GitHub diff planner. A Research resource-policy edit
// needs the existing Host *contract tests*, never the financial Engine jobs;
// incomplete provenance, shared wire and manifest changes still fail closed.
function checkResearchRuntimePolicyPlan() {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'okx-research-policy-'));
  const python = process.platform === 'win32' ? 'python' : 'python3';
  try {
    function plan(entries) {
      const output = path.join(tmp, 'github-output');
      fs.writeFileSync(output, '');
      execFileSync(python, ['-B', 'scripts/check_ci_native_scope.py', '--github-plan'], {
        cwd: path.join(__dirname, '..'),
        env: {...process.env, GITHUB_OUTPUT: output},
        input: JSON.stringify(entries),
        encoding: 'utf8',
      });
      return Object.fromEntries(fs.readFileSync(output, 'utf8').trim().split(/\r?\n/).map(line => {
        const index = line.indexOf('=');
        assert.ok(index > 0, 'INVALID_GITHUB_POLICY_PLAN_OUTPUT');
        return [line.slice(0, index), line.slice(index + 1)];
      }));
    }
    const change = (filename, status = 'modified') => ({filename, status});
    const researchMain = 'crates/okx-research-service/src/main.rs';
    const researchMemory = 'crates/okx-research-service/src/process_memory.rs';
    const researchOther = 'crates/okx-research/src/graph_signal.rs';
    const host = 'crates/okx-host-controller/src/attestor.rs';
    for (const filename of [researchMain, researchMemory]) {
      for (const status of ['added', 'modified']) {
        const result = plan([[change(filename, status)]]);
        assert.equal(result.scope, 'research', 'RESEARCH_RUNTIME_POLICY_MUST_STAY_OWNER_SCOPED');
        assert.equal(result.research_policy_sensitive, 'true', 'RESEARCH_RUNTIME_POLICY_REQUIRES_HOST_CONTRACTS');
        assert.equal(result.diff_verified, 'true');
      }
      const removed = plan([[change(filename, 'removed')]]);
      assert.equal(removed.scope, 'full', 'RESEARCH_RUNTIME_REMOVAL_MUST_FAIL_CLOSED');
      assert.equal(removed.research_policy_sensitive, 'false');
      const forged = plan([[{...change(filename), previous_filename: researchOther}]]);
      assert.equal(forged.scope, 'full', 'RESEARCH_RUNTIME_RENAME_MUST_FAIL_CLOSED');
      assert.equal(forged.research_policy_sensitive, 'false');
    }
    for (const filename of [researchOther, host, 'docs/acceptance/537/historical-graph-replay.md']) {
      const result = plan([[change(filename)]]);
      assert.equal(result.research_policy_sensitive, 'false', 'ORDINARY_OWNER_CANNOT_FORCE_HOST_POLICY');
    }
    const mixedHost = plan([[change(researchMain), change(host)]]);
    assert.equal(mixedHost.scope, 'research-host', 'MIXED_RESEARCH_HOST_MUST_USE_BOTH_OWNERS');
    assert.equal(mixedHost.research_policy_sensitive, 'true');
    const mixedEngine = plan([[change(researchMain),
      change('crates/okx-trading-engine/src/main.rs')]]);
    assert.equal(mixedEngine.scope, 'full', 'MIXED_ENGINE_RESEARCH_MUST_RUN_FINANCIAL_FULL');
    for (const filename of [
      'crates/okx-research-protocol/src/strategy_contract.rs',
      'crates/okx-research-service/Cargo.toml',
      'scripts/check_ci_native_scope.py',
    ]) {
      const result = plan([[change(filename)]]);
      assert.equal(result.scope, 'full', 'SHARED_WIRE_MANIFEST_OR_ROUTER_REQUIRES_FULL_PROOF');
      assert.equal(result.research_policy_sensitive, 'false');
    }
    const unverified = plan([[{filename: researchMain, status: 'renamed', previous_filename: researchOther}]]);
    assert.equal(unverified.scope, 'full');
    assert.equal(unverified.research_policy_sensitive, 'false');
    const empty = plan([]);
    assert.equal(empty.scope, 'full');
    assert.equal(empty.research_policy_sensitive, 'false');
  } finally {
    fs.rmSync(tmp, {recursive: true, force: true});
  }
}
checkResearchRuntimePolicyPlan();
// GitHub REST currently returns the bare workflow path; some GitHub response
// forms append @ref. Both are canonical, but another workflow is never one.
const acceptedWorkflowPath = String.raw`test("^\\.github/workflows/ci\\.yml(@[A-Za-z0-9_][A-Za-z0-9_.-]*(/[A-Za-z0-9_][A-Za-z0-9_.-]*)*)?$")`;
// Exercise the actual three jq predicates embedded in the main reuse shell,
// not a reimplementation of their expected meaning. GitHub's status-filtered
// REST index can be empty for an accepted, successful PR (#635/#637), so this
// fixture emulates the unfiltered response and its untrusted surrounding rows.
function checkAcceptedMainJqFixtures(yaml) {
  const block = yaml.slice(yaml.indexOf('            for lookup_attempt in 1 2 3; do'),
    yaml.indexOf('            echo \'::error title=ACCEPTED_MAIN_READY_UNPROVEN'));
  const merged = block.match(/head_sha="\$\(jq -r --arg main "\$GITHUB_SHA" --arg repo "\$GITHUB_REPOSITORY" '([\s\S]*?)' <<<"\$prs_json"\)"/);
  const runs = block.match(/if ! candidates="[\s\S]*?--jq '([\s\S]*?)'\)"; then/);
  const jobPredicates = [...block.matchAll(/jq -e --argjson run "\$run" --arg head "\$head_sha" '([\s\S]*?)' <<<"\$jobs"/g)];
  const jobs = jobPredicates[0];
  const researchJobs = jobPredicates[1];
  const researchPolicyHostJobs = jobPredicates[2];
  const researchArtifact = block.match(/jq -e --arg name "okx-research-component-\$head_sha" --arg head "\$head_sha" --argjson run "\$run" '([\s\S]*?)' <<<"\$artifacts"/);
  assert.ok(merged && runs && jobs && researchJobs && researchPolicyHostJobs && researchArtifact,
    'MAIN_REUSE_AND_COMPONENT_WITNESS_JQ_SOURCE_MISSING');
  const head = '9a0c5ba8d5d1207d3f647f7f744109ecdb015a2b';
  const main = 'eaeea8dcfdfe7d3d2c140a06191adffd51a87656';
  const repo = 'iamaman11/okx';
  const runId = 46000962599;
  function jq(filter, input, ...args) {
    return execFileSync('jq', ['-r', ...args, filter], {
      input: JSON.stringify(input), encoding: 'utf8'
    }).trim();
  }
  const pr = {merged_at:'2026-11-27T00:00:00Z', merge_commit_sha:main,
    base:{ref:'main'}, draft:false, head:{sha:head,repo:{full_name:repo}}};
  const prArgs = ['--arg','main',main,'--arg','repo',repo];
  assert.equal(jq(merged[1], [pr], ...prArgs), head, 'EXACT_MERGED_READY_PR_ACCEPTED');
  for (const invalid of [
    {...pr,draft:true},
    {...pr,merged_at:null},
    {...pr,merge_commit_sha:'0'.repeat(40)},
    {...pr,base:{ref:'other'}},
    {...pr,head:{...pr.head,repo:{full_name:'untrusted/okx'}}},
  ]) assert.equal(jq(merged[1],[invalid],...prArgs),'','STALE_OR_UNTRUSTED_MERGE_REJECTED');
  assert.equal(jq(merged[1],[pr,pr],...prArgs),'','AMBIGUOUS_MERGED_PR_REJECTED');
  const runFilter = runs[1].replaceAll(String.raw`'"$head_sha"'`,head)
    .replaceAll(String.raw`'"$GITHUB_REPOSITORY"'`,repo);
  const acceptedRun = {id:runId,run_attempt:1,head_sha:head,
    event:'pull_request',status:'completed',conclusion:'success',
    head_repository:{full_name:repo},path:'.github/workflows/ci.yml@refs/pull/637/merge'};
  const wrongRuns = [
    {...acceptedRun,status:'queued'},
    {...acceptedRun,conclusion:'failure'},
    {...acceptedRun,run_attempt:2},
    {...acceptedRun,head_sha:'0'.repeat(40)},
    {...acceptedRun,head_repository:{full_name:'untrusted/okx'}},
    {...acceptedRun,path:'.github/workflows/fake-ci.yml'},
  ];
  assert.equal(jq(runFilter,{workflow_runs:[...wrongRuns,acceptedRun]}),
    runId + '\t1','UNFILTERED_INDEX_SELECTS_ONLY_COMPLETED_FIRST_ATTEMPT_READY');
  assert.equal(jq(runFilter,{workflow_runs:wrongRuns}),'','RACE_AND_RERUN_NEVER_AUTHORIZE_READY');
  const acceptedJobs = [
    {name:'ci',run_id:runId,head_sha:head,run_attempt:1,conclusion:'success'},
    {name:'plan',run_id:runId,head_sha:head,run_attempt:1,conclusion:'success'}
  ];
  function checkJobs(list,totalCount=list.length) {
    return jq(jobs[1],[{total_count:totalCount,jobs:list}],
      '--argjson','run',String(runId),'--arg','head',head);
  }
  assert.equal(checkJobs(acceptedJobs),'true','FIRST_ATTEMPT_SAME_RUN_READY_JOBS_ACCEPTED');
  const altered = [
    acceptedJobs.slice(0,1),
    [...acceptedJobs,{...acceptedJobs[0]}],
    acceptedJobs.map(x=>({...x,run_attempt:2})),
    acceptedJobs.map(x=>({...x,run_id:runId+1})),
    acceptedJobs.map(x=>({...x,head_sha:'0'.repeat(40)})),
    acceptedJobs.map(x=>({...x,conclusion:'skipped'}))
  ];
  for (const list of altered)
    assert.equal(checkJobs(list),'false','FAKE_OR_SECOND_ATTEMPT_JOBS_REJECTED');
  assert.equal(checkJobs(acceptedJobs,99),'false','INCOMPLETE_JOB_PAGINATION_REJECTED');

  // A green aggregate alone does NOT narrow a Research dependency candidate
  // on main. Require the real Windows Research component job and its exact
  // immutable first-attempt archive; otherwise retain the full scope.
  const researchNames = ['architecture-checks', 'dependency-audit', 'cloudflare-mcp',
    'research-tests', 'research-lint', 'research-ipc',
    'research-build'];
  const researchReady = [...acceptedJobs, ...researchNames.map(name => ({
    name,run_id:runId,head_sha:head,run_attempt:1,conclusion:'success'
  }))];
  function checkResearchJobs(list) {
    return jq(researchJobs[1], [{total_count:list.length,jobs:list}],
      '--argjson','run',String(runId),'--arg','head',head);
  }
  assert.equal(checkResearchJobs(researchReady),'true','EXACT_RESEARCH_READY_JOBS_ACCEPTED');
  for (const invalid of [
    researchReady.filter(x => x.name !== 'research-build'),
    researchReady.map(x => x.name === 'research-build' ?
      {...x,conclusion:'skipped'} : x),
    [...researchReady, {...researchReady.at(-1)}],
    researchReady.map(x => ({...x,run_attempt:2})),
  ]) assert.equal(checkResearchJobs(invalid),'false','INCOMPLETE_RESEARCH_PROOF_REJECTED');

  // An accepted main Research-only reuse after a supervisor-policy edit
  // additionally needs the exact successful Host consumer job from that same
  // first-attempt PR run. A normal Research edit must not acquire this job.
  function checkResearchPolicyHostJobs(list) {
    return jq(researchPolicyHostJobs[1], [{total_count:list.length,jobs:list}],
      '--argjson','run',String(runId),'--arg','head',head);
  }
  const hostProof = {name:'control-tests',run_id:runId,head_sha:head,
    run_attempt:1,conclusion:'success'};
  assert.equal(checkResearchPolicyHostJobs([...researchReady,hostProof]),'true',
    'RESEARCH_POLICY_EXACT_PR_HOST_CONSUMER_ACCEPTED');
  for (const invalid of [
    researchReady,
    [...researchReady,{...hostProof,conclusion:'skipped'}],
    [...researchReady,{...hostProof,run_id:runId+1}],
    [...researchReady,{...hostProof,head_sha:'0'.repeat(40)}],
    [...researchReady,hostProof,{...hostProof}],
  ]) assert.equal(checkResearchPolicyHostJobs(invalid),'false',
    'RESEARCH_POLICY_MISSING_DUPLICATE_OR_STALE_HOST_CONSUMER_REJECTED');

  const acceptedArtifact = {id:15239933703,name:`okx-research-component-${head}`,expired:false,
    size_in_bytes:1200,digest:`sha256:${'a'.repeat(64)}`,
    workflow_run:{id:runId,repository_id:1388071566,
      head_repository_id:1388071566,head_sha:head}};
  function checkResearchArtifact(list,totalCount=list.length) {
    return jq(researchArtifact[1], {total_count:totalCount,artifacts:list},
      '--arg','name',acceptedArtifact.name,'--arg','head',head,
      '--argjson','run',String(runId));
  }
  assert.equal(checkResearchArtifact([acceptedArtifact]),'true','RESEARCH_ARTIFACT_WITNESS_ACCEPTED');
  for (const invalid of [
    {...acceptedArtifact,expired:true},
    {...acceptedArtifact,size_in_bytes:0},
    {...acceptedArtifact,id:0},
    {...acceptedArtifact,digest:'sha256:broken'},
    {...acceptedArtifact,name:'unrelated'},
    {...acceptedArtifact,workflow_run:{...acceptedArtifact.workflow_run,id:runId+1}},
    {...acceptedArtifact,workflow_run:{...acceptedArtifact.workflow_run,head_sha:'0'.repeat(40)}},
    {...acceptedArtifact,workflow_run:{...acceptedArtifact.workflow_run,repository_id:1}},
  ]) assert.equal(checkResearchArtifact([invalid]),'false','UNTRUSTED_RESEARCH_ARTIFACT_REJECTED');
  assert.equal(checkResearchArtifact([]),'false','MISSING_RESEARCH_ARCHIVE_REJECTED');
  assert.equal(checkResearchArtifact([acceptedArtifact,acceptedArtifact]),'false',
    'AMBIGUOUS_RESEARCH_ARCHIVE_REJECTED');
  assert.equal(checkResearchArtifact([acceptedArtifact],5),'false',
    'INCOMPLETE_RESEARCH_ARCHIVE_PAGINATION_REJECTED');
}
checkAcceptedMainJqFixtures(source);
const windowsIpcSummary = String.raw`test result: ok\. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;`;
const nativeCacheJobs = [
  ['host_component_release_windows', 'v1-rust', 'trading-engine-release-windows', 'false'],
  ['host_controller_launcher_checks', 'v3-rust', 'trading-engine-tests-windows', 'false'],
  ['trading_engine_acceptance_windows', 'v3-rust', 'trading-engine-tests-windows', 'false'],
  ['trading_engine_isolation_windows', 'v3-rust', 'trading-engine-tests-windows', 'false'],
  ['trading_engine_regressions_windows', 'v3-rust', 'trading-engine-tests-windows', 'false'],
  ['trading_engine_build_windows', 'v1-rust', 'trading-engine-release-windows', 'false'],
  ['research_ipc_windows', 'v3-research-sccache', 'research-service-windows', 'false'],
  ['research_clippy_windows', 'v3-research-sccache', 'research-service-windows', 'false'],
  ['research_service_tests_windows', 'v3-research-sccache', 'research-service-windows', 'false'],
  ['research_component_release_windows', 'v3-research-sccache', 'research-service-windows', 'false'],
  ['trusted_main_cache_prime', warmPrefix, warmSharedKey, mainCacheWriter],
];

// The archive policy is shared by the reader validation and its negative
// controls. Windows test and portable caches retain dependencies only.
function expectedWorkspaceCache(id) {
  if (id === 'trusted_main_cache_prime')
    return "${{ matrix.profile != 'portable' && matrix.profile != 'tests' }}";
  return nativeCacheJobs.some(([job, , shared]) => job === id && shared === 'trading-engine-tests-windows')
    ? 'false' : 'true';
}

function validateFinanceSeedGraph(seed, collector) {
  // The Rust collector owns its package selection. No second accepted list:
  // a changed declaration or mismatched compile-only command fails closed.
  const matches = [...collector.matchAll(/^const PACKAGES: \[&str; (\d+)\] = \[\n((?:    "[a-z0-9-]+",\n)+)\];$/gm)];
  assert.equal(matches.length, 1, 'FINANCE_COLLECTOR_PACKAGE_DECLARATION_INVALID');
  const packages = [...matches[0][2].matchAll(/"([a-z0-9-]+)"/g)].map(match => match[1]);
  assert.equal(packages.length, Number(matches[0][1]), 'FINANCE_COLLECTOR_PACKAGE_COUNT_INVALID');
  assert.equal(new Set(packages).size, packages.length, 'FINANCE_COLLECTOR_PACKAGE_DUPLICATE');
  const commands = seed.split('\n').map(line => line.trim())
    .filter(line => /^cargo test --locked --no-run --lib -p /.test(line)
      && line.includes(' -p okx-trading-engine') && line.includes(' -p okx-trade-execution'));
  const expected = 'cargo test --locked --no-run --lib' + packages.map(p => ' -p ' + p).join('');
  assert.deepEqual(commands, [expected], 'WINDOWS_FINANCE_LIBTEST_GRAPH_MUST_MATCH_COLLECTOR');
}

function validate(yaml, fileNames, publisher = componentPublisher) {
  assert.ok(!fileNames.includes('publish-native-base.yml'), 'SECOND_PUBLICATION_WORKFLOW');
  assert.ok(!fileNames.includes('all26-slice-targeted.yml'), 'RETIRED_FINANCE_WORKFLOW_RESURRECTED');
  const parts = yaml.split(/^jobs:\s*$/m);
  assert.equal(parts.length, 2, 'MALFORMED_CI_JOBS');
  const [header, jobs] = parts;
  assert.match(header, /^name: CI$/m);
  assert.match(header, /^  push:$/m);
  assert.match(header, /^      - main$/m);
  assert.match(header, /^  pull_request:$/m);
  assert.doesNotMatch(header, /^  workflow_run:$/m);
  assert.match(header, /^  workflow_dispatch:$/m);
  // GitHub grants cache-token write authority only to the exact trusted-main
  // manual seed job. Every PR/native owner inherits a read-only cache token,
  // independently of the compiler wrapper's own READ_ONLY setting.
  assert.match(header, /^cache-mode: read$/m, 'GLOBAL_CACHE_TOKEN_MUST_BE_READ_ONLY');
  assert.doesNotMatch(header, /^cache-mode: write$/m);
  assert.match(header, /^      prime_windows_cargo_cache:$/m);
  assert.match(header, /^        default: true$/m);
  assert.match(header, /^      cache_profile:\n        description: 'Select which trusted main Cargo cache to warm'\n        required: true\n        type: choice\n        options: \[tests, release, research, portable, both\]\n        default: both$/m,
    'MANUAL_CACHE_MUST_EXPOSE_ALL_PROFILES_WITH_SAFE_BOTH_DEFAULT');
  assert.doesNotMatch(header, /recover_research_660|RECOVER_660/,
    'COMPLETED_HISTORICAL_RECOVERY_MUST_NOT_RETURN');
  assert.doesNotMatch(header, /^  contents: write$/m);
  assert.match(header, /cancel-in-progress: \$\{\{ github\.event_name == 'pull_request' \}\}/);

  const entries = [...jobs.matchAll(/^  ([a-zA-Z0-9_-]+):\s*$/gm)];
  const map = new Map(entries.map((m, i) => [m[1], jobs.slice(m.index,
    i + 1 < entries.length ? entries[i + 1].index : undefined)]));
  assert.equal(map.size, entries.length, 'DUPLICATE_JOB_ID');
  // Finance, independent regressions and release share a single workflow.
  // The only cache-only job primes exact accepted main, outside the PR gate.
  // Host release and typed contracts run independently. No duplicate CI
  // aggregator or finance runner is permitted.
  assert.ok(map.size <= 21, 'OBSOLETE_JOB_GRAPH_REGRESSION');
  assert.equal((jobs.match(/^    cache-mode: write$/gm) || []).length, 1,
    'SINGLE_TRUSTED_CACHE_TOKEN_WRITER');
  assert.match(map.get('trusted_main_cache_prime') ?? '', /^    cache-mode: write$/m,
    'ONLY_TRUSTED_MAIN_PRIME_CAN_WRITE_GHA_CACHE');
  for (const unused of ['required_classify', 'research_package_proof', 'draft-trading-migration-512',
    'draft-riskbook-migration-510', 'trading_safety_acceptance_windows', 'cloudflare_deploy', 'readonly_observer',
    'production_recovery_promote', 'named_validate', 'all26_windows_targeted', 'required_linux', 'required_windows']) {
    assert.ok(!map.has(unused), `UNNECESSARY_CI_JOB:${unused}`);
  }
  function job(id) {
    assert.ok(map.has(id), `MISSING_JOB:${id}`);
    return map.get(id);
  }
  function namedStep(id, name) {
    const block = job(id);
    const header = `      - name: ${name}\n`;
    const begin = block.indexOf(header);
    assert.ok(begin >= 0, `MISSING_NAMED_STEP:${id}:${name}`);
    const end = block.indexOf('\n      - ', begin + header.length);
    return block.slice(begin, end < 0 ? undefined : end);
  }
  // Cache writes stay on exact accepted main. Tests and shipping builds
  // use separate target caches.
  for (const [id, prefix, shared, save] of nativeCacheJobs) {
    const block = job(id);
    const starts = [...block.matchAll(/^      - uses: Swatinem\/rust-cache@[0-9a-f]{40}(?: #[^\n]+)?$/gm)];
    assert.equal(starts.length, 1, `EXACTLY_ONE_NATIVE_RUST_CACHE:${id}`);
    const end = block.indexOf('\n      - ', starts[0].index + starts[0][0].length);
    const step = block.slice(starts[0].index, end < 0 ? undefined : end);
    const pin = '      - name: Pin Windows compiler cache toolchain inventory\n' +
      (id === 'trusted_main_cache_prime' ? "        if: matrix.profile != 'portable'\n" : '') +
      '        shell: pwsh\n        run: ./scripts/ci-pin-windows-rust.ps1\n';
    assert.equal(block.split(pin).length, 2, `SINGLE_WINDOWS_TOOLCHAIN_PIN:${id}`);
    assert.ok(block.slice(0, starts[0].index).endsWith(pin), `PIN_BEFORE_NATIVE_CACHE:${id}`);
    assert.ok(block.indexOf('toolchain: 1.100.0') < block.indexOf(pin),
      `PIN_AFTER_TOOLCHAIN_INSTALL:${id}`);
    assert.ok(step.split('\n').includes(`          prefix-key: ${prefix}`), `NATIVE_CACHE_GENERATION:${id}`);
    const workspaceCache = expectedWorkspaceCache(id);
    assert.ok(step.split('\n').includes(`          cache-workspace-crates: ${workspaceCache}`), `NATIVE_WORKSPACE_CACHE:${id}`);
    assert.ok(step.split('\n').includes(`          shared-key: ${shared}`), `NATIVE_CACHE_PROFILE:${id}`);
    assert.ok(step.split('\n').includes(`          save-if: ${save}`), `SCOPED_CACHE_WRITER:${id}`);
    assert.match(step, /^          cache-on-failure: false$/m);
    if (['host_component_release_windows', 'host_controller_launcher_checks', 'trading_engine_acceptance_windows', 'trading_engine_isolation_windows',
      'trading_engine_regressions_windows',
      'trading_engine_build_windows', 'research_ipc_windows', 'research_clippy_windows', 'research_service_tests_windows', 'research_component_release_windows'].includes(id)) {
      for (const profile of ['DEV', 'TEST'])
        assert.match(block, new RegExp(`^      CARGO_PROFILE_${profile}_DEBUG: 0$`, 'm'));
    }
  }
  const researchSccacheJobs = ['research_ipc_windows', 'research_clippy_windows', 'research_service_tests_windows',
    'research_component_release_windows'];
  const releaseSccacheJobs = ['trading_engine_build_windows'];
  // Engine finance, isolation and all four independent regression suites read
  // only the trusted-main *test* compile graph; they never share a writable
  // namespace with release or Research owner compilation.
  const windowsTestSccacheJobs = ['host_controller_launcher_checks', 'trading_engine_acceptance_windows',
    'trading_engine_isolation_windows', 'trading_engine_regressions_windows'];
  const sccacheJobs = [...researchSccacheJobs, ...releaseSccacheJobs, ...windowsTestSccacheJobs,
    'rust_tests_linux', 'trusted_main_cache_prime'];
  for (const [id, block] of map) {
    if (!sccacheJobs.includes(id)) {
      assert.doesNotMatch(block, /sccache-action|SCCACHE_GHA_RW_MODE|RUSTC_WRAPPER=sccache/,
        `SCCACHE_UNRELATED_OWNER_FORBIDDEN:${id}`);
      continue;
    }
    const expectedInstances = id === 'trusted_main_cache_prime' ? 4 : 1;
    assert.equal((block.match(/mozilla-actions\/sccache-action@fc920bf0ec8de6ee65d409111f7ec508035751ba/g) || []).length,
      expectedInstances, `EXACT_PINNED_OWNER_SCCACHE:${id}`);
    assert.equal((block.match(/^          version: v0\.18\.0$/gm) || []).length, expectedInstances,
      `PINNED_SCCACHE_BINARY:${id}`);
    assert.match(block, /actions\/github-script@ed597411d8f924073f98dfc5c65a23a2325f34cd/,
      `PINNED_CACHE_TOKEN_EXPORTER:${id}`);
    assert.match(block, /core\.exportVariable\('ACTIONS_RESULTS_URL'/);
    assert.match(block, /core\.exportVariable\('ACTIONS_RUNTIME_TOKEN'/);
    assert.match(block, /SCCACHE_GHA_ENABLED=on/);
    assert.match(block, /RUSTC_WRAPPER=sccache/);
    assert.match(block, /sccache --show-stats/);
    if (releaseSccacheJobs.includes(id)) {
      assert.match(block, /continue-on-error: true # Cache observability must not change release acceptance/,
        `RELEASE_SCCACHE_STATS_MUST_NOT_VETO_ACCEPTANCE:${id}`);
    } else {
      assert.match(block, /continue-on-error: true # (?:Cache|Rust regression coverage)/,
        `SCCACHE_STATS_MUST_NOT_VETO_ACCEPTANCE:${id}`);
    }
    if (id === 'trusted_main_cache_prime') {
      assert.match(block, /SCCACHE_GHA_VERSION=okx-research-sccache-v1/);
      assert.match(block, /SCCACHE_GHA_VERSION=okx-windows-release-sccache-v1/);
      assert.match(block, /SCCACHE_GHA_VERSION=okx-windows-test-sccache-v1/);
      assert.match(block, /if: matrix\.profile == 'research'\n        id: research-sccache/,
        'RESEARCH_PROFILE_INSTALLS_ONLY_RESEARCH_WRITER');
      assert.match(block, /if: matrix\.profile == 'release'\n        id: prime-release-sccache/,
        'RELEASE_PROFILE_INSTALLS_ONLY_RELEASE_WRITER');
      assert.match(block, /if: matrix\.profile == 'tests'\n        id: prime-test-sccache/,
        'TEST_PROFILE_INSTALLS_ONLY_TEST_WRITER');
      assert.match(block, /UNTRUSTED_RESEARCH_SCCACHE_WRITER/);
      assert.match(block, /UNTRUSTED_RELEASE_SCCACHE_WRITER/);
      assert.match(block, /UNTRUSTED_TEST_SCCACHE_WRITER/);
      assert.match(block, /UNTRUSTED_PORTABLE_SCCACHE_WRITER/);
      assert.match(block, /SCCACHE_GHA_VERSION=okx-portable-sccache-v1/);
      assert.match(block, /if: matrix\.profile == 'portable'\n        id: prime-portable-sccache/);
      assert.match(block, /SCCACHE_GHA_RW_MODE=READ_WRITE/);
      assert.doesNotMatch(block, /SCCACHE_GHA_RW_MODE=READ_ONLY/);
    } else if (id === 'rust_tests_linux') {
      assert.match(block, /SCCACHE_GHA_VERSION=okx-portable-sccache-v1/);
      assert.match(block, /SCCACHE_GHA_RW_MODE=READ_ONLY/);
      assert.doesNotMatch(block, /SCCACHE_GHA_RW_MODE=READ_WRITE/);
      assert.match(block, /if: github\.event_name == 'pull_request'\n        id: portable-sccache/);
      assert.ok(block.includes('test "$(git rev-parse HEAD)" = "$EXPECTED_HEAD"'));
    } else if (releaseSccacheJobs.includes(id)) {
      assert.match(block, /SCCACHE_GHA_VERSION=okx-windows-release-sccache-v1/,
        `RELEASE_SCCACHE_OWN_NAMESPACE:${id}`);
      assert.doesNotMatch(block, /SCCACHE_GHA_VERSION=okx-research-sccache-v1/,
        `NO_RESEARCH_CACHE_CROSS_OWNER:${id}`);
      assert.match(block, /SCCACHE_GHA_RW_MODE=READ_ONLY/,
        `PR_RELEASE_MUST_NOT_WRITE_COMPILER_CACHE:${id}`);
      assert.doesNotMatch(block, /SCCACHE_GHA_RW_MODE=READ_WRITE/);
    } else if (windowsTestSccacheJobs.includes(id)) {
      assert.match(block, /SCCACHE_GHA_VERSION=okx-windows-test-sccache-v1/,
        `WINDOWS_TEST_SCCACHE_OWN_NAMESPACE:${id}`);
      assert.doesNotMatch(block, /SCCACHE_GHA_VERSION=okx-(?:research|windows-release)-sccache-v1/,
        `NO_RELEASE_OR_RESEARCH_CACHE_IN_TEST_OWNER:${id}`);
      assert.match(block, /SCCACHE_GHA_RW_MODE=READ_ONLY/,
        `PR_WINDOWS_TEST_MUST_NOT_WRITE_COMPILER_CACHE:${id}`);
      assert.doesNotMatch(block, /SCCACHE_GHA_RW_MODE=READ_WRITE/);
    } else {
      assert.match(block, /SCCACHE_GHA_VERSION=okx-research-sccache-v1/);
      assert.doesNotMatch(block, /SCCACHE_GHA_VERSION=okx-windows-release-sccache-v1/,
        `NO_RELEASE_CACHE_CROSS_OWNER:${id}`);
      assert.match(block, /SCCACHE_GHA_RW_MODE=READ_ONLY/,
        `PR_RESEARCH_MUST_NOT_WRITE_COMPILER_CACHE:${id}`);
      assert.doesNotMatch(block, /SCCACHE_GHA_RW_MODE=READ_WRITE/);
    }
  }
  // Compile-cache authority is step-local. A PR read-only namespace elsewhere
  // in the job cannot mask a WRITE grant on the actual release reader step.
  const releaseReader = namedStep('trading_engine_build_windows',
    'Enable read-only Windows release compiler cache');
  assert.match(releaseReader, /^        if: github\.event_name == 'pull_request'$/m);
  assert.match(releaseReader, /\$expected = '\$\{\{ github\.event\.pull_request\.head\.sha \}\}'/);
  assert.match(releaseReader, /\$expected -cnotmatch '\^\[0-9a-f\]\{40\}\$'/);
  assert.match(releaseReader, /\(git rev-parse HEAD\)\.Trim\(\) -cne \$expected/);
  assert.match(releaseReader, /\(git rev-parse 'HEAD\^\{tree\}'\)\.Trim\(\) -cne \(git rev-parse "\$\{expected\}\^\{tree\}"\)\.Trim\(\)/);
  assert.match(releaseReader, /throw 'UNTRUSTED_RELEASE_SCCACHE_READER'/);
  assert.match(releaseReader, /SCCACHE_GHA_VERSION=okx-windows-release-sccache-v1/);
  assert.match(releaseReader, /SCCACHE_GHA_RW_MODE=READ_ONLY/);
  assert.doesNotMatch(releaseReader, /READ_WRITE|okx-research-sccache-v1/);
  const releaseWriter = namedStep('trusted_main_cache_prime',
    'Enable trusted main Windows release compiler cache writer');
  assert.match(releaseWriter, /^        if: matrix\.profile == 'release'$/m);
  for (const guard of [
    "'${{ github.event_name }}' -cne 'workflow_dispatch'",
    "'${{ github.ref }}' -cne 'refs/heads/main'",
    "'${{ matrix.profile }}' -cne 'release'",
    "'${{ inputs.prime_windows_cargo_cache }}' -cne 'true'",
    "'${{ needs.component_impact.outputs.build_required }}' -cne 'false'",
    "'${{ needs.component_impact.outputs.reason }}' -cne 'merged tree exactly matches successful PR head tree'",
    "(git rev-parse HEAD).Trim() -cne $mainHead",
    "(git rev-parse 'HEAD^{tree}').Trim() -cne (git rev-parse \"${mainHead}^{tree}\").Trim()",
    '@(git status --porcelain).Count -ne 0',
    "throw 'UNTRUSTED_RELEASE_SCCACHE_WRITER'",
    'SCCACHE_GHA_VERSION=okx-windows-release-sccache-v1',
    'SCCACHE_GHA_RW_MODE=READ_WRITE',
  ]) assert.ok(releaseWriter.includes(guard), `RELEASE_WRITER_TRUST_PROOF_MISSING:${guard}`);
  assert.doesNotMatch(releaseWriter, /READ_ONLY|okx-research-sccache-v1/);
  const releaseSeed = namedStep('trusted_main_cache_prime',
    'Prime Windows release compiler cache from trusted main');
  assert.match(releaseSeed, /^        if: matrix\.profile == 'release'$/m);
  // PR #749: exact rust-cache hit needs a fresh compiler invocation, while
  // rustc still sees the same ordinary target directory as a future PR.
  const releaseClean = `          if ('\${{ steps.prime-cache.outputs.cache-hit }}' -ceq 'true') {
            cargo clean --release
            if ($LASTEXITCODE -ne 0) { throw 'CACHE_SEED_RELEASE_CLEAN_FAILED' }
          }`;
  assert.ok(releaseSeed.includes(releaseClean),
    'EXACT_CARGO_HIT_MUST_CLEAN_ONLY_RELEASE_OUTPUTS_WITH_FAIL_CLOSED_GUARD');
  assert.equal((releaseSeed.match(/^\s*cargo clean --release$/gm) || []).length, 1,
    'TRUSTED_SEED_MUST_NOT_CLEAN_RELEASE_OUTSIDE_EXACT_HIT_GUARD');
  assert.doesNotMatch(releaseSeed, /\$env:CARGO_TARGET_DIR\s*=|Remove-Item|rd \/s/,
    'TRUSTED_RELEASE_SEED_MUST_KEEP_CANONICAL_CARGO_TARGET_PATH');
  // Prime the exact Engine-only Cargo graph before broad four-owner feature
  // unification; a broad first build gives different compiler cache keys.
  const engineSeed = '          cargo build --locked --release -p okx-trading-engine --timings';
  const allOwnersSeed = '          cargo build --locked --release -p okx-trading-engine -p okx-host-controller -p okx-host-launcher -p okx-research-service';
  const engineOffset = releaseSeed.indexOf('\n' + engineSeed + '\n');
  const allOwnersOffset = releaseSeed.indexOf('\n' + allOwnersSeed + '\n');
  assert.ok(engineOffset > 0 && allOwnersOffset > engineOffset,
    'TRUSTED_RELEASE_SEED_MUST_PRIME_EXACT_ENGINE_ONLY_CARGO_SELECTION_FIRST');
  assert.ok(releaseSeed.slice(engineOffset, allOwnersOffset).includes(
    "if ($LASTEXITCODE -ne 0) { throw 'CACHE_SEED_ENGINE_ONLY_BUILD_FAILED' }"),
  'TRUSTED_ENGINE_ONLY_SEED_MUST_FAIL_CLOSED');
  const engineTelemetry = releaseSeed.indexOf('$engineStats = @(& sccache --show-stats --stats-format=json 2>&1)');
  assert.ok(engineTelemetry > engineOffset && engineTelemetry < allOwnersOffset,
    'ENGINE_ONLY_SCCACHE_STATS_MUST_PRECEDE_BROAD_FOUR_OWNER_BUILD');
  const telemetryBlock = releaseSeed.slice(engineTelemetry, allOwnersOffset);
  assert.match(telemetryBlock, /ENGINE_ONLY_RELEASE_CACHE_STATS=\$\(\$engineStats -join ''\)/);
  assert.match(telemetryBlock, /ENGINE_ONLY_RELEASE_CACHE_STATS_UNAVAILABLE/);
  assert.doesNotMatch(telemetryBlock, /\bthrow\b|\bexit\s+\d/,
    'CACHE_TELEMETRY_FAILURE_MUST_NOT_CHANGE_RELEASE_ACCEPTANCE');
  assert.match(releaseSeed, /cargo build --locked --release -p okx-trading-engine -p okx-host-controller -p okx-host-launcher -p okx-research-service/);
  assert.doesNotMatch(releaseSeed, /\bif:.*cache-hit|gh release|actions\/upload-artifact/,
    'TRUSTED_RELEASE_SCCACHE_SEED_MUST_COMPILE_EVEN_ON_RESTORED_CARGO_TARGET');

  // The PR jobs compiling Native financial, process isolation and regression
  // witnesses may *read* trusted Windows test objects, but they must never
  // become a cache writer, switch to another owner's namespace or validate
  // a merge-ref checkout instead of the exact PR head/tree.
  for (const id of windowsTestSccacheJobs) {
    const reader = namedStep(id, 'Enable read-only Windows test compiler cache');
    assert.match(reader, /^        if: github\.event_name == 'pull_request'$/m,
      `WINDOWS_TEST_READER_ONLY_ON_PR:${id}`);
    for (const guard of [
      "'${{ github.event.pull_request.head.sha }}'",
      '(git rev-parse HEAD).Trim()',
      "git rev-parse 'HEAD^{tree}'",
      'UNTRUSTED_TEST_SCCACHE_READER',
      'SCCACHE_GHA_VERSION=okx-windows-test-sccache-v1',
      'SCCACHE_GHA_RW_MODE=READ_ONLY',
      'RUSTC_WRAPPER=sccache',
    ]) assert.ok(reader.includes(guard), `WINDOWS_TEST_READER_TRUST_PROOF_MISSING:${id}:${guard}`);
    assert.doesNotMatch(reader, /READ_WRITE|okx-research-sccache-v1|okx-windows-release-sccache-v1/,
      `WINDOWS_TEST_PR_CACHE_AUTHORITY_ISOLATED:${id}`);
    const stats = namedStep(id, 'Windows test compiler cache statistics');
    assert.match(stats, /sccache --show-stats/, `WINDOWS_TEST_CACHE_STATS:${id}`);
    assert.match(stats, /continue-on-error: true/,
      `WINDOWS_TEST_CACHE_STATS_NONBLOCKING:${id}`);
  }
  const testWriter = namedStep('trusted_main_cache_prime',
    'Enable trusted main Windows test compiler cache writer');
  assert.match(testWriter, /^        if: matrix\.profile == 'tests'$/m);
  for (const guard of [
    "'${{ github.event_name }}' -cne 'workflow_dispatch'",
    "'${{ github.ref }}' -cne 'refs/heads/main'",
    "'${{ matrix.profile }}' -cne 'tests'",
    "'${{ inputs.prime_windows_cargo_cache }}' -cne 'true'",
    "'${{ needs.component_impact.outputs.build_required }}' -cne 'false'",
    "'${{ needs.component_impact.outputs.reason }}' -cne 'merged tree exactly matches successful PR head tree'",
    '(git rev-parse HEAD).Trim()',
    "git rev-parse 'HEAD^{tree}'",
    '@(git status --porcelain).Count -ne 0',
    'UNTRUSTED_TEST_SCCACHE_WRITER',
    'SCCACHE_GHA_VERSION=okx-windows-test-sccache-v1',
    'SCCACHE_GHA_RW_MODE=READ_WRITE',
  ]) assert.ok(testWriter.includes(guard), `WINDOWS_TEST_WRITER_TRUST_PROOF_MISSING:${guard}`);
  assert.doesNotMatch(testWriter, /READ_ONLY|okx-research-sccache-v1|okx-windows-release-sccache-v1/);
  const testSeed = namedStep('trusted_main_cache_prime',
    'Prime Windows debug/test compiler cache from trusted main');
  assert.match(testSeed, /^        if: matrix\.profile == 'tests'$/m);
  validateFinanceSeedGraph(testSeed, financeCollector);
  assert.match(testSeed, /cargo build --locked -p okx-research-service --bin okx-research-service --features test-isolated-singleton/,
    'WINDOWS_ISOLATION_RESEARCH_SINGLETON_GRAPH_MUST_BE_SEEDED');
  assert.match(testSeed, /cargo build --locked -p okx-research-service --bin okx-research-load-fixture --features test-fixture/,
    'WINDOWS_ISOLATION_LOAD_FIXTURE_GRAPH_MUST_BE_SEEDED');
  const regressionPackages = "foreach ($package in @('okx-trading-engine','okx-trade-execution','okx-host-controller','okx-host-launcher','okx-host-protocol','okx-bridge-mcp')) {";
  assert.ok(testSeed.includes(regressionPackages), 'WINDOWS_REGRESSION_SEED_MUST_COVER_EXACT_PACKAGES');
  assert.match(job('host_controller_launcher_checks'), /^      CARGO_INCREMENTAL: 0$/m,
    'HOST_ONLY_TEST_COMPILER_PROFILE_MUST_MATCH_SEED');
  for (const command of [
    'cargo clippy --locked -p okx-host-protocol -p okx-host-launcher -p okx-host-controller -p okx-bridge-mcp --all-targets -- -D warnings',
    'cargo test --locked --no-run -p okx-host-protocol -p okx-host-launcher -p okx-host-controller -p okx-bridge-mcp',
  ]) assert.ok(testSeed.includes(command), 'WINDOWS_HOST_ONLY_SEED_MUST_MATCH_GROUPED_GRAPH:' + command);
  assert.match(testSeed, /cargo test --locked --no-run -p \$package/,
    'WINDOWS_REGRESSION_SEED_MUST_USE_INDIVIDUAL_DEFAULT_TARGETS');
  assert.match(testSeed, /cargo test --locked --no-run -p okx-research-protocol -p okx-strategy-core -p okx-research/,
    'WINDOWS_RESEARCH_REGRESSION_GRAPH_MUST_BE_SEEDED');
  assert.match(testSeed, /cargo clippy --locked -p okx-trading-engine -p okx-trade-execution --all-targets -- -D warnings/,
    'WINDOWS_ENGINE_ONLY_CLIPPY_GRAPH_MUST_BE_SEEDED');
  assert.doesNotMatch(testSeed, /cargo test --locked --no-run --all-targets/,
    'WINDOWS_SEED_MUST_NOT_USE_UNMATCHED_FEATURE_UNION');
  for (const line of testSeed.split('\n').filter(line => /^\s*cargo test /.test(line))) {
    assert.ok(line.includes('--no-run'), 'WINDOWS_SEED_MUST_NOT_EXECUTE_TESTS');
  }
  assert.doesNotMatch(testSeed, /gh release|actions\/upload-artifact/,
    'TRUSTED_TEST_SEED_MUST_NOT_PUBLISH_OR_INSTALL');
  for (const name of [
    'Trusted Windows test compiler cache statistics',
    'Trusted Research compiler cache statistics',
    'Trusted Windows release compiler cache statistics',
  ]) {
    const stats = namedStep('trusted_main_cache_prime', name);
    assert.match(stats, /continue-on-error: true/,
      `TRUSTED_SCCACHE_STATISTICS_MUST_NOT_VETO_COMPILATION:${name}`);
    assert.match(stats, /sccache --show-stats/,
      `TRUSTED_SCCACHE_STATISTICS_MUST_BE_OBSERVABLE:${name}`);
  }

  // Short stable job display names are the only accepted Ready-v4 status roster.
  const classify = job('component_impact');
  assert.match(classify, /^    name: plan$/m);
  assert.equal((yaml.match(/python3 -B scripts\/check_ci_native_scope\.py --self-test/g) || []).length, 1,
    'CI_CLASSIFIER_SELF_TEST_MUST_RUN_ONCE');
  assert.match(classify, /python3 -B scripts\/test_verify_host_component_release\.py/,
    'HOST_COMPONENT_STRICT_BYTE_NEGATIVE_TESTS_MUST_RUN_ON_FULL_BOOTSTRAP');
  assert.match(classify, /component_scope: \$\{\{ steps.classify.outputs.component_scope \|\| steps.proven_scope.outputs.scope \}\}/);
  assert.match(classify,
    /research_policy_sensitive: \$\{\{ steps\.file_scope\.outputs\.research_policy_sensitive \}\}/,
    'VERIFIED_DIFF_POLICY_FLAG_MUST_REACH_ALL_CONSUMERS');
  assert.match(classify,
    /case '\$\{\{ steps\.file_scope\.outputs\.research_policy_sensitive \}\}' in true\|false\) ;; \*\)/,
    'MISSING_OR_UNVERIFIED_RESEARCH_POLICY_FLAG_MUST_FAIL_CLOSED');
  assert.match(classify,
    /if \[\[ '\$\{\{ steps\.file_scope\.outputs\.research_policy_sensitive \}\}' == true \]\] &&\s+! jq -e --argjson run "\$run" --arg head "\$head_sha"/,
    'ACCEPTED_MAIN_RESEARCH_POLICY_REQUIRES_PR_HOST_WITNESS');
  assert.match(classify, /ACCEPTED_MAIN_RESEARCH_POLICY_HOST_UNPROVEN/,
    'ACCEPTED_MAIN_CANNOT_REUSE_RESEARCH_POLICY_WITHOUT_HOST_WITNESS');
  assert.match(classify,
    /select\(\.name == "control-tests" and \.conclusion == "success"\)\] \| length\) == 1/,
    'RESEARCH_MAIN_REUSE_HOST_WITNESS_MUST_BE_UNIQUE_AND_SUCCESSFUL');
  assert.match(classify, /python3 -B scripts\/check_ci_native_scope\.py --github-plan/);
  assert.ok(classify.includes('CARGO_PROOF=ALL_TARGET_CLOSURE_CHANGED_OR_UNVERIFIED; scope=full'));
  assert.ok(classify.includes('ACCEPTED_MAIN_COMPONENT_SCOPE=edge-tools; exact first-attempt owner witness'));
  assert.ok(classify.includes('ACCEPTED_MAIN_HOST_COMPONENT_SCOPE; exact first-attempt PR component witness'));
  assert.ok(classify.includes('ACCEPTED_MAIN_HOST_ARTIFACT_UNPROVEN'));
  assert.ok(classify.includes('okx-host-component-$head_sha'));
  assert.ok(classify.includes('EDGE_TOOLS_PROTECTED_CLOSURES_IDENTICAL'));
  assert.match(classify, /plan_args\+=\(--allow-dependency-candidate\)/);
  assert.match(classify,
    /elif \[\[ "\$FORCED_PUSH" != true \]\]; then\s+base="\$BEFORE_SHA"[\s\S]*?if \[\[ "\$\{\{ github\.ref \}\}" == 'refs\/heads\/main' \]\]; then\s+plan_args\+=\(--allow-dependency-candidate\)/,
    'MAIN_PUSH_RESEARCH_CANDIDATE_MUST_BE_COMPUTED_BEFORE_PROOF');
  assert.match(classify, /if: github.event_name == 'pull_request' && github.event.pull_request.draft != true && steps.file_scope.outputs.manifest_candidate != 'none'/);
  assert.match(classify, /git fetch --no-tags --depth=1 origin "\$BASE_SHA"/);
  assert.match(classify, /git worktree add --detach "\$base" "\$BASE_SHA"/);
  assert.equal((classify.match(/cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc/g) || []).length, 2);
  assert.match(classify, /node scripts\/ci-cargo-closure-proof.cjs "\$temp\/base.json" "\$temp\/head.json"/);
  assert.match(classify, /if \[\[ -n '\$\{\{ steps.cargo_closure.outputs.scope \}\}' \]\]; then/);
  assert.match(classify, /scope="\$\{\{ steps.proven_scope.outputs.scope \}\}"/);
  assert.match(classify, /compare\/\$base\.\.\.\$CHECKED_HEAD/);
  assert.match(classify, /\.commits\[-1\]\.sha == \$head/);
  assert.match(classify, /"\$merge_tree" == "\$head_tree"/,
    'TRUSTED_MAIN_REASON_REQUIRES_INDEPENDENT_GITHUB_TREE_EQUALITY');
  assert.ok(classify.includes(acceptedWorkflowPath), 'MAIN_REUSE_MUST_MATCH_EXACT_CI_WORKFLOW_PATH');
  assert.match(classify, /\.status == "completed" and \.conclusion == "success" and \.run_attempt == 1/,
    'UNREVIEWED_RERUN_CANNOT_AUTHORIZE_MAIN_REUSE');
  assert.doesNotMatch(classify, /-f status=(?:completed|success)/,
    'GITHUB_ACTIONS_STATUS_FILTER_CAN_HIDE_SUCCESSFUL_READY_RUNS');
  assert.match(classify, /\.head_repository\.full_name ==/, 'MAIN_REUSE_REQUIRES_HEAD_REPOSITORY');
  assert.match(classify, /\.merge_commit_sha == \$main/, 'MAIN_REUSE_REQUIRES_EXACT_MERGE_SHA');
  assert.match(classify, /\.head\.repo\.full_name == \$repo/, 'MAIN_REUSE_REQUIRES_MERGED_PR_REPOSITORY');
  assert.match(classify, /\(\.\[0\]\.total_count == \(\$jobs \| length\)\)/,
    'MAIN_REUSE_JOB_PAGINATION_MUST_BE_COMPLETE');
  assert.match(classify, /all\(\$jobs\[\]; \.run_id == \$run and \.head_sha == \$head and \.run_attempt == 1\)/,
    'MAIN_REUSE_JOBS_MUST_MATCH_FIRST_ATTEMPT_HEAD');
  for (const name of ['ci', 'plan']) {
    assert.ok(classify.includes('select(.name == "' + name + '")] | length == 1'),
      'MAIN_REUSE_UNIQUE_REQUIRED_JOB:' + name);
    assert.ok(classify.includes('select(.name == "' + name + '" and .conclusion == "success")] | length == 1'),
      'MAIN_REUSE_SUCCESS_REQUIRED_JOB:' + name);
  }
  assert.match(classify, /ACCEPTED_MAIN_READY_UNPROVEN/, 'MAIN_REUSE_UNKNOWN_MUST_FAIL_CLOSED');
  assert.match(classify, /ACCEPTED_MAIN_COMPONENT_SCOPE=research/, 'EXACT_RESEARCH_WITNESS_CAN_NARROW_MAIN');
  assert.match(classify, /steps.file_scope.outputs.manifest_candidate \}\}' == research/, 'PR_DEPENDENCY_CANDIDATE_REQUIRED_FOR_MAIN_SCOPE');
  assert.match(classify, /\.workflow_run.head_repository_id == 1388071566/, 'RESEARCH_ARCHIVE_EXACT_REPO_WITNESS');
  assert.match(classify, /for lookup_attempt in 1 2 3; do/, 'MAIN_REUSE_BOUNDED_INDEX_RETRY');
  assert.match(classify, /engine\|host-controller\|host-launcher\) edge_required="\$\{\{ steps\.file_scope\.outputs\.edge_changed \}\}"/);
  assert.match(classify, /research\|research-host\) edge_required=true/,
    'MIXED_RESEARCH_HOST_MUST_KEEP_CLOUDFLARE_MCP_REQUIRED');
  assert.doesNotMatch(classify, /engine\|research-host\|host-controller\|host-launcher\)/,
    'ADDING_HOST_CANNOT_DISABLE_RESEARCH_MCP_CONTRACTS');
  assert.doesNotMatch(classify, /pulls\/\$PR_NUMBER\/files|prepare-research-release\.ps1/);
  assert.match(classify, /"research_only=true" >> "\$GITHUB_OUTPUT"/);
  assert.match(classify, /native_proof=RESEARCH_OWNER_ONLY/);
  const draft = job('draft-component-tests');
  assert.match(draft, /^    name: draft-checks$/m);
  assert.match(draft, /needs: component_impact/);
  assert.match(draft, /DRAFT_CHECKS: \$\{\{ needs\.component_impact\.outputs\.draft_checks \}\}/);
  assert.match(draft, /check_p0\.py --checks "\$DRAFT_CHECKS"/);
  assert.doesNotMatch(draft, /check_p0\.py --base|fetch-depth: 0/);
  const audit = job('dependency-audit');
  assert.match(audit, /needs: component_impact/);
  assert.match(audit, /if: >-\n      needs\.component_impact\.outputs\.build_required == 'true' &&/,
    'AUDIT_REQUIRED_FOR_FRESH_READY_AND_UNVERIFIED_MAIN_ONLY');
  assert.match(audit, /!contains\(fromJSON\('\["docs","cloudflare"\]'\), needs\.component_impact\.outputs\.component_scope\)/);
  const research = job('research_service_tests_windows');
  const researchClippy = job('research_clippy_windows');
  const researchIpc = job('research_ipc_windows');
  const researchComponent = job('research_component_release_windows');
  assert.match(audit, /node scripts\/test-research-trusted-cargo-freshness\.cjs/,
    'TRUSTED_CARGO_FRESHNESS_NEGATIVE_FIXTURES_REQUIRED');
  assert.doesNotMatch(trustedCargoFreshness, /TRUSTED_MAIN_SEED/,
    'CARGO_MTIME_MUST_NOT_USE_STALE_HARDCODED_SEED');
  assert.match(trustedCargoFreshness, /const provenance = readProvenance\(root\)/);
  assert.match(trustedCargoFreshness, /RESEARCH_CACHE_PROVENANCE_TREE_MISMATCH/);
  assert.match(trustedCargoFreshness, /RESEARCH_CACHE_PROVENANCE_TRACKED/);
  assert.match(trustedCargoFreshness, /CACHE_SOURCE_PROVENANCE_MISSING/);
  const sourceWriter = namedStep('trusted_main_cache_prime',
    'Bind new Research Cargo cache to exact trusted source');
  assert.match(sourceWriter, /^        if: matrix\.profile == 'research' && steps\.prime-cache\.outputs\.cache-hit != 'true'$/m);
  assert.ok(sourceWriter.includes('node scripts/research-trusted-cargo-freshness.cjs record "head=${{ github.sha }}"'));
  assert.ok(job('trusted_main_cache_prime').indexOf('Bind new Research Cargo cache to exact trusted source') >
    job('trusted_main_cache_prime').indexOf('RESEARCH_CACHE_SEED_RELEASE_BUILD_FAILED'));
  assert.ok(job('trusted_main_cache_prime').includes("cache-directories: ${{ matrix.profile == 'research' && '.okx-research-cache-provenance' || '' }}"));
  assert.match(trustedCargoFreshness, /target', profile, 'build', name/,
    'CARGO100_UNIT_FINGERPRINTS_REQUIRED');
  assert.match(trustedCargoFreshness, /checkoutBlobMatches\(fs\.readFileSync\(abs\), info\.sha\)/,
    'CARGO_MTIME_DISK_BYTES_MUST_MATCH_PR_TREE_WITH_ONLY_CHECKOUT_CRLF');
  assert.match(trustedCargoFreshness, /gitBlobHash\(normalized\.subarray\(0, written\)\) === expected/,
    'CARGO_MTIME_CRLF_MUST_REPRODUCE_EXACT_GIT_BLOB');
  assert.match(trustedCargoFreshness, /'\.gitattributes'/,
    'CARGO_MTIME_GIT_ATTRIBUTES_MUST_STAY_TRUSTED');
  assert.match(trustedCargoFreshness, /file\.mtimeMs <= anchor\.newest/,
    'CHANGED_SOURCE_MUST_BE_NEWER_THAN_ALL_CACHED_UNITS');
  for (const [id, cacheId, label, profile, buildLabel] of [
    ['research_ipc_windows', 'research-ipc-cache', 'IPC', 'debug', 'All ten real Research child IPC process tests'],
    ['research_clippy_windows', 'research-cache', 'Clippy', 'debug', 'Fresh standalone Research Clippy and Rust formatting'],
    ['research_service_tests_windows', 'research-cache', 'owner', 'debug', 'Fresh Research Clippy and Rust formatting'],
    ['research_component_release_windows', 'research-release-cache', 'release', 'release', 'Build self-contained Research-only Windows component'],
  ]) {
    const block = job(id);
    assert.match(block, /^          cache-directories: \.okx-research-cache-provenance$/m,
      'RESEARCH_CACHE_SOURCE_MUST_TRAVEL_IN_SAME_ARCHIVE:' + id);
    const marker = `      - name: Retain only byte-identical Research ${label} Cargo fingerprints`;
    const start = block.indexOf(marker);
    const cache = block.indexOf('uses: Swatinem/rust-cache@');
    const build = block.indexOf(`      - name: ${buildLabel}`);
    assert.ok(cache >= 0 && start > cache && build > start,
      `TRUSTED_MTIME_MUST_FOLLOW_RESTORE_AND_PRECEDE_BUILD:${id}`);
    assert.equal(block.split(marker).length, 2, `TRUSTED_MTIME_ONLY_ONE_STEP:${id}`);
    const step = block.slice(start, block.indexOf('\n      - ', start + marker.length));
    assert.match(step, /OKX_RESEARCH_PR_SHA: \$\{\{ github\.event\.pull_request\.head\.sha \}\}/);
    assert.match(step, /OKX_RESEARCH_ONLY: \$\{\{ needs\.component_impact\.outputs\.research_only \}\}/);
    assert.ok(step.includes(`"profile=${profile}"`), `TRUSTED_MTIME_WRONG_PROFILE:${id}`);
    assert.ok(step.includes(`"cacheHit=\${{ steps.${cacheId}.outputs.cache-hit }}"`),
      `TRUSTED_MTIME_REQUIRES_EXACT_CACHE_HIT:${id}`);
    assert.match(step, /if \(\$LASTEXITCODE -ne 0\) \{ exit \$LASTEXITCODE \}/,
      `TRUSTED_MTIME_FAILURE_MUST_BLOCK_BUILD:${id}`);
  }
  for (const [id, block] of map) {
    if (['research_ipc_windows', 'research_clippy_windows', 'research_service_tests_windows', 'research_component_release_windows'].includes(id)) continue;
    if (id === 'trusted_main_cache_prime') {
      assert.equal((block.match(/node scripts\/research-trusted-cargo-freshness\.cjs record/g) || []).length, 1);
      continue;
    }
    assert.doesNotMatch(block, /node scripts\/research-trusted-cargo-freshness\.cjs/,
      `TRUSTED_MTIME_FORBIDDEN_IN_UNRELATED_JOB:${id}`);
  }
  assert.match(research, /& \.\/scripts\/test-research-cargo-fingerprint-evidence\.ps1/,
    'RESEARCH_OWNER_MUST_EXECUTE_SYNTHETIC_FINGERPRINT_PARSER');
  assert.doesNotMatch(researchIpc, /test-research-cargo-fingerprint-evidence\.ps1/);
  assert.doesNotMatch(researchComponent, /test-research-cargo-fingerprint-evidence\.ps1/);
  assert.match(researchFingerprintFixture, /RESEARCH_FINGERPRINT_SYNTHETIC_PARSER=PASS/);
  assert.match(researchFingerprintFixture, /FsStatusOutdated/);
  assert.match(researchFingerprintFixture, /StaleItem\(ChangedFile/);
  assert.match(researchFingerprintFixture, /StaleItem\(MissingFile/);
  assert.match(researchFingerprintFixture, /StaleItem\(FailedToReadMetadata/);
  assert.match(researchFingerprintFixture, /StaleDepFingerprint/);
  assert.match(researchFingerprintFixture, /StaleItem\(Unknown/);
  assert.match(researchFingerprintFixture, /UnitDependencyInfoChanged/);
  assert.match(researchFingerprintFixture, /fingerprint error for okx-research-service/);
  assert.match(researchFingerprintFixture, /fingerprint error for untrusted-other/);
  assert.match(researchFingerprintFixture, /fingerprint error for okx-research v0\.1\.0/);
  assert.match(researchFingerprintFixture, /checking a different unit/);
  assert.match(researchFingerprintFixture, /RESEARCH_FINGERPRINT_REASON_CLASSIFICATION_MISMATCH/);
  assert.match(researchFingerprintFixture, /RESEARCH_FINGERPRINT_CARGO100_ANCHOR_NOT_FOUND/);
  assert.match(researchFingerprintFixture, /RESEARCH_FINGERPRINT_LEGACY_ANCHOR_MISLABELED/);
  // Cargo fingerprint logging cannot be configured at job scope, because
  // Swatinem/rust-cache includes env variables in its key. Four commands
  // only get bounded INFO logs after cache restoration, and raw traces may
  // never enter the build artifact uploaded for provenance/timings.
  const acceptedWriterLabels = researchFingerprint.match(/\[ValidateSet\(([^)]*)\)\]\[string\]\$Job/);
  assert.ok(acceptedWriterLabels, 'FINGERPRINT_COLLECTOR_TYPED_JOB_LABELS_MISSING');
  const acceptedLabels = new Set([...acceptedWriterLabels[1].matchAll(/'([^']+)'/g)].map(x => x[1]));
  assert.deepEqual([...acceptedLabels].sort(), ['ipc', 'owner', 'release'],
    'FINGERPRINT_COLLECTOR_JOB_LABELS_CHANGED_WITHOUT_ALL_CONSUMERS');
  const actualLabels = [];
  for (const [id, block] of map) {
    for (const [, label] of block.matchAll(/Write-ResearchCargoFingerprintCounts -Counts \$fingerprintCounts -Job ([a-zA-Z_-]+)/g)) {
      assert.ok(acceptedLabels.has(label), `FINGERPRINT_JOB_LABEL_NOT_IN_COLLECTOR_VALIDATE_SET:${id}:${label}`);
      actualLabels.push(`${id}:${label}`);
    }
  }
  assert.deepEqual(actualLabels.sort(), [
    'research_clippy_windows:owner',
    'research_component_release_windows:release',
    'research_ipc_windows:ipc',
    'research_service_tests_windows:owner',
  ], 'RESEARCH_FINGERPRINT_EXACT_FOUR_TYPED_OWNERS');
  for (const [id, stepName, profile, exitCapture, jobLabel] of [
    ['research_ipc_windows', 'All ten real Research child IPC process tests', 'debug', 'code', 'ipc'],
    ['research_clippy_windows', 'Fresh standalone Research Clippy and Rust formatting', 'debug', 'clippyCode', 'owner'],
    ['research_service_tests_windows', 'Fresh Research Clippy and Rust formatting', 'debug', 'clippyCode', 'owner'],
    ['research_component_release_windows', 'Build self-contained Research-only Windows component', 'release', 'buildCode', 'release'],
  ]) {
    const block = job(id);
    const cache = block.indexOf('uses: Swatinem/rust-cache@');
    const stepStart = block.indexOf(`      - name: ${stepName}`);
    assert.ok(cache >= 0 && stepStart > cache, `FINGERPRINT_MUST_FOLLOW_CACHE_RESTORE:${id}`);
    assert.doesNotMatch(block.slice(0, cache), /CARGO_LOG/, `FINGERPRINT_CANNOT_CHANGE_CACHE_KEY:${id}`);
    const nextStep = block.indexOf('\n      - ', stepStart + 12);
    const step = block.slice(stepStart, nextStep < 0 ? undefined : nextStep);
    assert.match(step, /\. \.\/scripts\/research-cargo-fingerprint-evidence\.ps1/,
      `FINGERPRINT_BOUNDED_COLLECTOR_REQUIRED:${id}`);
    assert.ok(step.includes(`Write-ResearchCargoMtimeSnapshot -Profile ${profile}`),
      `FINGERPRINT_PRE_BUILD_MTIME_REQUIRED:${id}`);
    assert.match(step, /^          \$env:CARGO_LOG = 'cargo::compiler::fingerprint=info'$/m,
      `FINGERPRINT_LOGGER_MUST_MATCH_CARGO_1_100:${id}`);
    assert.equal((step.match(/\$env:CARGO_LOG =/g) || []).length, 1,
      `FINGERPRINT_ONLY_ONE_COMMAND:${id}`);
    assert.match(step, /ForEach-Object \{ if \(-not \(Test-ResearchCargoFingerprintLogLine -Line \$_ -Counts \$fingerprintCounts\)\) \{ \$_ \} \}/,
      `FINGERPRINT_RAW_LOG_MUST_BE_FILTERED:${id}`);
    assert.ok(step.includes(`$${exitCapture} = $LASTEXITCODE`),
      `FINGERPRINT_MUST_SAVE_REAL_CARGO_EXIT:${id}`);
    assert.ok(step.indexOf(`$${exitCapture} = $LASTEXITCODE`) < step.indexOf('Remove-Item Env:CARGO_LOG'),
      `FINGERPRINT_MUST_PRESERVE_NATIVE_EXIT:${id}`);
    assert.ok(step.includes(`Write-ResearchCargoFingerprintCounts -Counts $fingerprintCounts -Job ${jobLabel}`),
      `FINGERPRINT_REASONS_NOT_SUMMARIZED:${id}`);
    assert.match(step, /Remove-Item Env:CARGO_LOG/,
      `FINGERPRINT_ENV_MUST_BE_UNSET_AFTER_COMMAND:${id}`);
    assert.match(step, new RegExp(`if \\(\\$${exitCapture} -ne 0\\) \\{ exit \\$${exitCapture} \\}`),
      `FINGERPRINT_CANNOT_SUPPRESS_CARGO_FAILURE:${id}`);
  }
  assert.match(researchComponent, /cargo build[^\n]*2>&1 \|\n\s+ForEach-Object[^\n]+\|\n\s+Tee-Object -FilePath/,
    'RELEASE_FINGERPRINT_RAW_PATHS_MUST_NOT_ENTER_UPLOADED_BUILD_LOG');
  assert.match(researchFingerprint, /Select-Object -First 513/);
  assert.match(researchFingerprint, /Select-Object -First 33/);
  assert.match(researchFingerprint, /source_utc=\{2:yyyy-MM-ddTHH:mm:ss\.fffZ\}/);
  assert.match(researchFingerprint, /Sort-Object -Property LastWriteTimeUtc -Descending/);
  assert.match(researchFingerprint, /illustrative mtime sample/);
  assert.match(researchFingerprint, /NOT per-unit freshness proof/);
  assert.match(researchFingerprint, /fingerprint \(dirty\|error\) for/);
  assert.match(researchFingerprint, /UnitDependencyInfoChanged/);
  assert.match(researchFingerprint, /FsStatusOutdated/);
  assert.match(researchFingerprint, /PrecalculatedComponentsChanged/);
  assert.doesNotMatch(researchFingerprint, /LocalFingerprintChanged/);
  assert.match(researchFingerprint, /pending_kind = \$null/);
  assert.match(researchFingerprint, /Counts\.pending_crate = \$null/);
  assert.doesNotMatch(researchFingerprint, /Write-Host \$value|Add-Content[^\n]*\$value|Set-ItemProperty|Set-Content|Remove-Item/,
    'RAW_FINGERPRINT_LOG_OR_TARGET_MUTATION_FORBIDDEN');
  for (const [id] of nativeCacheJobs) {
    if (['research_ipc_windows', 'research_clippy_windows', 'research_service_tests_windows', 'research_component_release_windows'].includes(id)) continue;
    assert.doesNotMatch(job(id), /CARGO_LOG/, `FINGERPRINT_MUST_NOT_SCOPE_TO_OTHER_NATIVE_JOB:${id}`);
  }
  assert.match(research, /prefix-key: v3-research-sccache/);
  assert.match(research, /shared-key: research-service-windows/);
  assert.match(research, /save-if: false/,
    'PR_RESEARCH_CANNOT_WRITE_REUSABLE_ACCEPTED_MAIN_CACHE');
  // CONTROL's Ready-v4 verifier requires an exact job.name 'research-tests'.
  // Matrix jobs get suffixes at GitHub's REST boundary, so leave that owner
  // unmapped. A separately named Research-only Clippy job runs in parallel;
  // ci must explicitly validate both and preserve the mixed single-runner
  // Engine-origin producer without changing the accepted artifact policy.
  assert.match(research, /^    name: research-tests$/m,
    'RESEARCH_READY_V3_UNMATRICED_NAME_REQUIRED');
  assert.doesNotMatch(research, /^    strategy:|matrix\.owner_check/m,
    'READY_V3_OWNER_MUST_NEVER_EXPAND_MATRIX_CHECK_NAMES');
  assert.match(researchClippy, /^    name: research-lint$/m);
  assert.match(researchClippy, /needs\.component_impact\.outputs\.research_only == 'true'/,
    'RESEARCH_CLIPPY_MUST_NEVER_TRIGGER_ON_OTHER_OWNERS');
  assert.match(researchClippy, /RESEARCH_CLIPPY_NOT_EXACT_PR_HEAD/,
    'RESEARCH_CLIPPY_MUST_CHECK_IMMUTABLE_SOURCE');
  assert.match(researchClippy, /cargo fmt --all -- --check/,
    'RESEARCH_ONLY_CLIPPY_MUST_RETAIN_FORMAT_CHECK');
  assert.match(researchClippy,
    /cargo clippy --locked -p okx-strategy-core -p okx-research -p okx-research-service -p okx-analysis --all-targets -- -D warnings/,
    'RESEARCH_ONLY_CLIPPY_MUST_RETAIN_WARNINGS_GATE');
  const clippyHeader = '      - name: Fresh Research Clippy and Rust formatting';
  const testsHeader = '      - name: Fresh Strategy Core, Research and Worker owner tests';
  assert.equal(research.split(clippyHeader).length, 2,
    'MIXED_RESEARCH_CLIPPY_EXACTLY_ONCE');
  assert.equal(research.split(testsHeader).length, 2,
    'RESEARCH_OWNER_TESTS_EXACTLY_ONCE');
  assert.match(research.slice(research.indexOf(clippyHeader), research.indexOf(testsHeader)),
    /if: needs\.component_impact\.outputs\.component_scope == 'research-host'/,
    'RESEARCH_ONLY_TESTS_RUNNER_MUST_NOT_DUPLICATE_CLIPPY');
  const ownerTestsEnd = research.indexOf('\n      - uses: actions/setup-node@', research.indexOf(testsHeader));
  const ownerTests = research.slice(research.indexOf(testsHeader), ownerTestsEnd);
  assert.doesNotMatch(ownerTests, /^        if:/m,
    'RESEARCH_OWNER_TESTS_MUST_RUN_ON_EVERY_RESEARCH_ROUTE');
  assert.match(ownerTests,
    /cargo test --locked -p okx-research-service --lib --bins -- --test-threads 2/,
    'RESEARCH_WORKER_RETAIN_BOUNDED_TEST_PARALLELISM');
  assert.match(ownerTests, /research_starts_only_after_finite_supervisor_job_receipt/,
    'RESEARCH_OWNER_TESTS_RETAIN_SECRET_WITNESSES');
  assert.match(research, /mixed_base_head: \$\{\{ steps\.mixed_evidence\.outputs\.base_head \}\}/,
    'MIXED_ENGINE_PROOF_CANNOT_BE_DROPPED');
  assert.match(research, /if: github.event_name == 'pull_request' && needs.component_impact.outputs.build_required == 'true'/,
    'MAIN_MUST_NOT_BUILD_UNREVIEWED_RESEARCH_ORIGIN');
  assert.match(researchIpc, /if: github\.event_name == 'pull_request' && needs\.component_impact\.outputs\.build_required == 'true' && needs\.component_impact\.outputs\.research_only == 'true'/,
    'SCOPED_IPC_JOB_CANNOT_COMPILE_FOR_OTHER_OWNERS_OR_MAIN');
  assert.match(researchIpc, /RESEARCH_IPC_NOT_EXACT_PR_HEAD/,
    'IPC_MUST_REQUIRE_EXACT_IMMUTABLE_PR_HEAD');
  assert.match(researchIpc, /save-if: false/);
  assert.match(researchIpc, /shared-key: research-service-windows/);
  assert.match(researchComponent, /research_component_sha256: \$\{\{ steps\.package\.outputs\.research_component_sha256 \}\}/);
  assert.match(researchComponent, /RESEARCH_READY_STATUS_POLICY=okx\.github\.actions\.research-ready\/v4/,
    'RESEARCH_READY_V3_POLICY_REQUIRED_AFTER_CONTROL_MIGRATION');
  assert.doesNotMatch(researchComponent, /RESEARCH_READY_STATUS_POLICY=okx\.github\.actions\.research-ready\/v[123]/,
    'LEGACY_RESEARCH_STATUS_POLICY_CANNOT_REPLACE_V3');
  assert.doesNotMatch(researchComponent, /prepare-research-release\.ps1 -Dist/,
    'RESEARCH_ONLY_MUST_NOT_DOWNLOAD_NATIVE_BASE_OR_COPY_ENGINE_BYTES');
  assert.match(researchComponent, /Build self-contained Research-only Windows component/);
  assert.match(researchComponent, /schema = 'okx\.windows\.research-component\/v3'/);
  assert.match(researchComponent, /ci_status_policy = 'okx\.github\.actions\.research-ready\/v4'/);
  assert.match(researchComponent, /cargo_lock_sha256 = \(Get-FileHash/);
  assert.match(researchComponent, /node scripts\/research-component-artifact\.cjs \$dist \$sourceHead \$sourceTree/);
  assert.match(researchComponent, /RESEARCH_COMPONENT_EXACT_THREE_FILE_PROOF_FAILED/);
  assert.match(researchComponent, /name: okx-research-component-\$\{\{ github\.event\.pull_request\.head\.sha \}\}/);
  assert.doesNotMatch(researchComponent, /cargo build --locked --release -p okx-trading-engine|actions\/attest/);
  for (const block of [research, researchIpc]) {
    assert.match(block, /edge_runtime::standalone_mcp_tests::standalone_catalog_reopens_through_real_mcp_do_websocket -- --exact --ignored --nocapture --test-threads 1/);
    assert.match(block, /RESEARCH_ONLY_REAL_MCP_DO_WSS_WITNESS_NOT_EXECUTED/);
    assert.match(block, /cargo test --locked -p okx-research-service --test ipc_process -- --nocapture --test-threads 1/);
    assert.ok(block.includes(windowsIpcSummary), 'RESEARCH_WINDOWS_IPC_EXACT_TEN_ZERO_IGNORED_REQUIRED');
    assert.match(block, /RESEARCH_IPC_ALL_TEN_TESTS_REQUIRED/);
  }
  assert.ok(research.includes("if ('${{ needs.component_impact.outputs.component_scope }}' -eq 'research-host')"),
    'MIXED_OWNER_MUST_RETAIN_TEN_IPC_PROCESS_TESTS');
  for (const marker of [
    'uses: actions/setup-node@949feb2413d6458794dcd2491c4babbbce0c15c1',
    'name: Install isolated Research MCP/DO/WSS fixture dependencies',
    'name: Research owner live loopback MCP DO WSS without Engine',
  ]) {
    const start = research.indexOf(marker);
    assert.ok(start >= 0, 'RESEARCH_TRANSPORT_STEP_MISSING:' + marker);
    const end = research.indexOf('\n      - ', start + marker.length);
    const step = research.slice(start, end < 0 ? undefined : end);
    assert.ok(step.includes('if: ' + researchTransportCondition),
      'MIXED_RESEARCH_HOST_TRANSPORT_NOT_REQUIRED:' + marker);
  }
  // Mixed Clippy, three transport steps and two provenance steps share the
  // exact condition. Their individual witnesses are checked separately.
  assert.equal(research.split('if: ' + researchTransportCondition).length - 1, 6,
    'MIXED_RESEARCH_HOST_TRANSPORT_AND_PROVENANCE_SCOPE_DRIFT');
  for (const marker of [
    'uses: actions/setup-node@949feb2413d6458794dcd2491c4babbbce0c15c1',
    'name: Install isolated Research MCP/DO/WSS fixture dependencies',
    'name: Research owner live loopback MCP DO WSS without Engine',
  ]) assert.ok(researchIpc.includes(marker), 'RESEARCH_IPC_OWNER_TRANSPORT_MISSING:' + marker);
  for (const header of [
    '      - name: All ten real Research child IPC process tests',
    '      - name: Install isolated Research MCP/DO/WSS fixture dependencies',
    '      - name: Research owner live loopback MCP DO WSS without Engine',
  ]) {
    const start = researchIpc.indexOf(header);
    assert.ok(start >= 0, 'RESEARCH_IPC_REQUIRED_STEP_MISSING:' + header);
    const end = researchIpc.indexOf('\n      - ', start + header.length);
    const step = researchIpc.slice(start, end < 0 ? undefined : end);
    assert.doesNotMatch(step, /^        if:/m, 'RESEARCH_IPC_WITNESS_MUST_NOT_BE_CONDITIONALLY_SKIPPED');
  }
  assert.match(researchIpc, /npm ci --prefix cloudflare\/okx-mcp --ignore-scripts --no-audit --no-fund/,
    'RESEARCH_IPC_MUST_INSTALL_REAL_MINIFLARE_FIXTURE');
  assert.doesNotMatch(researchIpc, /if: needs\.component_impact\.outputs\.component_scope == 'research-host'/,
    'RESEARCH_ONLY_IPC_TRANSPORT_CANNOT_BE_SKIPPED');
  for (const block of [research, researchIpc, researchComponent]) {
    assert.match(block, /cargo fetch --locked --offline/,
      'RESEARCH_CACHE_COMPLETENESS_MUST_BE_PROBED');
    assert.match(block, /if \(\$LASTEXITCODE -eq 0\) \{/);
    assert.match(block, /CARGO_NET_OFFLINE=true/);
    assert.match(block, /ordinary online fallback/);
    assert.match(block, /\$global:LASTEXITCODE = 0/,
      'GITHUB_PWSH_MUST_NOT_FAIL_THE_OPTIONAL_OFFLINE_CACHE_PROBE');
  }
  assert.match(researchComponent, /if: github\.event_name == 'pull_request' && needs\.component_impact\.outputs\.build_required == 'true' && needs\.component_impact\.outputs\.research_only == 'true'/);
  assert.doesNotMatch(research, /Build self-contained Research-only Windows component/);
  assert.match(researchComponent, /RESEARCH_COMPONENT_NOT_EXACT_PR_HEAD/);
  assert.match(researchComponent, /RESEARCH_COMPONENT_PR_HEAD_CHANGED_BEFORE_BUILD/);
  assert.match(researchComponent, /node scripts\/test-research-component-artifact\.cjs/);
  assert.match(researchComponent, /CARGO_PROFILE_DEV_DEBUG: 0/);
  assert.match(researchComponent, /CARGO_PROFILE_TEST_DEBUG: 0/);
  assert.match(researchComponent, /cargo build --locked --release -p okx-research-service --bin okx-research-service --timings/,
    'RESEARCH_RELEASE_TIMING_REPORT_EXPECTED');
  assert.match(researchComponent, /target\/cargo-timings\/\*\.html/,
    'RESEARCH_RELEASE_TIMING_EVIDENCE_UPLOAD_EXPECTED');
  assert.match(researchComponent, /RESEARCH_CARGO_TIMING_EVIDENCE_MISSING/,
    'RESEARCH_RELEASE_MUST_REFUSE_MISSING_TIMING_REPORT');
  assert.ok(researchComponent.includes("needs.component_impact.outputs.research_only == 'true'"),
    'MIXED_MUST_NOT_MINT_A_STANDALONE_RESEARCH_COMPONENT');
  // Research-only changes must not resurrect the four real-child IPC timeouts
  // previously observed when the Windows processes started in parallel. The
  // dedicated harness retains the original 10s receive deadline. One test is
  // #[cfg(windows)]; Windows must execute all ten, Linux discovers nine.
  assert.match(research, /cargo test --locked -p okx-research-service --test ipc_process -- --nocapture --test-threads 1/);
  assert.ok(research.includes(windowsIpcSummary), 'RESEARCH_WINDOWS_IPC_EXACT_TEN_ZERO_IGNORED_REQUIRED');
  assert.match(research, /RESEARCH_IPC_ALL_TEN_TESTS_REQUIRED/);
  assert.doesNotMatch(research, /RESEARCH_IPC_ALL_NINE_TESTS_REQUIRED|test result: ok\\\. 9 passed/);
  assert.doesNotMatch(research, /cargo test --locked -p okx-strategy-core -p okx-research -p okx-research-service -p okx-analysis\s/,
    'SCOPED_RESEARCH_MUST_NOT_RUN_UNBOUNDED_WORKER_INTEGRATIONS');
  assert.doesNotMatch(classify, /native_required=false[^\n]*CARGO/);
  assert.match(researchRelease, /git worktree add --detach \$baselineDir \$mergeSha/);
  assert.match(researchRelease, /cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc/);
  assert.match(researchRelease, /node scripts\/research-release-scope.cjs @scopeArgs/);
  assert.match(researchRelease, /\$candidate\.tag_name\.Substring\('native-base-'\.Length\)/);
  assert.match(researchRelease, /compare\/\$candidateSha\.\.\.\$baseSha/);
  assert.match(researchRelease, /\$relation\.status -cin @\('ahead', 'identical'\)/);
  assert.match(researchRelease, /Sort-Object distance/);
  assert.match(researchRelease, /AMBIGUOUS_NEAREST_NATIVE_BASE/);
  assert.match(researchRelease, /\$scopeArgs \+= '--engine-only'/);
  assert.doesNotMatch(researchRelease, /gh release delete|--cleanup-tag/);
  const hostRelease = job('host_component_release_windows');
  const hostContracts = job('host_controller_launcher_checks');
  assert.match(hostRelease, /id: host-release-cache/);
  assert.match(hostRelease, /Host release Cargo cache exact hit: \$\{\{ steps\.host-release-cache\.outputs\.cache-hit \}\}/);
  assert.match(hostContracts, /id: host-test-cache/);
  assert.match(hostContracts, /Host tests Cargo cache exact hit: \$\{\{ steps\.host-test-cache\.outputs\.cache-hit \}\}/);
  assert.match(hostContracts, /cargo clippy --locked -p okx-host-protocol -p okx-host-launcher -p okx-host-controller -p okx-bridge-mcp/);
  assert.match(hostContracts, /cargo test --locked -p okx-host-protocol -p okx-host-launcher -p okx-host-controller -p okx-bridge-mcp/);
  assert.doesNotMatch(hostRelease, /cargo test --locked|cargo clippy --locked|test-windows-unify-root\.ps1/,
    'HOST_RELEASE_MUST_NOT_SHARE_PR_TEST_RUNNER');
  assert.doesNotMatch(hostContracts, /cargo build --locked --release|okx-host-component-\$\{\{|host-component-proof|target\/release/,
    'HOST_CONTRACTS_MUST_NOT_PRODUCE_RELEASE_BYTES');
  assert.doesNotMatch(hostContracts, /actions\/upload-artifact/,
    'HOST_CONTRACTS_MUST_NOT_UPLOAD_UNVERIFIED_RELEASE_BYTES');
  const hostOwnerIf = "if: needs.component_impact.outputs.build_required == 'true' && (needs.component_impact.outputs.component_scope == 'host-controller' || needs.component_impact.outputs.component_scope == 'host-launcher' || needs.component_impact.outputs.component_scope == 'research-host')";
  const researchSensitiveHostConsumerIf = hostOwnerIf.slice(0, -1) +
    " || (needs.component_impact.outputs.component_scope == 'research' && needs.component_impact.outputs.research_policy_sensitive == 'true'))";
  for (const block of [hostRelease, hostContracts]) {
    assert.match(block, /^    needs: component_impact$/m,
      'HOST_RELEASE_AND_CONTRACTS_MUST_RUN_IN_PARALLEL');
    assert.match(block, /^          persist-credentials: false$/m,
      'HOST_PR_CHECKOUT_MUST_NOT_KEEP_WRITE_CREDENTIALS');
    assert.match(block, /^          toolchain: 1\.100\.0$/m,
      'HOST_RUNNERS_MUST_SHARE_PINNED_COMPILER');
    assert.doesNotMatch(block, /cargo build --locked --release -p okx-trading-engine/);
    assert.doesNotMatch(block, /gh release (create|upload)|gh api .*\/releases/,
      'HOST_CHECKS_MUST_NOT_PUBLISH_ACCEPTED_RELEASES');
  }
  assert.ok(hostRelease.includes('    ' + hostOwnerIf + '\n'),
    'RESEARCH_RUNTIME_POLICY_MUST_NOT_COMPILE_HOST_RELEASE');
  assert.doesNotMatch(hostRelease, /research_policy_sensitive/,
    'RESEARCH_RUNTIME_POLICY_MUST_NOT_TRIGGER_HOST_RELEASE');
  assert.ok(hostContracts.includes('    ' + researchSensitiveHostConsumerIf + '\n'),
    'ONLY_EXACT_RESEARCH_POLICY_EDITS_REQUIRE_HOST_CONTRACTS');
  assert.doesNotMatch(hostContracts, /cargo build --locked --release -p okx-trading-engine|windows-tests/,
    'RESEARCH_POLICY_CONSUMER_WITNESS_CANNOT_RUN_ENGINE');
  assert.match(hostRelease, /cargo build --locked --release -p okx-host-launcher -p okx-host-controller/);
  assert.match(hostRelease, /schema = 'okx\.windows\.host-component\/v2'/);
  assert.match(hostRelease, /ci_status_policy = 'okx\.github\.actions\.host-ready\/v3'/);
  assert.match(hostRelease, /release_is_complete = \$false/);
  assert.match(hostRelease, /activation_policy = 'accepted_main_ready'/);
  assert.match(hostRelease, /python3 -B scripts\/verify_host_component_release\.py \$dist \$head \$tree/);
  assert.match(hostRelease, /HOST_RELEASE_CHECKOUT_DIRTY_BEFORE_BUILD/);
  assert.match(hostRelease, /HOST_RELEASE_CHECKOUT_DIRTY_AFTER_BUILD/,
    'HOST_BUILD_SCRIPT_MUST_NOT_MUTATE_RECORDED_SOURCE');
  assert.match(hostRelease, /HOST_RUST_VERSION_NOT_EXACT_PIN/);
  assert.match(hostRelease, /name: okx-host-component-\$\{\{ github\.event\.pull_request\.head\.sha \}\}/);
  const buildIndex = hostRelease.indexOf('      - name: Build both Windows host executables without Engine');
  const uploadIndex = hostRelease.indexOf('      - name: Retain exact Host-only candidate');
  assert.ok(buildIndex >= 0 && buildIndex < uploadIndex,
    'HOST_ARTIFACT_MUST_BE_BUILT_AND_UPLOADED_FROM_ISOLATED_PRODUCER');
  assert.match(hostRelease, /if: github\.event_name == 'pull_request' && \(needs\.component_impact\.outputs\.component_scope == 'host-controller' \|\| needs\.component_impact\.outputs\.component_scope == 'host-launcher'\)/,
    'HOST_ARTIFACT_MUST_NOT_BE_EMITTED_FROM_FULL_OR_MIXED_SCOPE');
  assert.doesNotMatch(hostRelease, /gh release create|gh release upload|gh api .*\/releases/,
    'UNPROVEN_HOST_BYTES_MUST_NOT_BECOME_AN_ACCEPTED_RELEASE');
  const names = {
    rust_tests_linux: 'portable-tests',
    trading_engine_acceptance_windows: 'engine-finance',
    trading_engine_isolation_windows: 'engine-isolation',
    trading_engine_build_windows: 'windows-build',
    research_service_tests_windows: 'research-tests',
    research_ipc_windows: 'research-ipc',
    research_component_release_windows: 'research-build',
    host_component_release_windows: 'control-build',
    host_controller_launcher_checks: 'control-tests',
    cloudflare_mcp_contracts: 'cloudflare-mcp',
  };
  for (const [id, display] of Object.entries(names)) {
    assert.match(job(id), new RegExp(`^    name: ${display}$`, 'm'),
      `AMBIGUOUS_CI_JOB_NAME:${id}`);
  }
  // Edge transport has one required owner. Running the same npm/Miniflare
  // checks again inside portable Rust CI doubles setup without new evidence.
  const linux = job('rust_tests_linux');
  const edge = job('cloudflare_mcp_contracts');
  const architecture = job('architecture_contracts');
  assert.match(linux, /^    runs-on: ubuntu-latest$/m);
  for (const setting of ['CARGO_PROFILE_DEV_DEBUG: 0', 'CARGO_PROFILE_TEST_DEBUG: 0', 'CARGO_INCREMENTAL: 0'])
    assert.ok(linux.includes('      ' + setting), 'PORTABLE_PROFILE_PARITY:' + setting);
  const portableCache = linux.slice(linux.indexOf('      - uses: Swatinem/rust-cache@'), linux.indexOf('      - name: Record portable cache observation'));
  for (const setting of ['prefix-key: v1-portable', 'shared-key: portable-tests-linux', 'cache-workspace-crates: false', 'save-if: false', 'cache-on-failure: false'])
    assert.ok(portableCache.includes('          ' + setting), 'PORTABLE_READ_ONLY_DEPENDENCY_CACHE:' + setting);
  assert.match(linux, /cargo fmt --all -- --check/);
  assert.ok(linux.includes("needs.component_impact.outputs.component_scope == 'edge-tools'"));
  assert.ok(linux.includes('cargo clippy --locked -p okx-bridge-mcp -p okx-cli --all-targets -- -D warnings'));
  assert.ok(linux.includes('cargo test --locked -p okx-bridge-mcp -p okx-cli'));
  for (const step of ['Clippy portable crates', 'Test portable crates', 'Research worker and standalone process contracts']) {
    assert.ok(linux.includes("      - name: " + step + "\n        if: needs.component_impact.outputs.component_scope == 'full'"));
  }
  assert.ok(linux.includes("      - name: Check and test Engine portable owners only\n        if: needs.component_impact.outputs.component_scope == 'engine'"));
  assert.match(linux, /cargo clippy --locked -p okx-engine-domain -p okx-trade-execution --all-targets -- -D warnings/);
  assert.match(linux, /cargo test --locked -p okx-engine-domain -p okx-trade-execution/);
  assert.match(linux, /cargo clippy --locked --workspace --exclude okx-trading-engine --exclude okx-host-controller --all-targets -- -D warnings/);
  assert.match(linux, /cargo test --locked --workspace --exclude okx-trading-engine --exclude okx-host-controller --exclude okx-research-service/);
  assert.doesNotMatch(linux, /sqlite_million_history_bounded_rss|two_account_100_parallel_sql_readonly_isolation/,
    'RETIRED_OR_ZERO_TEST_LINUX_STEP');
  assert.doesNotMatch(linux, /name: Native policy and original financial invariants|native-policy\.log/,
    'DUPLICATED_PORTABLE_FINANCE_STEP');
  assert.match(architecture, /node scripts\/run-trade-integration\.mjs --list/);
  assert.match(architecture, /node scripts\/run-trade-integration\.mjs --self-test/);
  assert.match(architecture, /node scripts\/run-trade-integration\.mjs --case T09\.0 --artifacts/);
  assert.match(architecture, /RETIRED_REMOTE_FINANCE_HARNESS_EXECUTED/);
  assert.doesNotMatch(linux, /npm ci|npm run check|test-native-finance-retirement-do\.mjs|actions\/setup-node@/);
  assert.match(edge, /npm ci --ignore-scripts --no-audit --no-fund/);
  assert.match(edge, /needs\.component_impact\.outputs\.edge_required == 'true'/);
  assert.match(edge, /npm run check/);
  assert.match(edge, /python3 \.\.\/\.\.\/scripts\/check_product_contract\.py/,
    'EDGE_ONLY_CHANGES_MUST_KEEP_PUBLIC_PRODUCT_CONTRACT');
  assert.match(edge, /node scripts\/test-native-finance-retirement-do\.mjs/);
  assert.match(linux, /cargo build --locked -p okx-research-service --bin okx-research-service/);
  assert.match(linux, /cargo test --locked -p okx-research-service --test ipc_process -- --nocapture/);
  assert.doesNotMatch(linux, /research_dispatch_tests::|test-isolated-singleton|okx-research-service-test-isolated/,
    'LINUX_MUST_NOT_RESURRECT_ENGINE_TO_RESEARCH_DEV_TEST_COUPLING');
  const engine = job('trading_engine_acceptance_windows');
  assert.doesNotMatch(engine, /cargo run[^\n]*-- --list/, 'REDUNDANT_CARGO_FINANCIAL_LIST');
  assert.doesNotMatch(engine, /id: native-properties\s+if:/, 'FULL_MAIN_FALLBACK_MUST_RUN_FINANCE');
  assert.match(engine, /shared-key: trading-engine-tests-windows/);
  assert.doesNotMatch(engine, /cargo build --locked --release|name: okx-windows-bundle-/);
  // The real budgeted financial collector remains on the isolated runner.
  assert.match(engine, /Mandatory current Rust financial property acceptance/);
  assert.match(engine, /node scripts\/ci-finance-witness-manifest\.cjs --verify-report/);
  assert.match(engine, /Current Rust collector negative controls/);
  assert.match(engine, /Upload current Rust property evidence even on failure/);
  assert.match(engine, /Install locked financial collector transport dependencies/);
  assert.match(engine, /npm ci --prefix cloudflare\/okx-mcp --ignore-scripts --no-audit --no-fund/);
  assert.doesNotMatch(engine, /Isolated Native pending-fill crash recovery|MCP DO WSS Native finance under isolated Research load/,
    'FINANCIAL_COLLECTOR_RUNNER_MUST_REMAIN_ISOLATED_FROM_PROCESS_AND_MCP_LOAD');
  const isolation = job('trading_engine_isolation_windows');
  assert.match(isolation, /needs: component_impact/);
  assert.match(isolation, /if: needs\.component_impact\.outputs\.build_required == 'true' && needs\.component_impact\.outputs\.native_required != 'false' && needs\.component_impact\.outputs\.research_only != 'true'/);
  assert.match(isolation, /shared-key: trading-engine-tests-windows/);
  assert.match(isolation, /Isolated Native pending-fill crash recovery/);
  assert.match(isolation, /Isolated native protection cleanup SQL regressions/);
  assert.match(isolation, /PROTECTION_CLEANUP_EXACT_SEVEN_TESTS_MISSING/);
  assert.match(isolation, /Engine autonomy under heavy research process tree/);
  assert.match(isolation, /MCP DO WSS Native finance under isolated Research load/);
  assert.match(isolation, /MCP_NATIVE_LOAD_RECEIPT_INVALID/);
  assert.match(isolation, /PROCESS_TREE_RECEIPT_MISSING_OR_DUPLICATED/);
  assert.match(isolation, /PROCESS_TREE_NOT_MEASURED/);
  assert.match(isolation, /ENGINE_RESEARCH_EXACT_TEST_MISSING/);
  assert.match(isolation, /MCP_NATIVE_LOAD_EXACT_TEST_MISSING/);
  assert.match(isolation, /standalone_catalog_reopens_through_real_mcp_do_websocket --timings -- --exact --ignored --nocapture/);
  assert.match(isolation, /STANDALONE_RESEARCH_MCP_WITNESS_NOT_RUN/);
  for (const command of [
    'cargo test --locked -p okx-research-service --lib edge_runtime::standalone_mcp_tests::standalone_catalog_reopens_through_real_mcp_do_websocket --timings -- --exact --ignored --nocapture',
    'cargo test --locked -p okx-trading-engine --lib accounts::native_trade_contracts::native_crash::risk_book_contract_native_os_kill_pending_fill_projects_once --timings -- --exact --test-threads 1',
    'cargo build --locked -p okx-research-service --bin okx-research-service --features test-isolated-singleton --timings',
    'cargo build --locked -p okx-research-service --bin okx-research-load-fixture --features test-fixture --timings',
  ]) assert.ok(isolation.includes(command), 'ISOLATION_TIMING_MUST_MEASURE_EXISTING_COMMAND:' + command);
  assert.match(isolation, /cargo build --locked -p okx-research-service --bin okx-research-service --features test-isolated-singleton/);
  assert.match(isolation, /Resolve-Path 'target\/debug\/okx-research-service-test-isolated\.exe'/);
  assert.match(isolation, /cargo build --locked -p okx-research-service --bin okx-research-load-fixture --features test-fixture/);
  assert.match(isolation, /RESEARCH_TEST_LOAD_FIXTURE_BINARY_MISSING/);
  assert.match(isolation, /name: engine-research-process-tree-\$\{\{ github\.event\.pull_request\.head\.sha \|\| github\.sha \}\}/);
  assert.match(isolation, /name: mcp-native-load-\$\{\{ github\.event\.pull_request\.head\.sha \|\| github\.sha \}\}/);
  assert.doesNotMatch(isolation, /Mandatory current Rust financial property acceptance|cargo run --locked -p okx-native-finance-check/,
    'ISOLATION_RUNNER_MUST_NOT_REPEAT_FULL_FINANCIAL_COLLECTOR');
  const fixtureEnvironment = /OKX_RESEARCH_LOAD_FIXTURE_EXE = \(Resolve-Path 'target\/debug\/okx-research-load-fixture\.exe'\)\.Path/;
  for (const [start, end] of [
    ['Engine autonomy under heavy research process tree', 'Upload Engine research process-tree observation'],
    ['MCP DO WSS Native finance under isolated Research load', 'Upload isolated MCP DO WSS Native load observation'],
  ]) {
    const first = isolation.indexOf(`      - name: ${start}`);
    const last = isolation.indexOf(`      - name: ${end}`);
    assert.ok(first >= 0 && last > first, `ISOLATED_ENGINE_T10_STEP_MISSING:${start}`);
    assert.match(isolation.slice(first, last), fixtureEnvironment,
      `ENGINE_T10_STEP_REQUIRES_OWN_LOAD_FIXTURE:${start}`);
  }
  assert.doesNotMatch(engine, /K9 worker two-heavy cancellation latency evidence/);
  const regression = job('trading_engine_regressions_windows');
  assert.match(regression, /needs: component_impact/);
  assert.match(regression, /if: needs\.component_impact\.outputs\.build_required == 'true' && needs\.component_impact\.outputs\.native_required != 'false' && needs\.component_impact\.outputs\.research_only != 'true'/);
  assert.ok(regression.includes('    name: windows-tests (${{ matrix.suite }})'));
  assert.ok(regression.includes(`      fail-fast: false\n      matrix:\n${ownerRegressionMatrix}`));
  for (const [name, scope] of [
    ['Clippy native Windows crates', "matrix.suite == 'host'"],
    ['Clippy Engine owners on Engine-only Windows', "matrix.suite == 'engine' && needs.component_impact.outputs.component_scope == 'engine'"],
    ['Strategy Core and Research owner regressions on full Windows', "matrix.suite == 'research'"],
    ['Build research worker for regression process contracts', "matrix.suite == 'engine'"],
    ['Remaining native regression tests for this suite', "matrix.suite == 'engine' || matrix.suite == 'host' || matrix.suite == 'execution'"],
    ['Serial native account catalog and writer-termination regressions', "matrix.suite == 'engine'"],
    ['Serial terminal release source-frontier regression', "matrix.suite == 'engine'"],
    ['Engine rejects Research owner attempts to mutate Native finance', "matrix.suite == 'engine'"],
    ['Worker library regression', "matrix.suite == 'research'"],
    ['Previous Research catalog through MCP with Engine absent', "matrix.suite == 'research' && needs.component_impact.outputs.edge_required == 'true'"],
    ['Install locked Research catalog transport dependencies', "matrix.suite == 'research' && needs.component_impact.outputs.edge_required == 'true'"],
    ['K9 worker two-heavy cancellation latency evidence', "matrix.suite == 'research'"],
    ['Upload K9 native latency evidence', "matrix.suite == 'research'"],
  ]) assert.ok(regression.includes(`      - name: ${name}\n        if: ${scope}\n`), `NATIVE_REGRESSION_SUITE:${name}`);
  const packageRegression = regression.split('      - name: Remaining native regression tests for this suite\n')[1]
    ?.split('      - name: Serial native account catalog and writer-termination regressions\n')[0];
  assert.ok(packageRegression, 'REMAINING_REGRESSION_PACKAGE_STEP_REQUIRED');
  // Both lifecycle partitions are excluded from the broad libtest and
  // executed exactly once, with exact positive evidence for each witness.
  for (const required of [
    '$lifecycleWitnesses = @($cashLifecycle + $serialLifecycle)',
    '$cashLifecycle.Count -ne 6 -or $serialLifecycle.Count -ne 4',
    '@($lifecycleWitnesses | Sort-Object -Unique).Count -ne 10',
    'foreach ($testName in $lifecycleWitnesses)',
    'cargo test --locked -p okx-trading-engine --lib -- --exact --test-threads 2 @cashLifecycle',
    'foreach ($testName in $cashLifecycle)',
    'NATIVE_CASH_LIFECYCLE_WITNESS_NOT_EXECUTED_$testName',
    'NATIVE_CASH_LIFECYCLE_ALL_SIX_REQUIRED',
    'foreach ($testName in $serialLifecycle)',
    'cargo test --locked -p okx-trading-engine --lib $testName -- --exact --test-threads 1',
    'NATIVE_SERIAL_LIFECYCLE_WITNESS_NOT_EXECUTED_$testName',
  ]) assert.ok(packageRegression.includes(required), 'NATIVE_LIFECYCLE_PARTITION_REQUIRED:' + required);

  assert.match(packageRegression, /\$passedByTarget = \[System\.Collections\.Generic\.List\[int\]\]::new\(\)/,
    'NATIVE_REGRESSION_MUST_COUNT_ACTUALLY_EXECUTED_TESTS');
  assert.match(packageRegression, /\$line -cmatch '\^test result: ok\\\. \(\[0-9\]\+\) passed; 0 failed;'/,
    'NATIVE_REGRESSION_MUST_PARSE_SUCCESSFUL_TEST_TARGETS');
  assert.match(packageRegression, /\$passedByTarget\.Add\(\[int\]\$Matches\[1\]\)/,
    'NATIVE_REGRESSION_MUST_COLLECT_EACH_TARGET_RESULT');
  assert.match(packageRegression, /if \(@\(\$passedByTarget \| Where-Object \{ \$_ -gt 0 \}\)\.Count -eq 0\)/,
    'NATIVE_REGRESSION_MUST_REQUIRE_POSITIVE_TEST_COUNT_PER_PACKAGE');
  assert.match(packageRegression, /NATIVE_REGRESSION_PACKAGE_ZERO_EXECUTED_TESTS_\$package/,
    'NATIVE_REGRESSION_MUST_DENY_ZERO_EXECUTED_PACKAGE');
  const fullWorker = namedStep('trading_engine_regressions_windows', 'Worker library regression');
  const fullIpc = namedStep('trading_engine_isolation_windows', 'Research real IPC child contracts on full Windows');
  assert.match(fullIpc, /^        if: needs\.component_impact\.outputs\.component_scope != 'engine'$/m,
    'FULL_RESEARCH_IPC_SCOPE_MUST_MATCH_ORIGINAL_MATRIX');
  assert.ok(fullWorker.includes('cargo test --locked -p okx-research-service --lib --timings -- --skip analytics::cpu_executor::heavy_fixtures::two_heavy_research_jobs_ingestion_stop_and_cancel_latency --test-threads 2'), 'FULL_RESEARCH_LIBTEST_TIMING_REQUIRED');
  for (const [id, name, condition, artifact] of [
    ['trading_engine_isolation_windows', 'Upload isolation Cargo unit timing reports', 'always()', 'windows-isolation-cargo-timings'],
    ['trading_engine_regressions_windows', 'Upload full Research Cargo unit timing reports', "always() && matrix.suite == 'research'", 'windows-full-research-cargo-timings'],
  ]) {
    const report = namedStep(id, name);
    assert.ok(report.includes('if: ' + condition + '\n'), 'CARGO_TIMING_REPORT_SCOPE:' + id);
    assert.ok(report.includes('name: ' + artifact + '-${{ github.event.pull_request.head.sha || github.sha }}'), 'CARGO_TIMING_REPORT_PROVENANCE:' + id);
    assert.ok(report.includes('path: target/cargo-timings/cargo-timing-*.html'), 'CARGO_TIMING_REPORT_PATH:' + id);
    assert.match(report, /continue-on-error: true/);
    assert.match(report, /if-no-files-found: warn/);
  }
  assert.ok(fullIpc.includes(windowsIpcSummary), 'FULL_WINDOWS_IPC_REQUIRES_ALL_TEN_UNFILTERED_TESTS');
  assert.match(fullIpc, /WORKER_IPC_ALL_TEN_TESTS_REQUIRED/,
    'FULL_WINDOWS_IPC_MUST_FAIL_ON_INCOMPLETE_RUN');
  assert.match(regression,
    /cargo clippy --locked -p okx-trading-engine -p okx-host-controller -p okx-host-launcher -p okx-trade-execution --all-targets -- -D warnings/,
    'WINDOWS_CLIPPY_MUST_RETAIN_ALL_NATIVE_OWNERS_AND_DENY_WARNINGS');
  assert.match(regression, /cargo clippy --locked -p okx-trading-engine -p okx-trade-execution --all-targets -- -D warnings/,
    'ENGINE_ONLY_WINDOWS_CLIPPY_REQUIRED');
  assert.ok(regression.includes("components: ${{ (matrix.suite == 'host' || (matrix.suite == 'engine' && needs.component_impact.outputs.component_scope == 'engine')) && 'clippy' || '' }}"),
    'ENGINE_ONLY_WINDOWS_CLIPPY_TOOLCHAIN_REQUIRED');
  assert.doesNotMatch(regression, /matrix\.suite == 'clippy'|suite: \[[^\]\n]*clippy/,
    'RETIRED_CLIPPY_MATRIX_MUST_NOT_RETURN');
  assert.match(regression, /'host' \{ 'okx-host-controller'; 'okx-host-launcher'; 'okx-host-protocol'; 'okx-bridge-mcp' \}/);
  assert.match(regression, /FULL_HOST_RESEARCH_WITNESS_NOT_RUN_\$witness/);
  for (const witness of [
    'one_process_job_can_be_terminated_without_touching_the_other',
    'nested_job_assignment_waits_for_parent_ready_receipt',
    'research_control_root_is_independent_and_start_requires_verified_installation',
    'corrupted_and_hash_mismatched_research_image_never_launch',
    'standalone_research_lifecycle_requires_exact_image_and_process_generation',
    'research_token_provision_command_has_no_bearer_fields',
    'obsolete_research_rollback_command_is_rejected',
    'failed_research_promotion_never_restores_previous_image',
    'stale_research_transition_cannot_overwrite_a_newer_image',
    'obsolete_research_images_pruned_without_engine_or_catalog_mutation',
    'control_bridge_denies_research_mutations_before_network',
  ]) assert.match(regression, new RegExp(witness));
  assert.match(regression, /WINDOWS_RESEARCH_SECRET_OWNER_WITNESS_NOT_RUN_\$witness/);
  for (const witness of [
    'research_token_validation_is_bounded_and_ascii_only',
    'research_native_target_is_distinct_from_engine',
    'mock_store_never_exposes_research_bearer_to_engine_target',
    'research_starts_only_after_finite_supervisor_job_receipt',
    'installed_research_bearer_is_pinned_to_control_edge_origin',
  ]) assert.match(regression, new RegExp(witness));
  assert.ok(fullIpc.includes('cargo test --locked -p okx-research-service --test ipc_process --timings -- --nocapture --test-threads 1'), 'FULL_RESEARCH_IPC_EXACT_COMMAND');
  assert.doesNotMatch(regression, /cargo test --locked -p okx-research-service --test ipc_process --timings/,
    'FULL_RESEARCH_IPC_MUST_NOT_EXECUTE_TWICE');
  assert.ok(isolation.indexOf('      - name: Research real IPC child contracts on full Windows') >
    isolation.indexOf('      - name: Upload isolated MCP DO WSS Native load observation'),
    'FULL_RESEARCH_IPC_MUST_FOLLOW_EXCLUSIVE_ENGINE_LOAD_WITNESSES');
  const engineCatalog = namedStep('trading_engine_isolation_windows', 'Previous Research catalog through MCP with Engine absent');
  const fullCatalog = namedStep('trading_engine_regressions_windows', 'Previous Research catalog through MCP with Engine absent');
  assert.ok(engineCatalog.includes("if: needs.component_impact.outputs.edge_required == 'true' && needs.component_impact.outputs.component_scope == 'engine'\n"), 'ENGINE_EDGE_CATALOG_MUST_REMAIN');
  assert.ok(fullCatalog.includes("if: matrix.suite == 'research' && needs.component_impact.outputs.edge_required == 'true'"), 'FULL_RESEARCH_CATALOG_SCOPE');
  for (const step of [engineCatalog, fullCatalog]) {
    assert.ok(step.includes('cargo test --locked -p okx-research-service --lib edge_runtime::standalone_mcp_tests::standalone_catalog_reopens_through_real_mcp_do_websocket --timings -- --exact --ignored --nocapture'), 'RESEARCH_CATALOG_EXACT_COMMAND');
    assert.match(step, /STANDALONE_RESEARCH_MCP_WITNESS_NOT_RUN/);
  }
  assert.ok(regression.indexOf('      - name: Previous Research catalog through MCP with Engine absent') >
    regression.indexOf('      - name: Worker library regression'), 'RESEARCH_CATALOG_MUST_REUSE_LIBRARY_BUILD');
  const fullCatalogDeps = namedStep('trading_engine_regressions_windows', 'Install locked Research catalog transport dependencies');
  assert.ok(fullCatalogDeps.includes('npm ci --prefix cloudflare/okx-mcp --ignore-scripts --no-audit --no-fund'),
    'FULL_RESEARCH_CATALOG_REQUIRES_LOCKED_TRANSPORT');
  assert.match(regression, /cargo build --locked -p okx-research-service --bin okx-research-service --features test-isolated-singleton/);
  assert.match(regression, /Resolve-Path 'target\/debug\/okx-research-service-test-isolated\.exe'/);
  assert.match(regression, /cargo build --locked -p okx-research-service --bin okx-research-load-fixture --features test-fixture/);
  assert.match(regression, /RESEARCH_TEST_LOAD_FIXTURE_BINARY_MISSING/);
  assert.match(regression, /OKX_RESEARCH_LOAD_FIXTURE_EXE = \(Resolve-Path 'target\/debug\/okx-research-load-fixture\.exe'\)\.Path/);
  assert.doesNotMatch(regression, /research_dispatch_tests::|Agent dispatch to actual research child/,
    'WINDOWS_MUST_NOT_RESTART_LEGACY_ENGINE_RESEARCH_PROTOCOL_DISPATCH_TESTS');
  const financeDenialName = 'Engine rejects Research owner attempts to mutate Native finance';
  const financeDenialStart = regression.indexOf(`      - name: ${financeDenialName}\n`);
  assert.ok(financeDenialStart >= 0, 'ENGINE_RESEARCH_FINANCE_DENIAL_STEP_REQUIRED');
  const financeDenialNext = regression.indexOf('\n      - name:', financeDenialStart + 1);
  const financeDenial = regression.slice(financeDenialStart,
    financeDenialNext < 0 ? regression.length : financeDenialNext);
  assert.ok(financeDenial.includes('cargo test --locked -p okx-trading-engine --lib query::public_dispatch_tests::research_owner_handoff_cannot_change_native_finance_files_or_enqueue_writes -- --exact --test-threads 1'),
    'ENGINE_MUST_RUN_EXACT_RESEARCH_FINANCE_DENIAL_TEST');
  assert.ok(financeDenial.includes('if ($code -ne 0) { exit $code }'),
    'ENGINE_FINANCE_DENIAL_MUST_FAIL_ON_PROCESS_ERROR');
  assert.ok(financeDenial.includes("$testName = 'query::public_dispatch_tests::research_owner_handoff_cannot_change_native_finance_files_or_enqueue_writes'"),
    'ENGINE_FINANCE_DENIAL_MUST_NAME_THE_ACTUAL_EXECUTED_TEST');
  assert.ok(financeDenial.includes("$log -notmatch ('(?m)^test ' + [regex]::Escape($testName) + ' \\.\\.\\. ok$') -or"),
    'ENGINE_FINANCE_DENIAL_MUST_PROVE_THE_EXACT_NAMED_TEST_PASSED');
  assert.ok(financeDenial.includes("$log -notmatch 'test result: ok\\. 1 passed; 0 failed; 0 ignored; 0 measured; [1-9][0-9]* filtered out;'"),
    'ENGINE_FINANCE_DENIAL_MUST_REJECT_ZERO_PASSED_BUT_ALLOW_NONZERO_FILTERED');
  assert.ok(financeDenial.includes("throw 'ENGINE_RESEARCH_OWNER_FINANCE_DENIAL_EXACT_TEST_REQUIRED'"),
    'ENGINE_FINANCE_DENIAL_MUST_FAIL_CLOSED_ON_MISSING_TEST');
  assert.match(regression, /'execution' \{ 'okx-trade-execution' \}/);
  // The six 3s SQLite-writer/catalog fixtures are still mandatory, just not
  // contending with the remaining 300 Engine libtests for the test-harness clock.
  assert.match(regression, /\$testArgs \+= @\('--skip','accounts::native_connect_contracts::'\)/);
  assert.match(regression, /name: Serial native account catalog and writer-termination regressions/);
  assert.match(regression, /cargo test --locked -p okx-trading-engine --lib accounts::native_connect_contracts:: -- --test-threads 1/);
  assert.match(regression, /NATIVE_ACCOUNT_CATALOG_ALL_SIX_TESTS_REQUIRED/);
  // Never make timed terminal-source frontiers vanish into --skip. Their
  // two original Engine tests are instead required to pass serially here.
  for (const witness of [
    'stale_fill_coverage_blocks_release_before_worker',
    'stale_bill_coverage_blocks_settlement_after_inspect',
  ]) {
    assert.match(regression, new RegExp(`'--skip','trade_service::terminal_release::tests::${witness}'`));
  }
  assert.match(regression, /name: Serial terminal release source-frontier regression/);
  assert.match(regression, /cargo test --locked -p okx-trading-engine --lib trade_service::terminal_release::tests::stale_ -- --test-threads 1 --show-output/);
  assert.match(regression, /NATIVE_TERMINAL_SOURCE_WRITE_PHASES observed=/);
  assert.match(regression, /\$phases \| Select-Object -First 100 \| Out-Host/);
  assert.match(regression, /2 passed; 0 failed;/);
  assert.match(regression, /BOTH_TERMINAL_SOURCE_FRONTIER_WITNESSES_REQUIRED/);
  const terminalWitness = 'trade_service::terminal_release::tests::missing_real_sql_reservation_denies_opening_but_not_reduction';
  assert.ok(regression.includes("$testArgs += @('--skip','" + terminalWitness + "')"));
  const terminalStep = namedStep('trading_engine_regressions_windows', 'Serial terminal release source-frontier regression');
  assert.match(terminalStep, /if: matrix\.suite == 'engine'/);
  const phasePattern = terminalStep.match(/^\s*\$phasePattern = '([^'\r\n]+)'$/m);
  assert.ok(phasePattern, 'TERMINAL_WRITE_PHASE_PATTERN_REQUIRED');
  assert.ok(phasePattern[1].startsWith('^OKX_FINANCE_WRITE_PHASE_V2 operation=write\\.'), 'TERMINAL_WRITE_PHASE_CURRENT_SCHEMA_REQUIRED');
  const phase = new RegExp(phasePattern[1]);
  const receipt = 'OKX_FINANCE_WRITE_PHASE_V2 operation=write.ProjectEmptyCaptureNav queue_us=31 begin_us=11 permission_us=96 apply_us=1409 commit_us=1943017 failed_at=none sqlite_code=0 pid=8140 observed_unix_us=1797430756451554 wal_before=213:0 wal_after=218:0 wal_probe_us=33 commit_interval_us=56728250:58671267';
  for (const operation of ['IngestCapturedFills','IngestCapturedBills','IngestCapturedHistory','ProjectAccountNav','ProjectCompleteCaptureNav','ProjectEmptyCaptureNav']) {
    assert.ok(phase.test(receipt.replace('ProjectEmptyCaptureNav', operation)), 'TERMINAL_WRITE_PHASE_OPERATION_REQUIRED:' + operation);
  }
  for (const invalid of [
    receipt.replace('WRITE_PHASE_V2', 'WRITE_PHASE_V1'),
    receipt.replace('ProjectEmptyCaptureNav', 'SECRET'),
    receipt.replace('commit_us=1943017', 'commit_us=SECRET'),
    receipt.replace('wal_after=218:0', 'wal_after=SECRET'),
    receipt + ' payload=SECRET',
  ]) assert.ok(!phase.test(invalid), 'TERMINAL_WRITE_PHASE_MUST_NOT_PRINT_UNREVIEWED_OUTPUT');
  assert.ok(terminalStep.includes("$testName = '" + terminalWitness + "'"));
  assert.ok(terminalStep.includes('cargo test --locked -p okx-trading-engine --lib $testName -- --exact --test-threads 1'));
  assert.ok(terminalStep.includes('if ($code -ne 0) { exit $code }'));
  assert.ok(terminalStep.includes(String.raw`$log -notmatch ('(?m)^test ' + [regex]::Escape($testName) + ' \.\.\. ok$') -or`));
  assert.ok(terminalStep.includes(String.raw`$log -notmatch 'test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; [1-9][0-9]* filtered out;'`));
  assert.ok(terminalStep.includes("throw 'TERMINAL_NO_RESERVATION_WITNESS_REQUIRED'"));
  const fixtureRetryStep = regression.slice(
    regression.indexOf('      - name: Exact source-capture queue retry negative control'),
    regression.indexOf('      # K9 runs once'));
  assert.match(fixtureRetryStep, /if: matrix\.suite == 'engine'/);
  assert.match(fixtureRetryStep, /cargo test --locked -p okx-trading-engine --lib \$testName -- --exact --test-threads 1/);
  assert.match(fixtureRetryStep, /source_read_fixture_retry_is_exact_and_never_accepts_other_finance_errors/);
  assert.match(fixtureRetryStep, /if \(\$code -ne 0\) \{ exit \$code \}/);
  assert.match(fixtureRetryStep, /\$oneSelected = 'test result: ok\\\. 1 passed; 0 failed; 0 ignored; 0 measured;'/);
  assert.match(fixtureRetryStep, /\[1-9\]\[0-9\]\* filtered out;/);
  assert.match(fixtureRetryStep, /SOURCE_CAPTURE_QUEUE_RETRY_NEGATIVE_TEST_NOT_EXECUTED/);
  assert.match(regression, /\$manifestJson = & node scripts\/ci-finance-witness-manifest\.cjs/);
  assert.doesNotMatch(regression, /cargo run[^\n]*(?:native_finance_acceptance|okx-native-finance-check) -- --list/);
  assert.match(regression, /K9 worker two-heavy cancellation latency evidence/);
  assert.doesNotMatch(regression, /Mandatory current Rust financial property acceptance|Isolated Native pending-fill crash recovery|name: okx-windows-bundle-/);
  const build = job('trading_engine_build_windows');
  assert.match(build, /needs.component_impact.outputs.build_required == 'true' && needs.component_impact.outputs.native_required != 'false'/);
  assert.doesNotMatch(build, /workflow_dispatch|name: Seed|CACHE_SEED/);
  assert.match(build, /shared-key: trading-engine-release-windows/);
  assert.doesNotMatch(build, /shared-key: trading-engine-tests-windows/);
  assert.match(build, /cache-on-failure: false/);
  assert.match(build, /cargo build --locked --release/);
  assert.match(build, /cargo build --locked --release -p okx-trading-engine --timings/,
    'ENGINE_ONLY_RELEASE_MUST_EMIT_CARGO_TIMINGS');
  assert.match(build, /ENGINE_RELEASE_CARGO_TIMING_EVIDENCE_MISSING/);
  assert.match(build, /cargo build --locked --release -p okx-trading-engine -p okx-host-controller -p okx-host-launcher -p okx-research-service --timings/,
    'FULL_NATIVE_FOUR_EXE_RELEASE_MUST_EMIT_CARGO_TIMINGS');
  assert.match(build, /WINDOWS_RELEASE_CARGO_TIMING_EVIDENCE_MISSING/);
  const releaseTimings = namedStep('trading_engine_build_windows',
    'Upload isolated Windows release Cargo timing reports');
  assert.match(releaseTimings, /^        if: github\.event_name == 'pull_request'$/m);
  assert.match(releaseTimings, /name: windows-release-cargo-timings-\$\{\{ github\.event\.pull_request\.head\.sha \}\}/);
  assert.match(releaseTimings, /^          path: target\/cargo-timings\/\*\.html$/m);
  assert.match(releaseTimings, /^          if-no-files-found: error$/m);
  const fullBundle = namedStep('trading_engine_build_windows', 'Build deployable Windows binaries');
  const engineOnlyBuild = namedStep('trading_engine_build_windows', 'Build standalone Engine component');
  for (const [scope, step, marker] of [
    ['engine-only', engineOnlyBuild, 'ENGINE_RELEASE_SOURCE_MUTATED_AFTER_BUILD'],
    ['full-four-exe', fullBundle, 'WINDOWS_RELEASE_SOURCE_MUTATED_AFTER_BUILD'],
  ]) {
    assert.match(step, /\$sourceHead = \(git rev-parse HEAD\)\.Trim\(\)/,
      `${scope}:CAPTURE_PREBUILD_SHA`);
    assert.match(step, /\$sourceTree = \(git rev-parse ['"]HEAD\^\{tree\}['"]\)\.Trim\(\)/,
      `${scope}:CAPTURE_PREBUILD_TREE`);
    assert.match(step, /\$sourceHead -cne '\$\{\{ github\.event\.pull_request\.head\.sha \}\}'/,
      `${scope}:COMPARE_SOURCE_TO_IMMUTABLE_PR_HEAD`);
    assert.match(step, /\(git rev-parse HEAD\)\.Trim\(\) -cne \$sourceHead/,
      `${scope}:RECHECK_HEAD_AFTER_COMPILER`);
    assert.match(step, /\(git rev-parse 'HEAD\^\{tree\}'\)\.Trim\(\) -cne \$sourceTree/,
      `${scope}:RECHECK_TREE_AFTER_COMPILER`);
    assert.match(step, /@\(git status --porcelain\)\.Count -ne 0/,
      `${scope}:RECHECK_CLEAN_WORKTREE_AFTER_COMPILER`);
    assert.ok(step.indexOf(`throw '${marker}'`) > step.indexOf('cargo build --locked --release'),
      `${scope}:REJECT_SOURCE_MUTATION_AFTER_BUILD`);
    assert.ok(step.indexOf(`throw '${marker}'`) < step.indexOf('Copy-Item'),
      `${scope}:NO_PACKAGING_BEFORE_POSTBUILD_PROVENANCE`);
  }
  assert.match(fullBundle, /\$names = @\('okx-agent\.exe', 'okx-host-control\.exe', 'okx-host-launcher\.exe', 'okx-research-service\.exe'\)/,
    'FOUR_SHIPPING_EXECUTABLE_NAMES_ARE_REQUIRED');
  assert.match(fullBundle, /\$sourceHead = \(git rev-parse HEAD\)\.Trim\(\)/);
  assert.match(fullBundle, /\$sourceTree = \(git rev-parse "HEAD\^\{tree\}"\)\.Trim\(\)/);
  assert.match(fullBundle, /foreach \(\$name in \$names\) \{ Copy-Item \(Join-Path 'target\\release' \$name\) \(Join-Path \$dist \$name\) \}/,
    'FULL_NATIVE_MUST_COPY_FRESH_FOUR_EXES');
  assert.match(fullBundle, /\$freshNames = \$names/);
  assert.match(fullBundle, /foreach \(\$name in \$freshNames\)/);
  assert.match(fullBundle, /\$components\[\$name\] = \[ordered\]@\{/);
  assert.match(fullBundle,
    /\$components\[\$name\] = \[ordered\]@\{\n\s+sha256 = \(Get-FileHash -Algorithm SHA256 -LiteralPath \$path\)\.Hash\.ToLowerInvariant\(\)\n\s+size = \(Get-Item -LiteralPath \$path\)\.Length\n\s+source_head_sha = \$sourceHead\n\s+source_tree = \$sourceTree/,
    'EACH_OF_FOUR_RELEASE_EXES_MUST_CARRY_OWN_HASH_SHA_AND_TREE');
  for (const field of [
    'sha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash.ToLowerInvariant()',
    'size = (Get-Item -LiteralPath $path).Length',
    'source_head_sha = $sourceHead',
    'source_tree = $sourceTree',
    'components = $components',
    "Set-Content -LiteralPath (Join-Path $dist 'manifest.json') -Encoding utf8NoBOM",
  ]) assert.ok(fullBundle.includes(field), `FULL_NATIVE_MANIFEST_SOURCE_HASH_PROOF_MISSING:${field}`);
  assert.match(fullBundle, /if \(Test-Path -LiteralPath '\.github\/windows-legacy-control-bridge\.txt'\)/,
    'LEGACY_THREE_EXE_BRIDGE_ONLY_WHEN_PINNED_IN_SOURCE_TREE');
  assert.doesNotMatch(build, /--features test-isolated-singleton/,
    'SHIPPING_ENGINE_BUNDLE_MUST_NOT_USE_TEST_SINGLETON');
  assert.doesNotMatch(build, /--features test-fixture|okx-research-load-fixture/,
    'SHIPPING_WINDOWS_BUNDLE_MUST_NOT_PACKAGE_RESEARCH_LOAD_FIXTURE');
  assert.match(build, /PACKAGED_ENGINE_RUNTIME_CONTRACT_INVALID/);
  assert.match(build, /name: okx-windows-bundle-\$\{\{ github.event.pull_request.head.sha \}\}/);
  const nativeZipUpload = namedStep('trading_engine_build_windows', 'Upload deployable Windows bundle');
  assert.match(nativeZipUpload, /^          path: \$\{\{ runner\.temp \}\}\\okx-windows-bundle$/m,
    'CARGO_TIMINGS_MUST_STAY_OUTSIDE_EXACT_FOUR_EXE_SOURCE_MANIFEST');
  assert.match(nativeZipUpload, /^          if-no-files-found: error$/m);
  assert.match(build, /if: github.event_name == 'pull_request' && needs.component_impact.outputs.component_scope != 'engine'\n        uses: actions\/upload-artifact/);
  assert.match(build, /Build standalone Engine component/);
  assert.doesNotMatch(build, /prepare-research-release\.ps1 -VerifyOnly -EngineOnly/);
  assert.match(build, /cargo build --locked --release -p okx-trading-engine/);
  assert.match(build, /okx.windows.engine-component\/v3/);
  assert.match(build, /ci_status_policy = 'okx.github.actions.engine-ready\/v1'/);
  const enginePackage = namedStep('trading_engine_build_windows', 'Build standalone Engine component');
  assert.match(enginePackage, /cargo_lock_sha256 = /);
  assert.match(enginePackage, /engine = \[ordered\]@\{/);
  assert.match(enginePackage, /protocol_version = 1/);
  assert.match(enginePackage, /storage_version = 1/);
  assert.match(enginePackage, /Copy-Item -LiteralPath 'Cargo.lock'/);
  assert.match(enginePackage, /Set-Content -LiteralPath \(Join-Path \$dist 'manifest.json'\) -Encoding utf8NoBOM/);
  assert.doesNotMatch(enginePackage, /okx-research-service.exe|okx-host-control.exe|okx-host-launcher.exe/);
  const engineUpload = namedStep('trading_engine_build_windows', 'Retain independently tested Engine-only bytes');
  assert.match(engineUpload, /^          path: \$\{\{ runner\.temp \}\}\/okx-engine-component$/m);
  assert.match(engineUpload, /^          if-no-files-found: error$/m);
  assert.doesNotMatch(build, /reused_verified_components|reused_accepted_native_base_sha/);
  assert.doesNotMatch(enginePackage, /release_is_complete|engine-component-proof.json/);
  assert.match(build, /ENGINE_COMPONENT_RUNTIME_CONTRACT_INVALID/);
  assert.match(build, /MAIN_NATIVE_REQUIRES_EXACT_ACCEPTED_READY_ARTIFACT/);
  assert.match(build, /name: okx-engine-component-\$\{\{ github.event.pull_request.head.sha \}\}/);
  assert.match(build, /source_head_sha = \$sourceHead/);
  assert.doesNotMatch(build, /gh release|cargo run|cargo test --locked .* -- --nocapture/);
  const prime = job('trusted_main_cache_prime');
  assert.ok(prime.includes("name: cache-prime (${{ matrix.profile }})"));
  assert.ok(prime.includes(selectedCacheMatrix), 'CACHE_MATRIX_MUST_CREATE_ONLY_REQUESTED_TRUSTED_MAIN_RUNNERS');
  assert.doesNotMatch(prime, /^        profile: \[tests, release\]$/m);
  assert.match(prime, /github.event_name == 'workflow_dispatch' &&\n        inputs.prime_windows_cargo_cache == true &&/);
  assert.doesNotMatch(prime, /github.event_name == 'push'/,
    'ACCEPTED_MAIN_MUST_NOT_RECOMPILE_ENGINE_TO_WARM_WINDOWS_CACHE');
  assert.match(prime, /github.ref == 'refs\/heads\/main' &&/);
  assert.match(prime, /needs.component_impact.outputs.build_required == 'false'/);
  assert.match(prime, /merged tree exactly matches successful PR head tree/);
  for (const profile of ['DEV', 'TEST']) {
    assert.match(prime, new RegExp(`^      CARGO_PROFILE_${profile}_DEBUG: 0$`, 'm'));
    assert.doesNotMatch(prime, new RegExp(`CARGO_PROFILE_${profile}_DEBUG:.*\\|\\|`),
      'CACHE_PRIME_MUST_NOT_PROVIDE_AN_EMPTY_PROFILE_ENV_ON_RELEASE');
  }
  assert.match(prime, /cache-on-failure: false/);
  assert.match(prime, /matrix.profile != 'release' && 'clippy' \|\| ''/);
  assert.ok(prime.includes("runs-on: ${{ matrix.profile == 'portable' && 'ubuntu-latest' || 'windows-latest' }}"));
  assert.ok(prime.includes("components: ${{ matrix.profile == 'portable' && 'rustfmt, clippy' || matrix.profile != 'release' && 'clippy' || '' }}"));
  assert.ok(prime.includes("if: matrix.profile == 'tests' || matrix.profile == 'portable'"));
  const portableSeed = namedStep('trusted_main_cache_prime', 'Prime portable Linux dependency cache from trusted main');
  assert.match(portableSeed, /^        if: matrix\.profile == 'portable'$/m,
    'PORTABLE_SEED_MUST_RUN_ON_EXACT_CARGO_HIT');
  const portableWriter = namedStep('trusted_main_cache_prime', 'Enable trusted main portable compiler cache writer');
  assert.match(portableWriter, /SCCACHE_GHA_RW_MODE=READ_WRITE/);
  assert.match(portableWriter, /UNTRUSTED_PORTABLE_SCCACHE_WRITER/);
  assert.ok(portableWriter.includes('if: matrix.profile == \'portable\''));
  const portableReader = namedStep('rust_tests_linux', 'Enable read-only portable compiler cache');
  assert.match(portableReader, /SCCACHE_GHA_RW_MODE=READ_ONLY/);
  assert.doesNotMatch(portableReader, /READ_WRITE/);
  for (const command of [
    'cargo clippy --locked --workspace --exclude okx-trading-engine --exclude okx-host-controller --all-targets -- -D warnings',
    'cargo test --locked --no-run --workspace --exclude okx-trading-engine --exclude okx-host-controller --exclude okx-research-service',
    'cargo build --locked -p okx-research-service --bin okx-research-service',
    'cargo test --locked --no-run -p okx-research-service --lib',
    'cargo test --locked --no-run -p okx-research-service --test ipc_process',
  ]) assert.ok(portableSeed.includes(command), 'PORTABLE_SEED_GRAPH:' + command);
  assert.ok(!portableSeed.split('\n').some(line => /^\s*cargo test /.test(line) && !line.includes('--no-run')), 'PORTABLE_SEED_MUST_NOT_EXECUTE_TESTS');
  const researchSeed = namedStep('trusted_main_cache_prime',
    'Prime Research Windows compiler cache from trusted main');
  assert.match(researchSeed, /^        if: matrix\.profile == 'research'$/m,
    'RESEARCH_SEED_MUST_RUN_ON_EXACT_CARGO_HIT');
  assert.match(researchSeed, /\$env:CARGO_TARGET_DIR = Join-Path \$env:GITHUB_WORKSPACE 'target'/);
  assert.match(researchSeed, /^          cargo clean\n          if \(\$LASTEXITCODE -ne 0\) \{ throw 'RESEARCH_CACHE_SEED_CLEAN_FAILED' \}$/m);
  for (const [command, failure] of [
    ['cargo clippy --locked -p okx-strategy-core -p okx-research -p okx-research-service -p okx-analysis --all-targets -- -D warnings', 'CLIPPY'],
    ['cargo test --locked --no-run -p okx-research-protocol -p okx-strategy-core -p okx-research -p okx-analysis', 'OWNER_TEST_BUILD'],
    ['cargo test --locked --no-run -p okx-research-service --lib --bins', 'WORKER_TEST_BUILD'],
    ['cargo test --locked --no-run -p okx-research-service --test causal_release_smoke', 'CAUSAL_TEST_BUILD'],
    ['cargo test --locked --no-run -p okx-research-service --test ipc_process', 'IPC_TEST_BUILD'],
    ['cargo build --locked --release -p okx-research-service --bin okx-research-service', 'RELEASE_BUILD'],
  ]) {
    assert.ok(researchSeed.includes(command + "\n          if ($LASTEXITCODE -ne 0) { throw 'RESEARCH_CACHE_SEED_" +
      (failure === 'CLIPPY' ? 'CLIPPY_FAILED' : failure + '_FAILED') + "' }"),
    'RESEARCH_SEED_EXACT_PR_COMMAND_REQUIRED:' + command);
  }
  assert.doesNotMatch(testSeed, /^\s*cargo clean(?:\s|$)/m,
    'DEPENDENCY_ONLY_TEST_SEED_MUST_RETAIN_RESTORED_DEPENDENCIES');
  assert.match(prime, /cargo test --locked --no-run -p \$package/);
  assert.match(prime, /cargo build --locked -p okx-native-finance-check/);
  assert.match(prime, /Prime Windows release compiler cache from trusted main/);
  assert.match(prime, /cargo build --locked --release -p okx-trading-engine -p okx-host-controller -p okx-host-launcher -p okx-research-service/);
  assert.doesNotMatch(prime, /gh release|actions\/upload-artifact|cargo run/);
  assert.match(prime, /FINANCIAL_TESTS=NOT_EXECUTED; RELEASE=NOT_PUBLISHED; ENGINE=NOT_INSTALLED/);
  // Unlike the Debug/Test matrix, the PR release builder used to omit the
  // profile-debug env that the trusted-main release cache prime had set. That
  // changed rustc cache fingerprints and recompiles identical Engine code.
  const release = job('trading_engine_build_windows');
  for (const profile of ['DEV', 'TEST']) {
    const directive = new RegExp(`^      CARGO_PROFILE_${profile}_DEBUG: 0$`, 'm');
    assert.match(release, directive);
    assert.match(prime, directive);
  }
  // The sole protected merge status directly validates all owner job results;
  // GitHub's implicit success() cannot be trusted for skipped jobs.
  const requiredCi = job('required_ci');
  assert.match(requiredCi, /^    name: ci$/m);
  const directOwners = ['component_impact', 'dependency-audit', 'architecture_contracts',
    'rust_tests_linux', 'cloudflare_mcp_contracts', 'host_component_release_windows', 'host_controller_launcher_checks',
    'trading_engine_acceptance_windows', 'trading_engine_isolation_windows', 'trading_engine_regressions_windows',
    'trading_engine_build_windows', 'research_ipc_windows', 'research_clippy_windows', 'research_service_tests_windows', 'research_component_release_windows'];
  assert.ok(requiredCi.includes('needs: [' + directOwners.join(', ') + ']'),
    'CI_MUST_WAIT_FOR_EVERY_OWNER_DIRECTLY');
  assert.ok(requiredCi.includes("if: always() && (github.event_name != 'pull_request' || github.event.pull_request.draft != true)"));
  assert.ok(requiredCi.includes('test "${{ needs.component_impact.result }}" = "success"'),
    'CI_MUST_FAIL_CLOSED_WITHOUT_CLASSIFIER');
  assert.ok(requiredCi.includes("research_policy_sensitive='${{ needs.component_impact.outputs.research_policy_sensitive }}'"),
    'RESEARCH_RUNTIME_POLICY_MUST_BE_CONSUMED_FROM_VERIFIED_SELECTOR');
  assert.ok(requiredCi.includes('case "$research_policy_sensitive" in true|false) ;; *) exit 1 ;; esac'),
    'RESEARCH_RUNTIME_POLICY_MISSING_OR_UNKNOWN_MUST_FAIL_CLOSED');
  assert.match(requiredCi,
    /research\)\n[\s\S]*?if \[\[ "\$research_policy_sensitive" == true \]\]; then\n\s+check_result '\$\{\{ needs\.host_controller_launcher_checks\.result \}\}' success research-policy-host-contracts-windows\n\s+else\n\s+check_result '\$\{\{ needs\.host_controller_launcher_checks\.result \}\}' skipped control-tests\n\s+fi\n\s+;;/,
    'RESEARCH_POLICY_CONSUMER_RESULT_MUST_BE_CONDITIONAL_AND_EXACT');
  for (const owner of directOwners.filter(id => id !== 'component_impact' && id !== 'dependency-audit')) {
    assert.ok(requiredCi.includes('needs.' + owner + '.result'),
      'CI_MUST_EXPLICITLY_CHECK_OWNER_RESULT:' + owner);
  }
  for (const marker of [
    'docs|cloudflare) check_result "${{ needs[\'dependency-audit\'].result }}" skipped dependency-audit',
    '*) check_result "${{ needs[\'dependency-audit\'].result }}" success dependency-audit',
    "check_result '${{ needs.trading_engine_regressions_windows.result }}' success engine-regressions",
    "check_result '${{ needs.trading_engine_regressions_windows.result }}' skipped engine-regressions",
    "check_result '${{ needs.trading_engine_isolation_windows.result }}' success engine-isolation",
    "check_result '${{ needs.trading_engine_isolation_windows.result }}' skipped engine-isolation",
    "check_result '${{ needs.trading_engine_build_windows.result }}' success engine-build",
    "check_result '${{ needs.trading_engine_build_windows.result }}' skipped engine-build",
    "check_result '${{ needs.research_service_tests_windows.result }}' success research-tests",
    "check_result '${{ needs.research_ipc_windows.result }}' success research-ipc",
    "check_result '${{ needs.research_ipc_windows.result }}' skipped research-ipc",
    "check_result '${{ needs.research_clippy_windows.result }}' success research-lint",
    "check_result '${{ needs.research_clippy_windows.result }}' skipped research-lint",
    "check_result '${{ needs.research_component_release_windows.result }}' success research-build",
    "check_result '${{ needs.research_component_release_windows.result }}' skipped research-build",
    "check_result '${{ needs.host_component_release_windows.result }}' success control-build",
    "check_result '${{ needs.host_controller_launcher_checks.result }}' success control-tests",
    'test \'${{ needs.component_impact.outputs.reason }}\' = \'merged tree exactly matches successful PR head tree\'',
    "test '${{ needs.component_impact.outputs.native_proof }}' = RESEARCH_OWNER_ONLY",
    "test '${{ needs.component_impact.outputs.native_proof }}' = RESEARCH_HOST_OWNER_CHECKS",
    "test '${{ needs.component_impact.outputs.native_proof }}' = HOST_WINDOWS_OWNER_AND_CONSUMER",
    "test '${{ needs.component_impact.outputs.native_proof }}' = ENGINE_OWNER_ONLY",
    "test '${{ needs.component_impact.outputs.native_proof }}' = EDGE_TOOLS_PROTECTED_CLOSURES_IDENTICAL",
    "check_result '${{ needs.rust_tests_linux.result }}' success edge-tools",
  ]) assert.ok(requiredCi.includes(marker), 'CI_MUST_KEEP_EXACT_RESULT_OR_PROOF:' + marker);
  // One occurrence per scoped branch matters: removing only one branch's
  // guard must not be masked by an identical guard in another branch.
  for (const [owner, result, count] of [
    ['trading_engine_regressions_windows', 'skipped', 2],
    ['trading_engine_build_windows', 'skipped', 2],
    ['trading_engine_acceptance_windows', 'skipped', 2],
    ['trading_engine_isolation_windows', 'skipped', 2],
    ['trading_engine_isolation_windows', 'success', 1],
    ['research_service_tests_windows', 'success', 2],
    ['research_service_tests_windows', 'skipped', 3],
    ['research_ipc_windows', 'success', 1],
    ['research_ipc_windows', 'skipped', 4],
    ['research_clippy_windows', 'success', 1],
    ['research_clippy_windows', 'skipped', 4],
    ['research_component_release_windows', 'success', 1],
    ['research_component_release_windows', 'skipped', 4],
    ['host_component_release_windows', 'success', 2],
    ['host_component_release_windows', 'skipped', 3],
    ['host_controller_launcher_checks', 'success', 3],
    ['host_controller_launcher_checks', 'skipped', 3],
  ]) {
    const check = `check_result '${'${{ needs.' + owner + '.result }}'}' ${result} `;
    assert.equal(requiredCi.split(check).length - 1, count,
      `CI_MUST_CHECK_EACH_${owner.toUpperCase()}_${result.toUpperCase()}_BRANCH`);
  }
  const auditGate = requiredCi.indexOf('docs|cloudflare) check_result "${{ needs[\'dependency-audit\'].result }}" skipped dependency-audit');
  const acceptedReuseGate = requiredCi.indexOf('check_result "${{ needs[\'dependency-audit\'].result }}" skipped accepted-main-dependency-audit-reuse');
  const mainReuseExit = requiredCi.indexOf('CI=PASS; exact accepted Ready tree reused without compilation');
  assert.ok(acceptedReuseGate > requiredCi.indexOf('if [[ "$build" == false ]]; then') &&
    acceptedReuseGate < mainReuseExit && auditGate > mainReuseExit,
  'MAIN_EXACT_TREE_REUSE_REQUIRES_SKIPPED_AUDIT_WHILE_FRESH_RUN_REQUIRES_SUCCESS');
  assert.match(requiredCi, /research_component_sha256.*\^\[0-9a-f\]\{64\}\$/);
  assert.match(requiredCi, /needs\.research_component_release_windows\.outputs\.research_component_sha256/);
  assert.match(requiredCi, /mixed_base_head.*\^\[0-9a-f\]\{40\}\$/);
  const publish = job('publish_accepted_windows_release');
  assert.match(publish, /^    name: publish-native$/m);
  assert.match(publish,
    /needs: \[dependency-audit, component_impact, required_ci\]/);
  assert.match(publish, /if: >-\n\s+\$\{\{\n\s+always\(\)/,
    'MAIN_PUBLICATION_MUST_IGNORE_TRANSITIVE_SKIPS');
  assert.match(publish, /github\.event_name == 'push' &&/);
  assert.match(publish, /github\.ref == 'refs\/heads\/main' &&/);
  assert.match(publish, /needs\.component_impact\.outputs\.build_required == 'false' &&/);
  assert.match(publish, /needs\.component_impact\.outputs\.reason == 'merged tree exactly matches successful PR head tree'/);
  assert.match(publish, /needs\['dependency-audit'\]\.result == 'skipped' &&/,
    'NATIVE_MAIN_PUBLISH_REUSES_READY_AUDIT_ONLY');
  for (const name of ['.component_impact', '.required_ci']) {
    assert.ok(publish.includes(`needs${name}.result == 'success'`),
      `PUBLICATION_NEEDS_SUCCESS:${name}`);
  }
  assert.match(publish, /^    permissions:\n      contents: write$/m);
  assert.match(publish, /group: native-base-publication/);
  assert.match(publish, /ACCEPTED_MAIN: \$\{\{ github\.sha \}\}/);
  assert.match(publish, /-f head_sha="\$head" -f event=pull_request -f per_page=100/,
    'NATIVE_PUBLISHER_MUST_QUERY_UNFILTERED_EXACT_HEAD');
  assert.doesNotMatch(publish, /-f status=(?:completed|success)/,
    'NATIVE_PUBLISHER_MUST_NOT_USE_BROKEN_GITHUB_STATUS_INDEX');
  assert.match(publish, /\.conclusion == "success" and \.status == "completed"/,
    'NATIVE_PUBLISHER_MUST_CHECK_RESULT_LOCALLY');
  assert.doesNotMatch(publish, /github\.event\.workflow_run/);
  assert.doesNotMatch(publish, /gh release delete|--cleanup-tag/, 'ACCEPTED_ROLLBACK_BASES_MUST_NOT_BE_PRUNED_BLINDLY');
  assert.match(publish, /NATIVE_BASE_RETENTION=KEEP_ACCEPTED_ROLLBACK_ORIGINS/);
  assert.ok(publish.includes(acceptedWorkflowPath), 'NATIVE_PUBLISH_MUST_MATCH_EXACT_CI_WORKFLOW_PATH');
  assert.match(publish, /\.head_sha == \$head and \.run_attempt == 1 and/);
  assert.match(publish, /"\$attempt" == 1/);
  assert.match(publish, /runs\/\$candidate\/attempts\/\$attempt\/jobs\?per_page=100/);
  assert.match(publish, /all\(\.jobs\[\]; \.run_id == \$run and \.head_sha == \$head and \.run_attempt == 1\)/);
  assert.match(publish, /\.total_count == \(\.jobs \| length\)/);
  assert.match(publish, /\.workflow_run\.id == \$run and \.workflow_run\.repository_id == 1388071566/);
  assert.match(publish, /\.workflow_run\.head_repository_id == 1388071566/);
  assert.match(publish, /\.workflow_run\.head_sha == \$head/);
  assert.match(publish, /NO_EXACT_FIRST_ATTEMPT_FULL_NATIVE_READY_PR_ARTIFACT/);
  for (const name of [...releaseGates, 'ci', 'plan', 'dependency-audit',
    'architecture-checks', 'cloudflare-mcp', 'portable-tests'])
    assert.ok(publish.includes(`"${name}"`), `NATIVE_PUBLICATION_MISSING_READY_GATE:${name}`);

  for (const owner of ['research', 'engine']) {
    const ownerJob = job('publish_accepted_' + owner + '_component');
    assert.match(ownerJob, new RegExp('^    name: publish-' + owner + '$', 'm'));
    assert.ok(ownerJob.includes('group: ' + owner + '-component-publication'));
    assert.match(ownerJob, /^      contents: write$/m);
    assert.ok(ownerJob.includes("needs.component_impact.outputs.component_scope == '" + owner + "' &&"));
    assert.ok(ownerJob.includes('run: bash scripts/publish-accepted-component.sh ' + owner));
    assert.match(ownerJob, /needs: \[dependency-audit, component_impact, required_ci\]/);
    assert.match(ownerJob, /if: >-\n\s+\$\{\{\n\s+always\(\)/);
    assert.match(ownerJob, /needs.component_impact.result == 'success'/);
    assert.match(ownerJob, /needs.required_ci.result == 'success'/);
    assert.match(ownerJob, /github\.event_name == 'push' &&/);
    assert.match(ownerJob, /github\.ref == 'refs\/heads\/main' &&/);
    assert.match(ownerJob, /needs.component_impact.outputs.build_required == 'false' &&/);
    assert.match(ownerJob, /needs.component_impact.outputs.reason == 'merged tree exactly matches successful PR head tree'/);
    assert.match(ownerJob, /needs\['dependency-audit'\]\.result == 'skipped' &&/);
    assert.doesNotMatch(ownerJob, /workflow_dispatch|cargo build|gh release|actions\/artifacts/);
    assert.match(ownerJob, /ACCEPTED_MAIN: \$\{\{ github.sha \}\}/);
  }
  const researchPublish = publisher;
  const requiredByOwner = { research: ['plan','dependency-audit','architecture-checks','research-tests','research-ipc','research-lint','research-build','cloudflare-mcp','ci'], engine: ['plan','dependency-audit','architecture-checks','portable-tests','engine-finance','engine-isolation','windows-tests (engine)','windows-tests (execution)','windows-build','ci'] };
  for (const [owner, gates] of Object.entries(requiredByOwner)) {
    const roster = publisher.split('  ' + owner + ')\n')[1]?.split(';;')[0];
    assert.ok(roster, 'MISSING_COMPONENT_ROSTER:' + owner);
    assert.ok(roster.includes("required='" + JSON.stringify(gates) + "'"), 'COMPONENT_READY_ROSTER_DRIFT:' + owner);
  }
  assert.ok(publisher.includes("skipped='[\"draft-checks\",\"control-build\",\"control-tests\",\"research-tests\",\"research-ipc\",\"research-lint\",\"research-build\",\"cloudflare-mcp\"]'"));
  assert.ok(publisher.includes('all($required[]; . as $needed | $ok | index($needed) != null)'));
  assert.ok(publisher.includes('all($skipped[]; . as $needed | $omitted | index($needed) != null)'));
  assert.match(researchPublish, /-f head_sha="\$head" -f event=pull_request -f per_page=100/,
    'RESEARCH_PUBLISHER_MUST_QUERY_UNFILTERED_EXACT_HEAD');
  assert.doesNotMatch(researchPublish, /-f status=(?:completed|success)/,
    'RESEARCH_PUBLISHER_MUST_NOT_USE_BROKEN_GITHUB_STATUS_INDEX');
  assert.match(researchPublish, /\.conclusion == "success" and \.status == "completed"/,
    'RESEARCH_PUBLISHER_MUST_CHECK_RESULT_LOCALLY');
  assert.match(researchPublish, /test "\$\((git rev-parse HEAD)\)" = "\$ACCEPTED_MAIN"/);
  assert.equal(researchPublish.split('branches/main" --jq .commit.sha)" = "$ACCEPTED_MAIN"').length - 1, 3,
    'RESEARCH_PUBLISH_MUST_STOP_IF_MAIN_ADVANCES_BEFORE_ASSET_PUBLISH_OR_FINAL_READBACK');
  assert.match(researchPublish, /\.merge_commit_sha == \$main and \.base.ref == "main"/);
  assert.match(researchPublish, /test "\$main_tree" = "\$head_tree"/);
  for (const name of ['plan', 'dependency-audit', 'architecture-checks',
    'research-tests', 'research-ipc', 'research-lint',
    'research-build', 'cloudflare-mcp', 'ci'])
    assert.ok(researchPublish.includes(`"${name}"`), `RESEARCH_PUBLICATION_MISSING_READY_GATE:${name}`);
  assert.match(researchPublish, /runs\/\$candidate\/attempts\/\$attempt\/jobs\?per_page=100/);
  assert.match(researchPublish, /"\$attempt" == 1/);
  assert.match(researchPublish, /\.head_sha == \$head and \.run_attempt == 1 and/);
  assert.match(researchPublish, /all\(\.jobs\[\]; \.run_id == \$run and \.head_sha == \$head and \.run_attempt == 1\)/,
    'RESEARCH_READY_JOBS_MUST_ALL_BE_FROM_FIRST_ATTEMPT');
  assert.ok(researchPublish.includes(acceptedWorkflowPath), 'RESEARCH_PUBLISH_MUST_MATCH_EXACT_CI_WORKFLOW_PATH');
  assert.match(researchPublish, /\.head_repository\.id == 1388071566/);
  assert.match(researchPublish, /\.workflow_run\.id == \$run and \.workflow_run\.repository_id == 1388071566/);
  assert.match(researchPublish, /\.workflow_run\.head_repository_id == 1388071566/);
  assert.match(researchPublish, /\.workflow_run\.head_sha == \$head/);
  assert.match(research, /RESEARCH_COMPONENT_NOT_EXACT_PR_HEAD/);
  assert.match(researchComponent, /RESEARCH_COMPONENT_NOT_EXACT_PR_HEAD/);
  assert.match(researchComponent, /RESEARCH_COMPONENT_PR_HEAD_CHANGED_BEFORE_BUILD/);
  assert.match(researchPublish, /okx-\$owner-component-\$head/);
  assert.match(researchPublish, /test "sha256:\$digest" = "\$artifact_digest"/);
  assert.match(researchPublish, /verify_component_release\.py "\$zip" "\$digest"/);
  assert.match(researchPublish, /tag="\$owner-component-\$ACCEPTED_MAIN"/);
  assert.match(researchPublish, /https:\/\/api\.github\.com\/repos\/\$GITHUB_REPOSITORY\/git\/ref\/tags\/\$tag/);
  assert.match(researchPublish, /object="\$\(gh api "\/repos\/\$GITHUB_REPOSITORY\/git\/tags\/\$sha"\)"/,
    'ANNOTATED_TAGS_MUST_BE_PEELED_TO_COMMIT');
  assert.match(researchPublish, /test "\$sha" = "\$ACCEPTED_MAIN"/);
  assert.match(researchPublish, /verify_tag_target optional/);
  assert.match(researchPublish, /verify_tag_target required/);
  assert.match(researchPublish, /COMPONENT_TAG_REF_WRONG_COMMIT/);
  assert.match(researchPublish, /COMPONENT_PUBLISHED_TAG_REF_MISSING/);
  assert.match(researchPublish, /gh api --paginate "\/repos\/\$GITHUB_REPOSITORY\/releases\?per_page=100" \|/);
  assert.match(researchPublish, /jq -sc --arg tag "\$tag"/,
    'JQ_SLURP_MUST_SUPPORT_OLDER_GH_API_CLIENTS');
  assert.match(researchPublish, /if \(\$matches \| length\) > 1 then error\("COMPONENT_RELEASE_TAG_COLLISION"\)/,
    'DUPLICATE_DRAFT_TAG_MUST_FAIL_CLOSED');
  assert.match(researchPublish, /if ! gh api --method POST "\/repos\/\$GITHUB_REPOSITORY\/releases"/);
  assert.match(researchPublish, /-F draft=true -F prerelease=false/,
    'RESEARCH_RELEASE_ASSETS_MUST_BE_VERIFIED_BEFORE_PUBLISHING');
  assert.match(researchPublish, /COMPONENT_DRAFT_CREATE_AMBIGUOUS_VERIFY_ORIGIN/);
  assert.match(researchPublish, /COMPONENT_DRAFT_ORIGIN_NOT_FOUND/);
  assert.match(researchPublish, /\[\[ "\$release_id" =~ \^\[1-9\]\[0-9\]\*\$ \]\]/);
  assert.match(researchPublish, /gh api "\/repos\/\$GITHUB_REPOSITORY\/releases\/\$release_id"/,
    'UNPUBLISHED_DRAFT_MUST_BE_READ_BY_RELEASE_ID');
  assert.match(researchPublish, /\.id == \$id and \.tag_name == \$tag and \.target_commitish == \$main/);
  assert.match(researchPublish, /if jq -e '\.draft == true' <<<"\$release"/);
  assert.equal((researchPublish.match(/-H "Authorization: Bearer \$GH_TOKEN"/g) || []).length, 2,
    'GITHUB_TOKEN_REQUIRED_FOR_TAG_REF_AND_ASSET_UPLOAD');
  assert.match(researchPublish, /--data-binary "@\$RUNNER_TEMP\/\$name"/);
  assert.match(researchPublish, /https:\/\/uploads\.github\.com\/repos\/\$GITHUB_REPOSITORY\/releases\/\$release_id\/assets\?name=\$name/,
    'UNPUBLISHED_DRAFT_ASSETS_MUST_UPLOAD_BY_RELEASE_ID');
  assert.match(researchPublish, /test "\$present" = "\$expected"/,
    'RESEARCH_DUPLICATE_UPLOAD_MUST_PROVE_EXACT_EXISTING_SHA');
  assert.match(researchPublish, /COMPONENT_ASSET_UPLOAD_AMBIGUOUS_VERIFY_SHA:/);
  assert.match(researchPublish, /if ! gh api --method PATCH "\/repos\/\$GITHUB_REPOSITORY\/releases\/\$release_id"/);
  assert.match(researchPublish, /-F draft=false > "\$RUNNER_TEMP\/component-release-publish\.json"/);
  assert.match(researchPublish, /COMPONENT_DRAFT_PUBLISH_AMBIGUOUS_VERIFY_RELEASE/);
  assert.match(researchPublish, /\(\[\.assets\[\]\.name\] \| sort\) ==/,
    'COMPONENT_DRAFT_MUST_CONTAIN_EXACT_THREE_ASSETS');
  const shaReadback = researchPublish.indexOf('test "$present" = "$expected"');
  const completeDraft = researchPublish.indexOf('jq -e --arg zip "$zip_name" --arg origin "$origin_name" \'([.assets[].name] | sort) ==');
  const publishDraft = researchPublish.indexOf('gh api --method PATCH "/repos/$GITHUB_REPOSITORY/releases/$release_id"');
  assert.ok(shaReadback > 0 && completeDraft > shaReadback && publishDraft > completeDraft,
    'RESEARCH_ASSET_SHA_AND_EXACT_SET_REQUIRED_BEFORE_PUBLICATION');
  assert.match(researchPublish, /\.tag_name == \$tag and \.target_commitish == \$main and \.prerelease == false and/);
  assert.match(researchPublish, /\(\[\.assets\[\]\.name\] \| unique \| length\)/);
  for (const [proof, count] of [['all(.assets[]; .state == "uploaded")', 2],
    ['.assets[] | select(.name == $n) | .size', 3],
    ['asset_id="$(jq -r --arg n "$name"', 3],
    ['[[ "$asset_id" =~ ^[1-9][0-9]*$ ]]', 3]])
    assert.equal(researchPublish.split(proof).length - 1, count,
      `RESEARCH_ASSET_${proof}_REQUIRED_PRE_AND_POST_PUBLISH`);
  assert.match(researchPublish, /published="\$\(gh api "\/repos\/\$GITHUB_REPOSITORY\/releases\/tags\/\$tag" 2>\/dev\/null\)"/);
  assert.match(researchPublish, /COMPONENT_PUBLISHED_TAG_READBACK_NOT_VISIBLE/);
  assert.match(researchPublish, /test "\$\(jq -r \.id <<<"\$published"\)" = "\$release_id"/,
    'PUBLISHED_TAG_MUST_RESOLVE_SAME_RELEASE_ID');
  assert.ok(researchPublish.indexOf('published="$(gh api "/repos/$GITHUB_REPOSITORY/releases/tags/$tag" 2>/dev/null)"') > publishDraft,
    'DRAFT_MUST_NEVER_BE_READ_BY_PUBLISHED_TAG_ENDPOINT');
  assert.doesNotMatch(researchPublish, /^\s*(?:if ! )?gh release (?:upload|edit|create|view)/m,
    'DRAFT_GH_TAG_COMMANDS_ARE_UNRELIABLE');
  assert.doesNotMatch(researchPublish, /^\s+(?:if ! )?gh release upload[^\n]*(?:--clobber|--force)/m,
    'RESEARCH_EXISTING_ASSET_MUST_NEVER_BE_DELETED_OR_REPLACED');
  assert.match(researchPublish, /\$\{owner\^\^\}_COMPONENT_RELEASE=VERIFIED_APPEND_ONLY/);
  assert.match(researchPublish, /\$\{owner\^\^\}_RELEASE_PROVENANCE=IMMUTABLE/);
  assert.doesNotMatch(researchPublish, /cargo build|native-base-|gh release delete|--cleanup-tag|actions\/attest/);

  for (const [id, block] of map) {
    if (!['publish_accepted_windows_release', 'publish_accepted_research_component', 'publish_accepted_engine_component'].includes(id)) {
      assert.doesNotMatch(block, /^      contents: write$/m, `UNEXPECTED_WRITE_SCOPE:${id}`);
    }
  }
}

validate(source, workflows);
assert.equal((ipcProcess.match(/^#\[tokio::test\]$/gm) || []).length, 10,
  'WINDOWS_RESEARCH_IPC_SOURCE_MUST_DECLARE_EXACT_TEN_TESTS');
assert.equal((ipcProcess.match(/^#\[cfg\(windows\)\]\n#\[tokio::test\]$/gm) || []).length, 1,
  'LINUX_HAS_NINE_RESEARCH_IPC_TESTS_AND_WINDOWS_HAS_TEN');
assert.doesNotMatch(ipcProcess, /^#\[ignore\]$/m, 'RESEARCH_IPC_CANNOT_CLAIM_IGNORED_TESTS');
// Exercise the actual path expression extracted independently from each job.
// In particular, the live 2026-11-25 Actions REST `/actions/runs` response
// for 45641162031 has path `.github/workflows/ci.yml` (without @ref).
const mainBlock = source.split('\n  component_impact:\n', 2)[1].split('\n  draft-component-tests:\n', 1)[0];
const nativePublisherBlock = source.split('\n  publish_accepted_windows_release:\n', 2)[1]
  .split('\n  publish_accepted_research_component:\n', 1)[0];
const publisherBlock = componentPublisher;
function workflowPathMatcher(block) {
  const found = block.match(/\.path \| (test\("(?:\\.|[^"])+"\))/g) || [];
  assert.equal(found.length, 1, 'EXACTLY_ONE_WORKFLOW_PATH_TRUST_FILTER');
  const expression = found[0].slice('.path | '.length);
  assert.equal(expression, acceptedWorkflowPath, 'WORKFLOW_PATH_FILTER_DRIFT');
  const encoded = expression.slice('test('.length, -1);
  return new RegExp(JSON.parse(encoded));
}
for (const [name, block] of [['main successful_pr_ci', mainBlock],
  ['Native-base Release publisher', nativePublisherBlock],
  ['Research Release publisher', publisherBlock]]) {
  const accepts = workflowPathMatcher(block);
  for (const valid of ['.github/workflows/ci.yml', '.github/workflows/ci.yml@main',
    '.github/workflows/ci.yml@refs/heads/main',
    '.github/workflows/ci.yml@work/580-runtime-separation',
    '.github/workflows/ci.yml@release/v1.2'])
    assert.ok(accepts.test(valid), `${name}:VALID_WORKFLOW_PATH:${valid}`);
  for (const invalid of ['', '.github/workflows/ci.yml@',
    '.github/workflows/other.yml', '.github/workflows/other.yml@main',
    '.github/workflows/ci.yml2', '.github/workflows/ci.yml@ main',
    '.github/workflows/ci.yml@refs//heads/main',
    '.github/workflows/ci.yml@../main',
    '.github/workflows/ci.yml@main\nmalicious'])
    assert.equal(accepts.test(invalid), false, `${name}:UNSAFE_WORKFLOW_PATH:${invalid}`);
  // All three selectors also have mandatory first-attempt gates, independently
  // enforced by validate() and the mutation controls below.
}
// Research OS resource policy/entrypoint is a Research-owned edit with an
// independent Host consumer witness. The classifier must never turn that
// change into the Engine financial matrix or a Host release build. Shared
// protocol and Engine-owning lifecycle still remain Full.
function scopeFor(filename) {
  const python = process.platform === 'win32' ? 'python' : 'python3';
  return execFileSync(python, ['-B', 'scripts/check_ci_native_scope.py'], {
    cwd: path.join(__dirname, '..'), encoding: 'utf8',
    input: JSON.stringify([[{filename, status: 'modified'}]]),
  }).trim();
}
assert.equal(scopeFor('crates/okx-research-service/src/process_memory.rs'), 'research');
assert.equal(scopeFor('crates/okx-research-service/src/main.rs'), 'research');
assert.equal(scopeFor('crates/okx-research-service/src/analytics/jobs.rs'), 'research');
// Research protocol/domain may be test/dev dependencies of Engine. The
// category itself must remain FULL until pinned Windows Cargo closure proof
// promotes a specific Ready PR after independent Engine decoupling.
assert.equal(scopeFor('crates/okx-research-protocol/src/analytics.rs'), 'full');
assert.equal(scopeFor('crates/okx-research-domain/src/numeric.rs'), 'full');
assert.equal(scopeFor('crates/okx-host-controller/src/job.rs'), 'full');
assert.equal(scopeFor('crates/okx-host-controller/src/lifecycle_executor.rs'), 'full');
// Only explicitly isolated source is eligible for independent Host release.
// Deployment, desired state, full wire protocol and entrypoints are finance-
// sensitive even when the Cargo dependency graph does not include Engine.
assert.equal(scopeFor('crates/okx-host-controller/src/attestor.rs'), 'host-controller');
assert.equal(scopeFor('crates/okx-host-launcher/src/logging.rs'), 'host-launcher');
for (const filename of [
  'crates/okx-host-controller/src/research_supervisor.rs',
  'crates/okx-host-controller/src/runtime.rs',
  'crates/okx-host-controller/src/artifact.rs',
  'crates/okx-host-controller/src/desired.rs',
  'crates/okx-host-controller/src/autostart.rs',
  'crates/okx-host-controller/src/controller_update.rs',
  'crates/okx-host-controller/src/main.rs',
  'crates/okx-host-controller/src/new_lifecycle_module.rs',
  'crates/okx-host-protocol/src/lib.rs',
  'crates/okx-host-launcher/src/main.rs',
]) {
  assert.equal(scopeFor(filename), 'full', `ENGINE_LIFECYCLE_FAST_PATH_DENIED:${filename}`);
}
assert.throws(() => validate(source, [...workflows, 'publish-native-base.yml']));
assert.throws(() => validate(source.replace(
  'needs: [dependency-audit, component_impact, required_ci]',
  'needs: [component_impact]'), workflows));
assert.throws(() => validate(changeJobInput(source, 'required_ci',
  'needs: [component_impact, dependency-audit, architecture_contracts,',
  'needs: [component_impact, architecture_contracts,'), workflows),
  'SINGLE_CI_CANNOT_DROP_AUDIT_DEPENDENCY');
assert.throws(() => validate(changeJobInput(source, 'required_ci',
  'trading_engine_build_windows, research_ipc_windows, research_clippy_windows, research_service_tests_windows, research_component_release_windows]',
  'trading_engine_build_windows, research_ipc_windows, research_clippy_windows, research_service_tests_windows]'), workflows),
  'SINGLE_CI_MUST_WAIT_FOR_RESEARCH_RELEASE_AND_TESTS');
assert.throws(() => validate(changeJobInput(source, 'required_ci',
  'trading_engine_build_windows, research_ipc_windows, research_clippy_windows, research_service_tests_windows, research_component_release_windows]',
  'trading_engine_build_windows, research_clippy_windows, research_service_tests_windows, research_component_release_windows]'), workflows),
  'SINGLE_CI_MUST_WAIT_FOR_ACTUAL_RESEARCH_IPC_RUNNER');
assert.throws(() => validate(changeJobInput(source, 'required_ci',
  'research_ipc_windows, research_clippy_windows, research_service_tests_windows',
  'research_ipc_windows, research_service_tests_windows'), workflows),
  'SINGLE_CI_MUST_WAIT_FOR_RESEARCH_CLIPPY');
assert.throws(() => validate(changeJobInput(source, 'dependency-audit',
  "needs.component_impact.outputs.build_required == 'true' &&",
  'true &&'), workflows),
  'MAIN_MUST_NOT_REPEAT_ACCEPTED_READY_DEPENDENCY_AUDIT');
assert.throws(() => validate(changeJobInput(source, 'required_ci',
  'skipped accepted-main-dependency-audit-reuse',
  'success accepted-main-dependency-audit-reuse'), workflows),
  'MAIN_REUSE_MUST_REQUIRE_SKIPPED_AUDIT');
for (const publisher of ['publish_accepted_windows_release', 'publish_accepted_research_component', 'publish_accepted_engine_component']) {
  assert.throws(() => validate(changeJobInput(source, publisher,
    "needs['dependency-audit'].result == 'skipped' &&",
    "needs['dependency-audit'].result == 'success' &&"), workflows),
  'PUBLISHER_MUST_ONLY_REUSE_IMMUTABLE_READY_AUDIT:' + publisher);
}
for (const [old, replacement, reason] of [
  ['test "${{ needs.component_impact.result }}" = "success"', 'true', 'SELECTOR'],
  ['*) check_result "${{ needs[\'dependency-audit\'].result }}" success dependency-audit',
    '*) true ;;', 'EXECUTED_AUDIT'],
  ['docs|cloudflare) check_result "${{ needs[\'dependency-audit\'].result }}" skipped dependency-audit',
    'docs|cloudflare) true ;;', 'SCOPED_AUDIT_SKIP'],
  ["check_result '${{ needs.trading_engine_regressions_windows.result }}' success engine-regressions",
    'true', 'ENGINE_REGRESSIONS'],
  ["check_result '${{ needs.trading_engine_build_windows.result }}' success engine-build",
    'true', 'RELEASE_BUILD'],
  ["check_result '${{ needs.trading_engine_regressions_windows.result }}' skipped engine-regressions",
    'true', 'SKIPPED_REGRESSIONS'],
  ["check_result '${{ needs.research_service_tests_windows.result }}' success research-tests",
    'true', 'RESEARCH_OWNER'],
  ["check_result '${{ needs.research_clippy_windows.result }}' success research-lint",
    'true', 'RESEARCH_CLIPPY_OWNER'],
  ["check_result '${{ needs.research_ipc_windows.result }}' success research-ipc",
    'true', 'RESEARCH_IPC_OWNER'],
  ["check_result '${{ needs.research_component_release_windows.result }}' success research-build",
    'true', 'RESEARCH_RELEASE_OWNER'],
  ["check_result '${{ needs.host_component_release_windows.result }}' success control-build",
    'true', 'HOST_RELEASE_OWNER'],
  ["check_result '${{ needs.host_controller_launcher_checks.result }}' success control-tests",
    'true', 'HOST_CONTRACTS_OWNER'],
]) {
  assert.throws(() => validate(changeJobInput(source, 'required_ci', old, replacement), workflows),
    'SINGLE_CI_CANNOT_IGNORE_' + reason);
}
assert.throws(() => validate(source.replace('name: plan', 'name: impact-only'), workflows));
assert.throws(() => validate(source.replace("if [[ \"${{ github.ref }}\" == 'refs/heads/main' ]]; then",
  "if [[ \"${{ github.ref }}\" == 'refs/heads/other' ]]; then"), workflows),
  'MAIN_PUSH_CANDIDATE_GUARD_CANNOT_BE_REMOVED');
assert.throws(() => validate(source.replace('component_scope: ${{ steps.classify.outputs.component_scope || steps.proven_scope.outputs.scope }}',
  'component_scope: ${{ steps.file_scope.outputs.scope }}'), workflows));
// Research-only supervisor/resource-policy edits require one independently
// successful Host consumer witness. No unknown/removed provenance can bypass
// this requirement, and the witness must not start any Host/Engine release.
assert.throws(() => validate(source.replace(
  'research_policy_sensitive: ${{ steps.file_scope.outputs.research_policy_sensitive }}',
  'research_policy_sensitive: true'), workflows),
'RESEARCH_POLICY_CONSUMER_CANNOT_TRUST_HARDCODED_SELECTOR_OUTPUT');
assert.throws(() => validate(source.replace(
  "case '${{ steps.file_scope.outputs.research_policy_sensitive }}' in true|false) ;; *)",
  "case '${{ steps.file_scope.outputs.research_policy_sensitive }}' in *) ;; *)"), workflows),
'RESEARCH_POLICY_UNKNOWN_VALUE_CANNOT_BE_TREATED_AS_UNSENSITIVE');
assert.throws(() => validate(changeJobInput(source, 'host_controller_launcher_checks',
  "needs.component_impact.outputs.research_policy_sensitive == 'true'",
  "needs.component_impact.outputs.research_policy_sensitive == 'false'"), workflows),
'RESEARCH_POLICY_HOST_CONSUMER_MUST_NOT_RUN_FOR_ORDINARY_RESEARCH');
assert.throws(() => validate(changeJobInput(source, 'host_component_release_windows',
  "needs.component_impact.outputs.component_scope == 'research-host')",
  "needs.component_impact.outputs.component_scope == 'research-host' || needs.component_impact.outputs.research_policy_sensitive == 'true')"), workflows),
'RESEARCH_POLICY_MUST_NOT_START_HOST_RELEASE');
assert.throws(() => validate(changeJobInput(source, 'required_ci',
  'case "$research_policy_sensitive" in true|false) ;; *) exit 1 ;; esac',
  'case "$research_policy_sensitive" in *) ;; *) exit 1 ;; esac'), workflows),
'REQUIRED_CI_MUST_REJECT_MISSING_RESEARCH_POLICY_FLAG');
assert.throws(() => validate(changeJobInput(source, 'required_ci',
  "if [[ \"$research_policy_sensitive\" == true ]]; then",
  "if [[ \"$research_policy_sensitive\" == false ]]; then"), workflows),
'REQUIRED_CI_MUST_TREAT_SENSITIVE_RESEARCH_AS_HOST_CONSUMER_REQUIRED');
assert.throws(() => validate(changeJobInput(source, 'component_impact',
  'select(.name == "control-tests" and .conclusion == "success")',
  'select(.name == "control-tests" and .conclusion == "skipped")'), workflows),
'ACCEPTED_MAIN_RESEARCH_POLICY_CANNOT_SKIP_HOST_CONSUMER');
assert.throws(() => validate(source.replace('if [[ -n \'${{ steps.cargo_closure.outputs.scope }}\' ]]; then',
  'if [[ -n \'${{ steps.file_scope.outputs.scope }}\' ]]; then'), workflows));
assert.throws(() => validate(source.replace('git fetch --no-tags --depth=1 origin "$BASE_SHA"',
  'git fetch --no-tags --depth=1 origin main'), workflows));
assert.throws(() => validate(source.replace('name: portable-tests', 'name: linux-trader'), workflows));
assert.throws(() => validate(source.replace('name: research-tests',
  'name: research-owner-v3-windows'), workflows),
  'RESEARCH_V3_DISPLAY_RENAME_CANNOT_REPLACE_ACCEPTED_JOB');
assert.throws(() => validate(source.replace('      - name: Format\n        run: cargo fmt --all -- --check',
  '      - name: Format\n        run: echo skipped-format'), workflows));
assert.throws(() => validate(source.replace('cargo test --locked --workspace --exclude okx-trading-engine --exclude okx-host-controller --exclude okx-research-service', 'echo skipped-portable-tests'), workflows));
assert.throws(() => validate(changeJobInput(source, 'rust_tests_linux',
  'cargo test --locked -p okx-research-service --test ipc_process -- --nocapture',
  'echo skipped-research-ipc'), workflows),
  'STANDALONE_RESEARCH_IPC_WITNESS_MUST_RUN_ON_LINUX');
assert.throws(() => validate(changeJobInput(source, 'rust_tests_linux',
  '# Former Engine T06–T10 IPC/causality witnesses now live in the',
  'cargo test --locked -p okx-trading-engine --lib research_dispatch_tests::\n          # Former Engine T06–T10 IPC/causality witnesses now live in the'), workflows),
  'LEGACY_ENGINE_RESEARCH_DEV_DISPATCH_MUST_NOT_RETURN_TO_LINUX');
assert.throws(() => validate(source.replace('      - name: Test portable crates',
  '      - run: cargo test -p okx-trade-execution --lib two_account_100_parallel_sql_readonly_isolation\n      - name: Test portable crates'), workflows));
assert.throws(() => validate(source.replace('      - name: Test portable crates',
  '      - run: npm ci --ignore-scripts --no-audit --no-fund\n      - name: Test portable crates'), workflows));
assert.throws(() => validate(source.replace('        default: true', '        default: false'), workflows));
assert.throws(() => validate(source.replace('options: [tests, release, research, portable, both]', 'options: [tests, release, portable, both]'), workflows),
  'MANUAL_CACHE_INPUT_MUST_RETAIN_RESEARCH_CHOICE');
assert.throws(() => validate(source.replace('options: [tests, release, research, portable, both]', 'options: [tests, release, research, both]'), workflows),
  'MANUAL_CACHE_INPUT_MUST_RETAIN_PORTABLE_CHOICE');
assert.throws(() => validate(source.replace('        default: both', '        default: tests'), workflows),
  'MANUAL_CACHE_PROFILE_DEFAULT_MUST_WARM_BOTH');
for (const [id, before, after, reason] of [
  ['research_clippy_windows', 'name: research-lint', 'name: research-tests',
    'CLIPPY_JOB_CANNOT_IMPERSONATE_READY_V3_OWNER'],
  ['research_clippy_windows', "needs.component_impact.outputs.research_only == 'true'", 'false',
    'SCOPED_CLIPPY_CANNOT_BE_UNREACHABLE'],
  ['research_service_tests_windows', "if: needs.component_impact.outputs.component_scope == 'research-host'", 'if: false',
    'MIXED_CLIPPY_MUST_RUN'],
  ['research_clippy_windows', 'cargo clippy --locked -p okx-strategy-core', 'echo skipped-clippy -p okx-strategy-core',
    'RESEARCH_CLIPPY_ACTUAL_COMMAND_REQUIRED'],
]) {
  assert.throws(() => validate(changeJobInput(source, id, before, after), workflows), reason);
}
assert.throws(() => validate(source.replace(selectedCacheMatrix,
  '        profile: [tests, release]'), workflows),
  'MANUAL_SINGLE_PROFILE_MUST_NOT_LAUNCH_BOTH_RUNNERS');
assert.throws(() => validate(source.replace("inputs.cache_profile == 'tests' && '[\"tests\"]'", 'false'), workflows),
  'MANUAL_TESTS_CACHE_PROFILE_MUST_NOT_BE_IGNORED');
assert.throws(() => validate(source.replace("inputs.cache_profile == 'release' && '[\"release\"]'", 'false'), workflows),
  'MANUAL_RELEASE_CACHE_PROFILE_MUST_NOT_BE_IGNORED');
assert.throws(() => validate(source.replace("inputs.cache_profile == 'research' && '[\"research\"]'", 'false'), workflows),
  'MANUAL_RESEARCH_CACHE_PROFILE_MUST_NOT_BE_IGNORED');
assert.throws(() => validate(source.replace("inputs.cache_profile == 'portable' && '[\"portable\"]'", 'false'), workflows),
  'MANUAL_PORTABLE_CACHE_PROFILE_MUST_NOT_BE_IGNORED');
assert.throws(() => validate(changeJobInput(source, 'rust_tests_linux', 'cache-workspace-crates: false', 'cache-workspace-crates: true'), workflows),
  'PORTABLE_CACHE_MUST_NOT_RESTORE_WORKSPACE_UNITS');
assert.throws(() => validate(changeJobInput(source, 'rust_tests_linux', 'save-if: false', 'save-if: true'), workflows),
  'PORTABLE_READER_MUST_NOT_WRITE_CACHE');
assert.throws(() => validate(changeJobInput(source, 'trusted_main_cache_prime', 'cargo test --locked --no-run -p okx-research-service --test ipc_process', 'cargo test --locked -p okx-research-service --test ipc_process'), workflows),
  'PORTABLE_PRIME_MUST_NOT_RUN_IPC_TEST');
assert.throws(() => validate(source.replace("inputs.cache_profile == 'both' && '[\"tests\",\"release\"]'", 'false'), workflows),
  'MANUAL_BOTH_CACHE_PROFILE_MUST_INCLUDE_RELEASE');
assert.throws(() => validate(source.replace("|| '[]') }}", "|| '[\"tests\",\"release\"]') }}"), workflows),
  'UNKNOWN_MANUAL_CACHE_PROFILE_MUST_NOT_START_WINDOWS_RUNNERS');
assert.throws(() => validate(changeJobInput(source, 'research_service_tests_windows',
  '          save-if: false', '          save-if: true'), workflows),
  'RESEARCH_PR_CACHE_MUST_REMAIN_READ_ONLY');
assert.throws(() => validate(changeJobInput(source, 'research_clippy_windows',
  'Write-ResearchCargoFingerprintCounts -Counts $fingerprintCounts -Job owner',
  'Write-ResearchCargoFingerprintCounts -Counts $fingerprintCounts -Job clippy'), workflows),
  'RESEARCH_CLIPPY_CANNOT_PASS_UNDECLARED_COLLECTOR_JOB_LABEL');
for (const id of ['research_ipc_windows', 'research_clippy_windows', 'research_service_tests_windows', 'research_component_release_windows']) {
  assert.throws(() => validate(changeJobInput(source, id,
    'SCCACHE_GHA_RW_MODE=READ_ONLY', 'SCCACHE_GHA_RW_MODE=READ_WRITE'), workflows),
  `RESEARCH_SCCACHE_PR_WRITER_FORBIDDEN:${id}`);
  assert.throws(() => validate(changeJobInput(source, id,
    'version: v0.18.0', 'version: latest'), workflows),
  `RESEARCH_SCCACHE_BINARY_UNPINNED:${id}`);
}
// GitHub cache token scope and sccache mode are two independent guards. Any
// accidental write grant in a PR job, or loss of the trusted-main seed gate,
// must be rejected before the modified workflow reaches GitHub Actions.
assert.throws(() => validate(source.replace(/^cache-mode: read$/m,
  'cache-mode: write'), workflows), 'PR_CACHE_TOKEN_WRITE_GRANT_FORBIDDEN');
assert.throws(() => validate(changeJobInput(source, 'trusted_main_cache_prime',
  '    cache-mode: write', '    cache-mode: read'), workflows),
  'TRUSTED_MAIN_PRIME_REQUIRES_EXPLICIT_TOKEN_WRITE_GRANT');
assert.throws(() => validate(changeJobInput(source, 'trading_engine_isolation_windows',
  '    runs-on: windows-latest', '    runs-on: windows-latest\n    cache-mode: write'), workflows),
  'PR_ISOLATION_JOB_CANNOT_GET_CACHE_WRITE_TOKEN');
for (const id of ['host_controller_launcher_checks', 'trading_engine_acceptance_windows',
  'trading_engine_isolation_windows', 'trading_engine_regressions_windows']) {
  for (const [before, after, reason] of [
    ['SCCACHE_GHA_RW_MODE=READ_ONLY', 'SCCACHE_GHA_RW_MODE=READ_WRITE', 'PR_TEST_COMPILER_WRITER'],
    ['SCCACHE_GHA_VERSION=okx-windows-test-sccache-v1',
      'SCCACHE_GHA_VERSION=okx-windows-release-sccache-v1', 'TEST_RELEASE_CACHE_NAMESPACE_COLLISION'],
    ['version: v0.18.0', 'version: latest', 'UNPINNED_TEST_COMPILER_BINARY'],
    ['UNTRUSTED_TEST_SCCACHE_READER', 'TEST_READER_TRUST_BYPASSED', 'TEST_READER_MUST_FAIL_CLOSED'],
  ]) {
    assert.throws(() => validate(changeJobInput(source, id, before, after), workflows),
      `${reason}:${id}`);
  }
}
assert.throws(() => validate(source.replace('UNTRUSTED_TEST_SCCACHE_WRITER',
  'TEST_WRITER_TRUST_BYPASSED'), workflows), 'TEST_WRITER_MUST_FAIL_CLOSED');
assert.throws(() => validate(changeJobInput(source, 'trusted_main_cache_prime',
  'cargo build --locked -p okx-research-service --bin okx-research-load-fixture --features test-fixture',
  'cargo build --locked -p okx-research-service --bin okx-research-load-fixture --features release'), workflows),
  'TRUSTED_TEST_SEED_MUST_REPLICATE_ISOLATION_FEATURES');
// Each explicit Research prime must invoke the exact independent PR targets.
for (const [before, after] of [
  ["if: matrix.profile == 'research'", "if: matrix.profile == 'research' && steps.prime-cache.outputs.cache-hit != 'true'"],
  ['cargo clean', 'Write-Host SKIP_CLEAN'],
  ['-p okx-research-protocol -p okx-strategy-core', '-p okx-strategy-core'],
  ['--lib --bins\n', '--lib --bins --test causal_release_smoke --test ipc_process\n'],
]) {
  const mutated = changeNamedStepInput(source, 'trusted_main_cache_prime',
    'Prime Research Windows compiler cache from trusted main', before, after);
  assert.notEqual(mutated, source);
  assert.throws(() => validate(mutated, workflows), 'RESEARCH_SEED_PARITY_MUST_FAIL_CLOSED:' + before);
}
// Compile-cache acceleration must never alter the independently verified
// source provenance, owner scope or shipping bytes. Each mutation is applied
// inside its owner job so an unrelated Research guard cannot mask the failure.
function rejectReleaseCacheMutation(id, before, after, reason) {
  // The trusted `tests` profile now has its own exact-hit Cargo clean and
  // overlapping compiler commands. Mutate the *release step*, never an
  // earlier same-text test seed; otherwise a negative can falsely pass.
  const releaseSeedOwned = new Set([
    "if ('${{ steps.prime-cache.outputs.cache-hit }}' -ceq 'true') {",
    'cargo clean --release',
    'CACHE_SEED_RELEASE_CLEAN_FAILED',
    '          cargo clean --release',
    'cargo build --locked --release -p okx-trading-engine -p okx-host-controller -p okx-host-launcher -p okx-research-service',
    'cargo build --locked --release -p okx-trading-engine --timings',
    'CACHE_SEED_ENGINE_ONLY_BUILD_FAILED',
    "ENGINE_ONLY_RELEASE_CACHE_STATS=$($engineStats -join '')",
  ]);
  const mutated = id === 'trusted_main_cache_prime' && releaseSeedOwned.has(before)
    ? changeNamedStepInput(source, id, 'Prime Windows release compiler cache from trusted main', before, after)
    : changeJobInput(source, id, before, after);
  assert.notEqual(mutated, source, `MISSING_RELEASE_CACHE_MUTATION:${reason}`);
  assert.throws(() => validate(mutated, workflows), `RELEASE_CACHE_CONTRACT_MUST_FAIL_CLOSED:${reason}`);
}
for (const [id, before, after, reason] of [
  ['trading_engine_build_windows', 'SCCACHE_GHA_RW_MODE=READ_ONLY', 'SCCACHE_GHA_RW_MODE=READ_WRITE', 'PR_WRITE_FORBIDDEN'],
  ['trading_engine_build_windows', 'SCCACHE_GHA_VERSION=okx-windows-release-sccache-v1',
    'SCCACHE_GHA_VERSION=okx-research-sccache-v1', 'RELEASE_NAMESPACE_CANNOT_CROSS_RESEARCH'],
  ['trading_engine_build_windows', 'version: v0.18.0', 'version: latest', 'PINNED_RELEASE_COMPILER_BINARY'],
  ['trading_engine_build_windows',
    "      - name: Enable read-only Windows release compiler cache\n        if: github.event_name == 'pull_request'",
    '      - name: Enable read-only Windows release compiler cache', 'PR_READER_SCOPE_REQUIRED'],
  ['trading_engine_build_windows', "throw 'UNTRUSTED_RELEASE_SCCACHE_READER'", "throw 'BYPASS_PR_HEAD'",
    'PR_READER_CANNOT_SKIP_SHA_PROOF'],
  ['trading_engine_build_windows', '(git rev-parse HEAD).Trim() -cne $expected', '$expected -cne $expected',
    'PR_READER_MUST_VERIFY_IMMUTABLE_HEAD'],
  ['trading_engine_build_windows',
    '(git rev-parse \'HEAD^{tree}\').Trim() -cne (git rev-parse "${expected}^{tree}").Trim()',
    '$expected -cne $expected', 'PR_READER_MUST_VERIFY_SOURCE_TREE'],
  ['trading_engine_build_windows', '          save-if: false', '          save-if: true',
    'PR_RUST_CACHE_WRITER_FORBIDDEN'],
  ['trusted_main_cache_prime',
    "      - name: Enable trusted main Windows release compiler cache writer\n        if: matrix.profile == 'release'",
    '      - name: Enable trusted main Windows release compiler cache writer',
    'WRITER_MUST_BE_RELEASE_PROFILE_ONLY'],
  ['trusted_main_cache_prime', "'${{ github.event_name }}' -cne 'workflow_dispatch'",
    "'${{ github.event_name }}' -cne 'pull_request'", 'PR_CANNOT_IMPERSONATE_WRITER_DISPATCH'],
  ['trusted_main_cache_prime', "'${{ matrix.profile }}' -cne 'release'",
    "'${{ matrix.profile }}' -cne 'research'", 'WRITER_REQUIRES_RELEASE_PROFILE'],
  ['trusted_main_cache_prime',
    "'${{ needs.component_impact.outputs.reason }}' -cne 'merged tree exactly matches successful PR head tree'",
    "'${{ needs.component_impact.outputs.reason }}' -cne 'any main'", 'WRITER_REQUIRES_CLASSIFIED_ACCEPTED_TREE'],
  ['trusted_main_cache_prime', '(git rev-parse HEAD).Trim() -cne $mainHead',
    '$mainHead -cne $mainHead', 'WRITER_MUST_VERIFY_EXACT_MAIN_SHA'],
  ['trusted_main_cache_prime',
    '(git rev-parse \'HEAD^{tree}\').Trim() -cne (git rev-parse "${mainHead}^{tree}").Trim()',
    '$mainHead -cne $mainHead', 'WRITER_MUST_VERIFY_EXACT_MAIN_TREE'],
  ['trusted_main_cache_prime', "throw 'UNTRUSTED_RELEASE_SCCACHE_WRITER'",
    "throw 'BYPASS_TRUST'", 'WRITER_MUST_REJECT_MISMATCH'],
  ['trusted_main_cache_prime', 'SCCACHE_GHA_VERSION=okx-windows-release-sccache-v1',
    'SCCACHE_GHA_VERSION=okx-research-sccache-v1', 'TRUSTED_RELEASE_WRITER_NAMESPACE'],
  ['trusted_main_cache_prime', 'SCCACHE_GHA_RW_MODE=READ_WRITE',
    'SCCACHE_GHA_RW_MODE=READ_ONLY', 'TRUSTED_MAIN_RELEASE_WRITER_IS_EXPLICIT'],
  ['trusted_main_cache_prime',
    "if ('${{ steps.prime-cache.outputs.cache-hit }}' -ceq 'true') {",
    "if ('${{ steps.prime-cache.outputs.cache-hit }}' -ceq 'false') {",
    'CARGO_MISS_MUST_KEEP_EXISTING_RELEASE_OUTPUTS'],
  ['trusted_main_cache_prime', 'cargo clean --release',
    'cargo clean', 'TRUSTED_CLEAN_MUST_BE_RELEASE_SCOPED'],
  ['trusted_main_cache_prime', 'CACHE_SEED_RELEASE_CLEAN_FAILED',
    'CACHE_SEED_RELEASE_CLEAN_IGNORED', 'TRUSTED_RELEASE_CLEAN_MUST_FAIL_CLOSED'],
  ['trusted_main_cache_prime', '          cargo clean --release',
    "          $env:CARGO_TARGET_DIR = Join-Path $env:RUNNER_TEMP 'isolated-prime'\n          cargo clean --release",
    'TRUSTED_SEED_MUST_NOT_DRIFT_CARGO_TARGET_PATH'],
  ['trusted_main_cache_prime',
    'cargo build --locked --release -p okx-trading-engine -p okx-host-controller -p okx-host-launcher -p okx-research-service',
    'cargo build --locked --release -p okx-trading-engine', 'TRUSTED_SEED_MUST_COMPILE_ALL_FOUR_OWNERS'],
  ['trusted_main_cache_prime',
    'cargo build --locked --release -p okx-trading-engine --timings',
    'cargo build --locked --release -p okx-host-launcher --timings', 'TRUSTED_ENGINE_PRIME_MUST_MATCH_PR_PACKAGE'],
  ['trusted_main_cache_prime',
    'cargo build --locked --release -p okx-trading-engine --timings',
    'cargo build --locked --release -p okx-trading-engine', 'TRUSTED_ENGINE_PRIME_MUST_MATCH_PR_CARGO_FLAGS'],
  ['trusted_main_cache_prime', 'CACHE_SEED_ENGINE_ONLY_BUILD_FAILED',
    'ENGINE_PRIME_FAILURE_IGNORED', 'TRUSTED_ENGINE_ONLY_BUILD_MUST_FAIL_CLOSED'],
  ['trusted_main_cache_prime', "ENGINE_ONLY_RELEASE_CACHE_STATS=$($engineStats -join '')",
    'ENGINE_ONLY_RELEASE_CACHE_STATS_HIDDEN', 'ENGINE_ONLY_COMPILER_CACHE_EVIDENCE_REQUIRED'],
  ['trading_engine_build_windows',
    'cargo build --locked --release -p okx-trading-engine --timings',
    'cargo build --locked --release -p okx-trading-engine', 'ENGINE_ONLY_CARGO_TIMINGS_REQUIRED'],
  ['trading_engine_build_windows',
    'cargo build --locked --release -p okx-trading-engine -p okx-host-controller -p okx-host-launcher -p okx-research-service --timings',
    'cargo build --locked --release -p okx-trading-engine --timings', 'FULL_RELEASE_MUST_BUILD_ALL_FOUR_FRESH'],
  ['trading_engine_build_windows', 'WINDOWS_RELEASE_CARGO_TIMING_EVIDENCE_MISSING',
    'TIMING_HTML_OPTIONAL', 'FULL_RELEASE_TIMING_PROOF_REQUIRED'],
  ['trading_engine_build_windows',
    'name: windows-release-cargo-timings-${{ github.event.pull_request.head.sha }}',
    'name: okx-windows-bundle-${{ github.event.pull_request.head.sha }}', 'TIMING_ARTIFACT_MUST_BE_SEPARATE'],
  ['trading_engine_build_windows', '          path: target/cargo-timings/*.html',
    '          path: ${{ runner.temp }}\\okx-windows-bundle', 'TIMING_ARTIFACT_MUST_CONTAIN_HTML'],
  ['trading_engine_build_windows',
    "@('okx-agent.exe', 'okx-host-control.exe', 'okx-host-launcher.exe', 'okx-research-service.exe')",
    "@('okx-agent.exe')", 'EXACT_FOUR_EXE_BUILD_SET_REQUIRED'],
  ['trading_engine_build_windows', 'components = $components',
    'components = [ordered]@{}', 'EXACT_FOUR_COMPONENT_MANIFEST_REQUIRED'],
  ['trading_engine_build_windows', "Set-Content -LiteralPath (Join-Path $dist 'manifest.json') -Encoding utf8NoBOM",
    "Set-Content -LiteralPath (Join-Path $dist 'not-manifest.json') -Encoding utf8NoBOM",
    'SHIPPING_MANIFEST_REQUIRED'],
]) rejectReleaseCacheMutation(id, before, after, reason);
// Reversing the commands leaves Engine-only features polluted by the broad
// four-owner unification even when both builds eventually succeed.
const engineSeedCommand = 'cargo build --locked --release -p okx-trading-engine --timings';
const allOwnersSeedCommand = 'cargo build --locked --release -p okx-trading-engine -p okx-host-controller -p okx-host-launcher -p okx-research-service';
let reversedSeed = changeJobInput(source, 'trusted_main_cache_prime',
  engineSeedCommand, '__SCCACHE_ENGINE_SEED_SWAP__');
reversedSeed = changeJobInput(reversedSeed, 'trusted_main_cache_prime',
  allOwnersSeedCommand, engineSeedCommand);
reversedSeed = changeJobInput(reversedSeed, 'trusted_main_cache_prime',
  '__SCCACHE_ENGINE_SEED_SWAP__', allOwnersSeedCommand);
assert.throws(() => validate(reversedSeed, workflows),
  'TRUSTED_ENGINE_SEED_MUST_PRECEDE_FOUR_OWNER_BUILD');
function rejectReleaseNamedStepMutation(name, before, after, reason) {
  const title = `      - name: ${name}\n`;
  const begin = source.indexOf(title);
  assert.ok(begin >= 0, `RELEASE_NAMED_STEP_MISSING:${reason}`);
  const end = source.indexOf('\n      - ', begin + title.length);
  assert.ok(end > begin, `RELEASE_NAMED_STEP_END_MISSING:${reason}`);
  const step = source.slice(begin, end);
  assert.ok(step.includes(before), `RELEASE_NAMED_STEP_MUTATION_MISSING:${reason}`);
  const mutated = source.slice(0, begin) + step.replace(before, after) + source.slice(end);
  assert.throws(() => validate(mutated, workflows), `RELEASE_NAMED_STEP_GUARD_MUST_FAIL_CLOSED:${reason}`);
}
const releaseWriterStep = 'Enable trusted main Windows release compiler cache writer';
rejectReleaseNamedStepMutation(releaseWriterStep, "'${{ github.ref }}' -cne 'refs/heads/main'",
  "'${{ github.ref }}' -cne 'refs/heads/feature'", 'EXACT_MAIN_REF');
rejectReleaseNamedStepMutation(releaseWriterStep, '@(git status --porcelain).Count -ne 0',
  '@(git status --porcelain).Count -lt 0', 'CLEAN_CHECKOUT_REQUIRED');
for (const name of ['Build standalone Engine component', 'Build deployable Windows binaries']) {
  for (const [before, after, reason] of [
    ["$sourceHead -cne '${{ github.event.pull_request.head.sha }}'",
      "$sourceHead -cne '${{ github.sha }}'", 'POSTBUILD_IMMUTABLE_PR_SOURCE'],
    ['(git rev-parse HEAD).Trim() -cne $sourceHead',
      '$sourceHead -cne $sourceHead', 'POSTBUILD_HEAD_NOT_MUTATED'],
    ["(git rev-parse 'HEAD^{tree}').Trim() -cne $sourceTree",
      '$sourceTree -cne $sourceTree', 'POSTBUILD_TREE_NOT_MUTATED'],
    ['@(git status --porcelain).Count -ne 0',
      '@(git status --porcelain).Count -lt 0', 'POSTBUILD_WORKTREE_CLEAN'],
  ]) rejectReleaseNamedStepMutation(name, before, after, `${name}:${reason}`);
  const postBuildMarker = name === 'Build standalone Engine component'
    ? 'ENGINE_RELEASE_SOURCE_MUTATED_AFTER_BUILD'
    : 'WINDOWS_RELEASE_SOURCE_MUTATED_AFTER_BUILD';
  rejectReleaseNamedStepMutation(name, postBuildMarker, 'POSTBUILD_SOURCE_CHECK_REMOVED',
    `${name}:MUST_FAIL_CLOSED_ON_POSTBUILD_SOURCE_MUTATION`);
}
rejectReleaseNamedStepMutation('Build deployable Windows binaries', 'source_head_sha = $sourceHead',
  'source_head_sha = $null', 'PER_COMPONENT_SOURCE_SHA_PROOF_REQUIRED');
rejectReleaseNamedStepMutation('Build deployable Windows binaries', 'source_tree = $sourceTree',
  'source_tree = $null', 'PER_COMPONENT_TREE_PROOF_REQUIRED');
assert.throws(() => validate(changeJobInput(source, 'trusted_main_cache_prime',
  'UNTRUSTED_RESEARCH_SCCACHE_WRITER', 'UNVERIFIED_MAIN_WRITER'), workflows),
'TRUSTED_MAIN_WRITER_MUST_REVERIFY_CHECKOUT');
assert.throws(() => validate(changeJobInput(source, 'trusted_main_cache_prime',
  "        if: matrix.profile == 'research'\n        id: research-sccache",
  "        id: research-sccache"), workflows),
'MAIN_NON_RESEARCH_PRIME_MUST_NOT_INSTALL_SCCACHE');
for (const id of ['research_ipc_windows', 'research_clippy_windows', 'research_service_tests_windows',
  'research_component_release_windows']) {
  assert.throws(() => validate(changeJobInput(source, id,
    'continue-on-error: true # Cache observability must not replace',
    'continue-on-error: false # Cache observability must not replace'), workflows),
  `SCCACHE_STATS_MUST_REJECT_BLOCKING_DIAGNOSTIC:${id}`);
}
for (const name of [
  'Trusted Windows test compiler cache statistics',
  'Trusted Research compiler cache statistics',
  'Trusted Windows release compiler cache statistics',
]) {
  const mutated = changeNamedStepInput(source, 'trusted_main_cache_prime', name,
    'continue-on-error: true', 'continue-on-error: false');
  assert.throws(() => validate(mutated, workflows),
    `TRUSTED_SCCACHE_STATS_MUST_REJECT_BLOCKING_DIAGNOSTIC:${name}`);
}
assert.throws(() => validate(changeJobInput(source, 'research_service_tests_windows',
  '          shared-key: research-service-windows', '          shared-key: trading-engine-tests-windows'), workflows),
  'RESEARCH_PR_MUST_RESTORE_ITS_OWN_TRUSTED_MAIN_CACHE');
assert.throws(() => validate(changeJobInput(source, 'research_component_release_windows',
  '          save-if: false', '          save-if: true'), workflows),
  'RESEARCH_COMPONENT_RELEASE_MUST_NOT_WRITE_TRUSTED_MAIN_CACHE');
assert.throws(() => validate(changeJobInput(source, 'research_component_release_windows',
  '          shared-key: research-service-windows', '          shared-key: trading-engine-release-windows'), workflows),
  'RESEARCH_COMPONENT_RELEASE_MUST_NOT_RESTORE_ENGINE_CACHE');
assert.throws(() => validate(changeJobInput(source, 'required_ci',
  'needs.research_component_release_windows.outputs.research_component_sha256',
  'needs.research_service_tests_windows.outputs.research_component_sha256'), workflows),
  'READY_CANNOT_ACCEPT_A_RELEASE_WITHOUT_COMPONENT_JOB_DIGEST');
assert.throws(() => validate(changeJobInput(source, 'component_impact',
  'research|research-host) edge_required=true', 'research) edge_required=true'), workflows),
  'ADDING_HOST_CANNOT_DROP_RESEARCH_EDGE_CONTRACTS');
assert.throws(() => validate(changeJobInput(source, 'component_impact',
  'engine|host-controller|host-launcher) edge_required=',
  'engine|research-host|host-controller|host-launcher) edge_required='), workflows),
  'MIXED_RESEARCH_HOST_CANNOT_BECOME_EDGE_OPTIONAL');
for (const stepHeader of [
  '      - uses: actions/setup-node@949feb2413d6458794dcd2491c4babbbce0c15c1 # v7.1.0',
  '      - name: Install isolated Research MCP/DO/WSS fixture dependencies',
  '      - name: Research owner live loopback MCP DO WSS without Engine',
]) {
  assert.throws(() => validate(changeJobInput(source, 'research_service_tests_windows',
    stepHeader + '\n        if: ' + researchTransportCondition,
    stepHeader + "\n        if: needs.component_impact.outputs.research_only == 'true'"), workflows),
  'ADDING_HOST_CANNOT_BYPASS_RESEARCH_TRANSPORT:' + stepHeader);
}
assert.throws(() => validate(changeJobInput(source, 'research_component_release_windows',
  "if: github.event_name == 'pull_request' && needs.component_impact.outputs.build_required == 'true' && needs.component_impact.outputs.research_only == 'true'",
  "if: github.event_name == 'pull_request' && needs.component_impact.outputs.build_required == 'true' && (" + researchTransportCondition + ")"), workflows),
  'MIXED_MUST_NOT_PUBLISH_A_STANDALONE_RESEARCH_ARTIFACT');
assert.throws(() => validate(changeJobInput(source, 'research_component_release_windows',
  'RESEARCH_CARGO_TIMING_EVIDENCE_MISSING', 'TIMING_NOT_REQUIRED'), workflows),
  'RESEARCH_COMPONENT_RELEASE_CANNOT_SILENTLY_DROP_CARGO_TIMINGS');
assert.throws(() => validate(changeJobInput(source, 'research_ipc_windows',
  "if: github.event_name == 'pull_request' && needs.component_impact.outputs.build_required == 'true' && needs.component_impact.outputs.research_only == 'true'",
  "if: github.event_name == 'pull_request'"), workflows),
  'RESEARCH_IPC_RUNNER_CANNOT_RUN_FOR_FOREIGN_OWNERS');
assert.throws(() => validate(changeJobInput(source, 'research_ipc_windows',
  'RESEARCH_IPC_NOT_EXACT_PR_HEAD', 'RESEARCH_IPC_UNVERIFIED_HEAD'), workflows),
  'RESEARCH_IPC_RUNNER_MUST_CHECK_IMMUTABLE_HEAD');
assert.throws(() => validate(changeJobInput(source, 'research_ipc_windows',
  'RESEARCH_ONLY_REAL_MCP_DO_WSS_WITNESS_NOT_EXECUTED', 'SKIPPED_REAL_RESEARCH_WSS'), workflows),
  'RESEARCH_IPC_RUNNER_CANNOT_CLAIM_REAL_WSS_WITHOUT_RESULT');
assert.throws(() => validate(changeJobInput(source, 'research_ipc_windows',
  'edge_runtime::standalone_mcp_tests::standalone_catalog_reopens_through_real_mcp_do_websocket',
  'echo skipped-miniflare'), workflows),
  'RESEARCH_IPC_RUNNER_CANNOT_SKIP_MINIFLARE');
assert.throws(() => validate(changeJobInput(source, 'research_ipc_windows',
  'npm ci --prefix cloudflare/okx-mcp --ignore-scripts --no-audit --no-fund',
  'echo skipped-miniflare-dependencies'), workflows),
  'RESEARCH_IPC_MUST_INSTALL_REAL_MINIFLARE_DEPENDENCIES');
assert.throws(() => validate(changeJobInput(source, 'research_ipc_windows',
  '      - name: Research owner live loopback MCP DO WSS without Engine\n        shell: pwsh',
  '      - name: Research owner live loopback MCP DO WSS without Engine\n        if: false\n        shell: pwsh'), workflows),
  'RESEARCH_IPC_WSS_STEP_CANNOT_BE_CONDITIONALLY_SKIPPED');
for (const owner of ['research_ipc_windows', 'research_service_tests_windows',
  'research_component_release_windows']) {
  assert.throws(() => validate(changeJobInput(source, owner,
    'cargo fetch --locked --offline', 'echo skipped-cargo-cache-probe'), workflows),
  'RESEARCH_CARGO_CACHE_MUST_NOT_ASSUME_COMPLETE:' + owner);
  assert.throws(() => validate(changeJobInput(source, owner,
    'if ($LASTEXITCODE -eq 0) {', 'if ($true) {'), workflows),
  'OFFLINE_CARGO_MUST_FALL_BACK_ON_INCOMPLETE_CACHE:' + owner);
  assert.throws(() => validate(changeJobInput(source, owner,
    '$global:LASTEXITCODE = 0', '$global:LASTEXITCODE = 1'), workflows),
  'CARGO_OFFLINE_PROBE_MISS_CANNOT_FAIL_GITHUB_PWSH_WRAPPER:' + owner);
}
assert.throws(() => validate(changeJobInput(source, 'required_ci',
  "check_result '${{ needs.research_ipc_windows.result }}' success research-ipc",
  'true'), workflows),
  'SINGLE_CI_CANNOT_IGNORE_ACTUAL_RESEARCH_IPC_RESULT');
assert.throws(() => validate(changeJobInput(source, 'required_ci',
  "check_result '${{ needs.research_ipc_windows.result }}' skipped research-ipc",
  'true'), workflows),
  'SINGLE_CI_MUST_REQUIRE_IPC_SKIP_ON_OTHER_SCOPES');
assert.throws(() => validate(changeJobInput(source, 'trusted_main_cache_prime',
  "matrix.profile == 'research' && steps.prime-cache.outputs.cache-hit != 'true'", 'false'), workflows),
  'RESEARCH_CACHE_PRIME_MUST_NOT_BE_SILENTLY_DISABLED');
assert.throws(() => validate(changeNamedStepInput(source, 'trading_engine_regressions_windows',
  'Serial terminal release source-frontier regression', 'OKX_FINANCE_WRITE_PHASE_V2', 'OKX_FINANCE_WRITE_PHASE_V1'), workflows),
  'TERMINAL_DIAGNOSTICS_MUST_FOLLOW_CURRENT_OWNER_SCHEMA');
assert.throws(() => validate(source.replace('BOTH_TERMINAL_SOURCE_FRONTIER_WITNESSES_REQUIRED',
  'WE_DID_NOT_VERIFY_THE_TWO_TESTS'), workflows));
assert.throws(() => validate(source.replace(
  'trade_service::terminal_release::tests::stale_ -- --test-threads 1 --show-output',
  'trade_service::terminal_release::tests::stale_ -- --test-threads 1'), workflows),
  'TERMINAL_SOURCE_SUCCESS_PHASES_MUST_BE_OBSERVABLE');
for (const [before, after] of [
  ['TERMINAL_NO_RESERVATION_WITNESS_REQUIRED', 'TERMINAL_WITNESS_SKIPPED'],
  ['missing_real_sql_reservation_denies_opening_but_not_reduction', 'irrelevant_test'],
  ['--exact --test-threads 1', '--test-threads 1'],
  [String.raw`test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; [1-9][0-9]* filtered out;`,
    String.raw`test result: ok\. 0 passed; 0 failed; 0 ignored; 0 measured; [1-9][0-9]* filtered out;`],
  [String.raw`(?m)^test ' + [regex]::Escape($testName) + ' \.\.\. ok$') -or`,
    String.raw`(?m)^test ' + [regex]::Escape($testName) + ' \.\.\. ok$') -and`],
]) {
  const mutated = changeNamedStepInput(source, 'trading_engine_regressions_windows',
    'Serial terminal release source-frontier regression', before, after);
  assert.notEqual(mutated, source);
  assert.throws(() => validate(mutated, workflows), 'TERMINAL_NO_RESERVATION_MUST_RUN_EXACT_WITNESS');
}
assert.throws(() => validate(source.replace('SOURCE_CAPTURE_QUEUE_RETRY_NEGATIVE_TEST_NOT_EXECUTED',
  'SOURCE_CAPTURE_QUEUE_NEGATIVE_TEST_SKIPPED'), workflows),
  'FINITE_SOURCE_READ_RETRY_NEGATIVE_MUST_EXECUTE_IN_FULL_WINDOWS_ENGINE');
assert.throws(() => validate(source.replace('NATIVE_BASE_RETENTION=KEEP_ACCEPTED_ROLLBACK_ORIGINS',
  'gh release delete "$old" --cleanup-tag --yes'), workflows));
assert.throws(() => validate(source.replace('NATIVE_ACCOUNT_CATALOG_ALL_SIX_TESTS_REQUIRED',
  'WE_DID_NOT_VERIFY_THE_SIX_TESTS'), workflows));
assert.throws(() => validate(source.replace("$testArgs += @('--skip','accounts::native_connect_contracts::')",
  "# no catalog exclusion"), workflows));
assert.throws(() => validate(source.replace('stale_bill_coverage_blocks_settlement_after_inspect',
  'stale_bill_not_covered'), workflows));
assert.throws(() => validate(source.replace('always() &&\n        github.event_name',
  'github.event_name'), workflows));
assert.throws(() => validate(source.replace("inputs.prime_windows_cargo_cache == true", "true"), workflows));
assert.throws(() => validate(changeJobInput(source, 'trusted_main_cache_prime',
  "github.event_name == 'workflow_dispatch' &&", "github.event_name == 'pull_request' &&"), workflows));
assert.throws(() => validate(changeJobInput(source, 'trusted_main_cache_prime',
  "github.event_name == 'workflow_dispatch' &&", "github.event_name == 'push' &&"), workflows),
  'MAIN_PUSH_MUST_NOT_TRIGGER_COMPILER_CACHE_PRIME');
assert.throws(() => validate(source.replace('"research_only=true" >> "$GITHUB_OUTPUT"', 'true'), workflows));
assert.throws(() => validate(source.replace('RESEARCH_COMPONENT_EXACT_THREE_FILE_PROOF_FAILED', 'BYPASS'), workflows));
assert.throws(() => validate(source.replace(acceptedWorkflowPath,
  String.raw`test("^\\.github/workflows/ci\\.yml$")`), workflows),
  'MAIN_MUST_ACCEPT_GITHUB_REF_WORKFLOW_PATH');
assert.throws(() => validate(source.replace(acceptedWorkflowPath,
  String.raw`test("^\\.github/workflows/ci\\.yml.*$")`), workflows),
  'MAIN_MUST_REJECT_OTHER_WORKFLOWS');
const publisherIndex = componentPublisher.indexOf(acceptedWorkflowPath);
assert.ok(publisherIndex >= 0, 'COMPONENT_PUBLISHER_TRUST_FILTER');
const nativePublisherIndex = source.indexOf(acceptedWorkflowPath, source.indexOf('\n  publish_accepted_windows_release:\n'));
assert.ok(nativePublisherIndex > source.indexOf(acceptedWorkflowPath), 'NATIVE_PUBLICATION_HAS_OWN_TRUST_FILTER');
assert.ok(nativePublisherIndex >= 0, 'NATIVE_PUBLISHER_PATH_FILTER_PRESENT');
assert.throws(() => validate(source.slice(0, nativePublisherIndex) +
  String.raw`test("^\\.github/workflows/ci\\.yml.*$")` +
  source.slice(nativePublisherIndex + acceptedWorkflowPath.length), workflows),
  'NATIVE_PUBLISHER_MUST_REJECT_OTHER_WORKFLOWS');
assert.throws(() => validate(source, workflows, componentPublisher.slice(0, publisherIndex) +
  String.raw`test("^\\.github/workflows/ci\\.yml$")` +
  componentPublisher.slice(publisherIndex + acceptedWorkflowPath.length)),
  'PUBLISHER_MUST_ACCEPT_GITHUB_REF_WORKFLOW_PATH');
assert.throws(() => validate(source, workflows, componentPublisher.slice(0, publisherIndex) +
  String.raw`test("^\\.github/workflows/ci\\.yml.*$")` +
  componentPublisher.slice(publisherIndex + acceptedWorkflowPath.length)),
  'PUBLISHER_MUST_REJECT_OTHER_WORKFLOWS');
assert.throws(() => validate(source.replace(
  '.status == "completed" and .conclusion == "success" and .run_attempt == 1',
  '.status == "completed" and .conclusion == "success" and .run_attempt > 0'), workflows),
  'MAIN_REUSE_MUST_REJECT_REPLAYED_SECOND_ATTEMPT');
assert.throws(() => validate(source.replace(
  '-f head_sha="$head_sha" -f event=pull_request -f per_page=100',
  '-f head_sha="$head_sha" -f event=pull_request -f status=completed -f per_page=100'), workflows),
  'MAIN_REUSE_MUST_NOT_QUERY_BROKEN_GITHUB_STATUS_FILTER');
assert.throws(() => validate(source.replace(
  'ACCEPTED_MAIN_READY_UNPROVEN', 'ACCEPTED_MAIN_READY_UNVERIFIED'), workflows),
  'MAIN_REUSE_MISSING_READY_PROOF_MUST_REMAIN_FATAL');
assert.throws(() => validate(changeJobInput(source, 'publish_accepted_windows_release',
  '-f head_sha="$head" -f event=pull_request -f per_page=100',
  '-f head_sha="$head" -f event=pull_request -f status=completed -f per_page=100'), workflows));
assert.throws(() => validate(source, workflows, mutatePublisher(
  '-f head_sha="$head" -f event=pull_request -f per_page=100',
  '-f head_sha="$head" -f event=pull_request -f status=completed -f per_page=100')));
assert.throws(() => validate(source.replace('all(.jobs[]; .run_id == $run and .head_sha == $head and .run_attempt == 1)',
  'all(.jobs[]; .run_id == $run)'), workflows),
  'NATIVE_PUBLISHER_REQUIRES_SAME_HEAD_AND_ATTEMPT_JOBS');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'all(.jobs[]; .run_id == $run and .head_sha == $head and .run_attempt == 1)',
  'all(.jobs[]; .run_id == $run and .head_sha == $head)')),
  'RESEARCH_PUBLISHER_REJECTS_MIXED_FIRST_AND_RERUN_JOB_EVIDENCE');
assert.throws(() => validate(source, workflows, mutatePublisher(
  '"research-tests"', '"research-owner-v3-windows"')),
  'RESEARCH_PUBLISHER_CANNOT_ACCEPT_UNPROVEN_V3_JOB_ALIAS');
assert.throws(() => validate(source.replace(
  'RESEARCH_READY_STATUS_POLICY=okx.github.actions.research-ready/v4',
  'RESEARCH_READY_STATUS_POLICY=okx.github.actions.research-ready/v1'), workflows),
  'RESEARCH_V4_READY_POLICY_CANNOT_REVERT_TO_V1_PROTECTED_NAMES');
assert.throws(() => validate(source.replace('"$attempt" == 1', '"$attempt" =~ ^[1-9]'), workflows),
  'NATIVE_PUBLISHER_MUST_REJECT_SECOND_ATTEMPT');
assert.throws(() => validate(source.replace('runs/$candidate/attempts/$attempt/jobs?per_page=100',
  'runs/$candidate/jobs?per_page=100'), workflows),
  'NATIVE_PUBLISHER_MUST_USE_EXACT_ATTEMPT_JOB_LIST');
assert.throws(() => validate(changeJobInput(source, 'publish_accepted_windows_release',
  '.head_sha == $head and .run_attempt == 1 and', '.head_sha == $head and .run_attempt > 0 and'),
  workflows), 'NATIVE_PUBLISHER_REQUIRES_FIRST_ATTEMPT_RUN');
assert.throws(() => validate(changeJobInput(source, 'publish_accepted_windows_release',
  '"engine-finance"', '"engine-windows-SKIPPED"'),
  workflows), 'NATIVE_PUBLISHER_MUST_REQUIRE_REAL_FINANCIAL_ACCEPTANCE');
assert.throws(() => validate(changeJobInput(source, 'publish_accepted_windows_release',
  '.workflow_run.head_repository_id == 1388071566 and', 'true and'), workflows),
  'NATIVE_PUBLISHER_MUST_MATCH_ARTIFACT_ORIGIN');
assert.throws(() => validate(source.replace('NO_EXACT_FIRST_ATTEMPT_FULL_NATIVE_READY_PR_ARTIFACT',
  'No fresh bundle, skipping publication'), workflows),
  'NATIVE_PUBLISHER_MUST_NOT_FAKE_GREEN_MISSING_RELEASE');
assert.throws(() => validate(source.replace('RESEARCH_ONLY_REAL_MCP_DO_WSS_WITNESS_NOT_EXECUTED', 'BYPASS'), workflows));
assert.throws(() => validate(source.replace('name: okx-research-component-${{ github.event.pull_request.head.sha }}',
  'name: okx-windows-bundle-${{ github.event.pull_request.head.sha }}'), workflows));
assert.throws(() => validate(source.replace("schema = 'okx.windows.host-component/v2'",
  "schema = 'okx.windows.native/v1'"), workflows),
  'HOST_COMPONENT_SCHEMA_CANNOT_IMPERSONATE_NATIVE_RELEASESET');
assert.throws(() => validate(source.replace("activation_policy = 'accepted_main_ready'",
  "activation_policy = 'unconditional'"), workflows),
  'HOST_COMPONENT_MUST_REQUIRE_ACCEPTED_MAIN_READY');
assert.throws(() => validate(source.replace(
  "needs.component_impact.outputs.component_scope == 'host-launcher')\n        uses: actions/upload-artifact",
  "needs.component_impact.outputs.component_scope == 'full')\n        uses: actions/upload-artifact"), workflows),
  'HOST_COMPONENT_CANNOT_BE_MINTED_FROM_FULL_SCOPE');
assert.throws(() => validate(source, workflows, mutatePublisher('test "sha256:$digest" = "$artifact_digest"', 'true')));
assert.throws(() => validate(source, workflows, mutatePublisher('${owner^^}_RELEASE_PROVENANCE=IMMUTABLE',
  'gh release delete "$old" --cleanup-tag --yes')));
assert.throws(() => validate(source, workflows, mutatePublisher(
  '-F draft=true -F prerelease=false', '-F draft=false -F prerelease=false')),
  'RESEARCH_RELEASE_MUST_STAGE_DRAFT_FIRST');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'gh api --paginate "/repos/$GITHUB_REPOSITORY/releases?per_page=100"',
  'gh api "/repos/$GITHUB_REPOSITORY/releases/tags/$tag"')),
  'RESEARCH_DRAFT_MUST_BE_LOCATED_IN_AUTHENTICATED_RELEASE_LIST');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'if ($matches | length) > 1 then error("COMPONENT_RELEASE_TAG_COLLISION")',
  'if ($matches | length) > 1 then $matches[0]')),
  'COMPONENT_RELEASE_TAG_COLLISION_MUST_FAIL_CLOSED');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'gh api "/repos/$GITHUB_REPOSITORY/releases/$release_id"',
  'gh api "/repos/$GITHUB_REPOSITORY/releases/tags/$tag"')),
  'DRAFT_CANNOT_BE_READ_BY_PUBLISHED_TAG_ENDPOINT');
assert.throws(() => validate(source, workflows, mutatePublisher(
  '.id == $id and .tag_name == $tag and .target_commitish == $main',
  '.tag_name == $tag and .target_commitish == $main')),
  'RESEARCH_RELEASE_READBACK_REQUIRES_NUMERIC_ID_MATCH');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'COMPONENT_DRAFT_ORIGIN_NOT_FOUND', 'DRAFT_ORIGIN_UNKNOWN_IGNORED')),
  'RESEARCH_RELEASE_MUST_REJECT_ABSENT_DRAFT_ORIGIN');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'test "$sha" = "$ACCEPTED_MAIN"', 'test "$sha" != "$ACCEPTED_MAIN"')),
  'RESEARCH_PUBLISHED_TAG_CANNOT_POINT_TO_DIFFERENT_SOURCE');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'verify_tag_target required', 'verify_tag_target optional')),
  'RESEARCH_PUBLISHED_RELEASE_MUST_HAVE_AN_ACTUAL_TAG_REF');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'object="$(gh api "/repos/$GITHUB_REPOSITORY/git/tags/$sha")"',
  'object="$(gh api "/repos/$GITHUB_REPOSITORY/git/commits/$sha")"')),
  'RESEARCH_ANNOTATED_TAG_TARGET_MUST_BE_PEELED');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'test "$present" = "$expected"', 'true')),
  'RESEARCH_UPLOAD_422_MUST_NOT_BYPASS_DIGEST');
assert.throws(() => validate(source, workflows, componentPublisher.replaceAll(
  'all(.assets[]; .state == "uploaded")', 'all(.assets[]; .state == "starter")')),
  'RESEARCH_PARTIAL_STARTER_ASSETS_MUST_NOT_PUBLISH');
assert.throws(() => validate(source, workflows, componentPublisher.replaceAll(
  '[[ "$asset_id" =~ ^[1-9][0-9]*$ ]]', 'true')),
  'RESEARCH_ASSET_IDS_MUST_BE_POSITIVE');
assert.throws(() => validate(source, workflows, componentPublisher.replaceAll(
  '.assets[] | select(.name == $n) | .size', '.assets[] | select(.name == $n) | .url')),
  'RESEARCH_RELEASE_ASSET_SIZE_MUST_MATCH_LOCAL_BYTES');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'https://uploads.github.com/repos/$GITHUB_REPOSITORY/releases/$release_id/assets?name=$name',
  'https://uploads.github.com/repos/$GITHUB_REPOSITORY/releases/999/assets?name=$name')),
  'RESEARCH_DRAFT_UPLOAD_MUST_TARGET_SELECTED_RELEASE_ID');
assert.throws(() => validate(source, workflows, mutatePublisher(
  '--data-binary "@$RUNNER_TEMP/$name"',
  '--data-binary @"$RUNNER_TEMP/unverified-file"')),
  'RESEARCH_RELEASE_MUST_UPLOAD_EXACT_VERIFIED_BYTES');
assert.throws(() => validate(source, workflows, mutatePublisher(
  '-H "Authorization: Bearer $GH_TOKEN"', '-H "Authorization: Bearer invalid"')),
  'RESEARCH_DRAFT_UPLOAD_REQUIRES_GITHUB_TOKEN');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'test "$present" = "$expected"', 'gh release upload "$tag" "$RUNNER_TEMP/$name" --clobber')),
  'RESEARCH_RELEASE_NEVER_CLOBBERS_EXISTING_ASSET');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'if ! gh api --method PATCH "/repos/$GITHUB_REPOSITORY/releases/$release_id"',
  'if ! gh release edit "$tag" --draft=false')),
  'RESEARCH_DRAFT_MUST_PUBLISH_BY_SELECTED_NUMERIC_ID');
assert.throws(() => validate(source, workflows, mutatePublisher(
  '-F draft=false > "$RUNNER_TEMP/component-release-publish.json"',
  '-F draft=true > "$RUNNER_TEMP/component-release-publish.json"')),
  'RESEARCH_RELEASE_ONLY_PUBLISHED_AFTER_COMPLETE_PROOF');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'COMPONENT_DRAFT_CREATE_AMBIGUOUS_VERIFY_ORIGIN', 'DRAFT_CREATE_ERROR_IGNORED')),
  'AMBIGUOUS_RELEASE_CREATE_MUST_TRIGGER_PROVENANCE_READBACK');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'COMPONENT_DRAFT_PUBLISH_AMBIGUOUS_VERIFY_RELEASE', 'DRAFT_PUBLISH_ERROR_IGNORED')),
  'AMBIGUOUS_DRAFT_PUBLISH_MUST_TRIGGER_FINAL_READBACK');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'jq -e --arg zip "$zip_name" --arg origin "$origin_name" \'([.assets[].name] | sort) ==', 'jq -e \'true ==')),
  'RESEARCH_RELEASE_MUST_NOT_PUBLISH_INCOMPLETE_DRAFT');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'if jq -e \'.draft == true\' <<<"$release"; then',
  'if true; then')),
  'PUBLISHED_RESEARCH_RELEASE_MUST_NOT_ACCEPT_NEW_ASSETS');
assert.throws(() => validate(source, workflows, mutatePublisher(
  'test "$(jq -r .id <<<"$published")" = "$release_id"',
  'true')),
  'RESEARCH_PUBLISHED_TAG_MUST_BIND_NUMERIC_RELEASE_ID');
assert.throws(() => validate(source, workflows, mutatePublisher(
  '.workflow_run.head_repository_id == 1388071566 and', 'true and')));
assert.throws(() => validate(source, workflows, mutatePublisher(
  '.head_repository.id == 1388071566) |', 'true) |')));
assert.throws(() => validate(source.replace('.commits[-1].sha == $head', 'true'), workflows));
assert.throws(() => validate(changeJobInput(source, 'required_ci',
  "test '${{ needs.component_impact.outputs.native_proof }}' = RESEARCH_OWNER_ONLY", 'true'), workflows));
assert.throws(() => validate(source.replace('node scripts/ci-finance-witness-manifest.cjs --verify-report', 'echo skipped'), workflows));
assert.throws(() => validate(changeJobInput(source, 'trading_engine_acceptance_windows',
  'npm ci --prefix cloudflare/okx-mcp --ignore-scripts --no-audit --no-fund',
  'echo skipped-npm-install'), workflows),
  'FINANCE_COLLECTOR_RETAINED_WORKERD_TRANSPORT_NEEDS_LOCKED_NPM');
assert.throws(() => validate(changeJobInput(source, 'trading_engine_isolation_windows',
  'cargo build --locked -p okx-research-service --bin okx-research-load-fixture --features test-fixture',
  'echo fake-research-load-fixture'), workflows),
  'REAL_ENGINE_RESEARCH_T10_FIXTURE_MUST_BE_COMPILED');
assert.throws(() => validate(changeJobInput(source, 'trading_engine_isolation_windows',
  "$env:OKX_RESEARCH_LOAD_FIXTURE_EXE = (Resolve-Path 'target/debug/okx-research-load-fixture.exe').Path",
  '$env:OKX_RESEARCH_LOAD_FIXTURE_EXE = $null'), workflows),
  'ENGINE_RESEARCH_T10_TESTS_MUST_HAVE_TWO_REAL_FIXTURE_PATHS');
for (const [before, after, reason] of [
  ["check_result '${{ needs.trading_engine_isolation_windows.result }}' success engine-isolation",
    "check_result '${{ needs.trading_engine_isolation_windows.result }}' skipped engine-isolation",
    'FULL_ENGINE_CANNOT_SKIP_ISOLATION'],
  ["check_result '${{ needs.trading_engine_isolation_windows.result }}' skipped engine-isolation",
    "check_result '${{ needs.trading_engine_isolation_windows.result }}' success engine-isolation",
    'SCOPED_OWNERS_CANNOT_INVOKE_ENGINE_ISOLATION'],
]) {
  const mutated = changeJobInput(source, 'required_ci', before, after);
  assert.notEqual(mutated, source, `ISOLATION_GATE_MUTATION_MISSING:${reason}`);
  assert.throws(() => validate(mutated, workflows), reason);
}
assert.throws(() => validate(changeJobInput(source, 'trading_engine_isolation_windows',
  "needs.component_impact.outputs.native_required != 'false'",
  "needs.component_impact.outputs.native_required == 'false'"), workflows),
  'FULL_ENGINE_MUST_RUN_ISOLATION');
assert.throws(() => validate(changeJobInput(source, 'trading_engine_isolation_windows',
  'PROTECTION_CLEANUP_EXACT_SEVEN_TESTS_MISSING', 'SQL_CLEANUP_CHECK_REMOVED'), workflows),
  'SQL_CLEANUP_SEVEN_WITNESSES_MUST_REMAIN');
assert.throws(() => validate(changeJobInput(source, 'trading_engine_isolation_windows',
  'STANDALONE_RESEARCH_MCP_WITNESS_NOT_RUN', 'RESEARCH_LOOPBACK_UNVERIFIED'), workflows),
  'REAL_MCP_RESEARCH_NEGATIVE_CHECK_MUST_REMAIN');
assert.throws(() => validate(changeJobInput(source, 'trading_engine_isolation_windows',
  'MCP_NATIVE_LOAD_RECEIPT_INVALID', 'MCP_LOAD_RECEIPT_SKIPPED'), workflows),
  'MCP_LOAD_RECEIPT_MUST_REMAIN_STRICT');
assert.throws(() => validate(changeJobInput(source, 'trading_engine_regressions_windows',
  'cargo build --locked -p okx-research-service --bin okx-research-load-fixture --features test-fixture',
  'echo fake-research-load-fixture'), workflows),
  'ENGINE_REGRESSION_FIXTURE_BUILD_MUST_NOT_DISAPPEAR');
assert.throws(() => validate(changeJobInput(source, 'trading_engine_regressions_windows',
  "$env:OKX_RESEARCH_LOAD_FIXTURE_EXE = (Resolve-Path 'target/debug/okx-research-load-fixture.exe').Path",
  '$env:OKX_RESEARCH_LOAD_FIXTURE_EXE = $null'), workflows),
  'ENGINE_REGRESSION_TESTS_MUST_USE_REAL_FIXTURE_PATH');
for (const [job, before, after, reason] of [
  ['trading_engine_regressions_windows', 'NATIVE_REGRESSION_PACKAGE_ZERO_EXECUTED_TESTS_$package', 'NATIVE_REGRESSION_ZERO_TESTS_ALLOWED', 'ZERO_TEST_PACKAGE_MUST_NOT_GO_GREEN'],
  ['trading_engine_regressions_windows', 'Where-Object { $_ -gt 0 }', 'Where-Object { $_ -ge 0 }', 'ZERO_TEST_TARGETS_MUST_NOT_COUNT_AS_COVERAGE'],
  ['trading_engine_regressions_windows', '$passedByTarget.Add([int]$Matches[1])', 'Write-Host "ignoring passed count"', 'PACKAGE_TEST_COUNTER_CANNOT_BE_SKIPPED'],
  ['trading_engine_isolation_windows', windowsIpcSummary, String.raw`test result: ok\. 9 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;`, 'FULL_WINDOWS_IPC_NINE_CANNOT_PASS'],
  ['trading_engine_isolation_windows', windowsIpcSummary, String.raw`test result: ok\. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;`, 'FULL_WINDOWS_IPC_ELEVEN_CANNOT_PASS'],
  ['trading_engine_isolation_windows', windowsIpcSummary, String.raw`test result: ok\. [1-9][0-9]* passed;`, 'FULL_WINDOWS_IPC_VAGUE_COUNT_CANNOT_PASS'],
]) {
  const mutated = changeJobInput(source, job, before, after);
  assert.notEqual(mutated, source, `MISSING_REGRESSION_MUTATION:${reason}`);
  assert.throws(() => validate(mutated, workflows), reason);
}
// Apply each mutation *before* asserting failure: a stale `before` substring
// must not count as a successfully exercised negative control.
function rejectFinanceDenialMutation(before, after, reason) {
  const mutated = changeNamedStepInput(source, 'trading_engine_regressions_windows',
    'Engine rejects Research owner attempts to mutate Native finance', before, after);
  assert.notEqual(mutated, source, `MISSING_FINANCE_DENIAL_MUTATION:${reason}`);
  assert.throws(() => validate(mutated, workflows), reason);
}
rejectFinanceDenialMutation(
  '      - name: Engine rejects Research owner attempts to mutate Native finance',
  '      - name: Engine finance denial skipped',
  'ENGINE_RESEARCH_FINANCE_DENIAL_STEP_CANNOT_DISAPPEAR');
rejectFinanceDenialMutation(
  'query::public_dispatch_tests::research_owner_handoff_cannot_change_native_finance_files_or_enqueue_writes',
  'query::public_dispatch_tests::irrelevant_readonly_test',
  'ENGINE_RESEARCH_FINANCE_DENIAL_MUST_RUN_EXACT_TEST_NAME');
rejectFinanceDenialMutation(
  "$testName = 'query::public_dispatch_tests::research_owner_handoff_cannot_change_native_finance_files_or_enqueue_writes'",
  "$testName = 'query::public_dispatch_tests::irrelevant_readonly_test'",
  'ENGINE_RESEARCH_FINANCE_DENIAL_MUST_VALIDATE_THE_ACTUAL_TEST_LINE');
rejectFinanceDenialMutation(
  'research_owner_handoff_cannot_change_native_finance_files_or_enqueue_writes -- --exact --test-threads 1',
  'research_owner_handoff_cannot_change_native_finance_files_or_enqueue_writes -- --test-threads 1',
  'ENGINE_RESEARCH_FINANCE_DENIAL_MUST_RETAIN_EXACT_MATCH');
rejectFinanceDenialMutation(
  'test result: ok\\. 1 passed; 0 failed; 0 ignored; 0 measured; [1-9][0-9]* filtered out;',
  'test result: ok\\. 0 passed; 0 failed; 0 ignored; 0 measured; [1-9][0-9]* filtered out;',
  'ENGINE_RESEARCH_FINANCE_DENIAL_MUST_FAIL_ON_ZERO_MATCHED_TESTS');
rejectFinanceDenialMutation(
  'test result: ok\\. 1 passed; 0 failed; 0 ignored; 0 measured; [1-9][0-9]* filtered out;',
  'test result: ok\\. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;',
  'ENGINE_RESEARCH_FINANCE_DENIAL_MUST_REQUIRE_REAL_FILTERED_ROSTER');
rejectFinanceDenialMutation(
  "(?m)^test ' + [regex]::Escape($testName) + ' \\.\\.\\. ok$",
  "(?m)^test ' + [regex]::Escape($testName) + ' .*",
  'ENGINE_FINANCE_DENIAL_MUST_PROVE_NAMED_TEST_PASS_LINE');
rejectFinanceDenialMutation(
  "(?m)^test ' + [regex]::Escape($testName) + ' \\.\\.\\. ok$') -or",
  "(?m)^test ' + [regex]::Escape($testName) + ' \\.\\.\\. ok$') -and",
  'ENGINE_FINANCE_DENIAL_MUST_REQUIRE_BOTH_NAMED_TEST_AND_RESULT');
assert.throws(() => validate(source.replace('$manifestJson = & node scripts/ci-finance-witness-manifest.cjs', '$manifestJson = & cargo run --locked -p okx-native-finance-check -- --list'), workflows));
assert.throws(() => validate(changeJobInput(source, 'required_ci',
  'trading_engine_acceptance_windows, trading_engine_isolation_windows, trading_engine_regressions_windows,',
  'trading_engine_acceptance_windows, trading_engine_regressions_windows,'), workflows),
  'SINGLE_CI_MUST_WAIT_FOR_ALL_FOUR_REGRESSION_CELLS');
assert.throws(() => validate(source.replace('"windows-tests (engine)",', ''), workflows));
assert.throws(() => validate(source.replace(ownerRegressionMatrix,
  ownerRegressionMatrix.replace('["engine","host","execution","research"]', '["engine","host","execution"]')), workflows),
  'FULL_RESEARCH_REGRESSION_MATRIX_CANNOT_BE_DROPPED');
assert.throws(() => validate(source.replace(ownerRegressionMatrix,
  ownerRegressionMatrix.replace('["engine","execution"]', '["engine","host","execution","research"]')), workflows),
  'ENGINE_ONLY_MATRIX_MUST_NOT_REBUILD_UNCHANGED_OWNERS');
assert.throws(() => validate(source.replace(
  'cargo clippy --locked -p okx-trading-engine -p okx-trade-execution --all-targets -- -D warnings',
  'echo skipped-engine-clippy'), workflows), 'ENGINE_ONLY_WINDOWS_CLIPPY_CANNOT_BE_REMOVED');
assert.throws(() => validate(changeJobInput(source, 'trading_engine_regressions_windows',
  "if: matrix.suite == 'host'", "if: matrix.suite == 'clippy'"), workflows),
  'WINDOWS_CLIPPY_MUST_RUN_IN_THE_HOST_MATRIX');
assert.throws(() => validate(source.replace(
  'cargo clippy --locked -p okx-trading-engine -p okx-host-controller -p okx-host-launcher -p okx-trade-execution --all-targets -- -D warnings',
  'echo skipped-windows-clippy'), workflows), 'WINDOWS_CLIPPY_CANNOT_BE_REMOVED');
assert.throws(() => validate(changeJobInput(source, 'trading_engine_build_windows',
  'shared-key: trading-engine-release-windows', 'shared-key: trading-engine-tests-windows'), workflows));
assert.throws(() => validate(changeJobInput(source, 'trading_engine_acceptance_windows',
  'shared-key: trading-engine-tests-windows', 'shared-key: trading-engine-release-windows'), workflows));
// Scope mutations to named native jobs: unrelated future Rust caches must not
// create false positives, and YAML input order is irrelevant.
function mutatePublisher(before, after) {
  assert.ok(componentPublisher.includes(before), 'MISSING_PUBLISHER_MUTATION_INPUT:' + before);
  return componentPublisher.replace(before, () => after);
}
function changeJobInput(yaml, id, before, after) {
  const entries = [...yaml.matchAll(/^  ([a-zA-Z0-9_-]+):[ \t]*$/gm)];
  const index = entries.findIndex(entry => entry[1] === id);
  assert.ok(index >= 0, `MISSING_CACHE_JOB:${id}`);
  const start = entries[index].index;
  const end = entries[index + 1]?.index ?? yaml.length;
  const block = yaml.slice(start, end);
  assert.ok(block.includes(before), `MISSING_CACHE_INPUT:${id}`);
  return yaml.slice(0, start) + block.replace(before, after) + yaml.slice(end);
}
function changeNamedStepInput(yaml, id, name, before, after) {
  const jobs = [...yaml.matchAll(/^  ([a-zA-Z0-9_-]+):[ \t]*$/gm)];
  const index = jobs.findIndex(entry => entry[1] === id);
  assert.ok(index >= 0, `MISSING_STEP_JOB:${id}`);
  const start = jobs[index].index;
  const end = jobs[index + 1]?.index ?? yaml.length;
  const block = yaml.slice(start, end);
  const marker = `      - name: ${name}\n`;
  const first = block.indexOf(marker);
  assert.ok(first >= 0, `MISSING_NAMED_STEP:${id}:${name}`);
  const next = block.indexOf('\n      - ', first + marker.length);
  const step = block.slice(first, next < 0 ? undefined : next);
  assert.ok(step.includes(before), `MISSING_NAMED_STEP_INPUT:${id}:${name}:${before}`);
  return yaml.slice(0, start + first) + step.replace(before, after) +
    yaml.slice(start + first + step.length);
}
// Completed #660 backfill must never reappear as a general manual publisher.
assert.throws(() => validate(changeJobInput(source, 'publish_accepted_research_component',
  "github.event_name == 'push' &&", "github.event_name == 'workflow_dispatch' &&"), workflows),
  'RESEARCH_PUBLISHER_MUST_REJECT_MANUAL_PUBLICATION');
// The two Host jobs must stay independent, preserve identical conservative
// owner routing, and remain separately mandatory in the one required ci.
for (const id of ['host_component_release_windows', 'host_controller_launcher_checks']) {
  assert.throws(() => validate(changeJobInput(source, id,
    'needs: component_impact', 'needs: [component_impact, host_controller_launcher_checks]'), workflows),
    'HOST_JOB_MUST_NOT_WAIT_FOR_ANOTHER_HOST_JOB');
  assert.throws(() => validate(changeJobInput(source, id,
    "needs.component_impact.outputs.component_scope == 'research-host'",
    "needs.component_impact.outputs.component_scope == 'not-research-host'"), workflows),
    'MIXED_RESEARCH_HOST_MUST_RUN_BOTH_HOST_JOBS');
  assert.throws(() => validate(changeJobInput(source, id,
    'persist-credentials: false', 'persist-credentials: true'), workflows),
    'HOST_PR_CHECKOUT_MUST_NOT_RETAIN_TOKEN');
  assert.throws(() => validate(changeJobInput(source, id,
    'toolchain: 1.100.0', 'toolchain: stable'), workflows),
    'HOST_PR_COMPILER_PIN_MUST_NOT_DRIFT');
}
assert.throws(() => validate(changeJobInput(source, 'host_component_release_windows',
  'cargo build --locked --release -p okx-host-launcher -p okx-host-controller',
  'Write-Host skipped-host-release'), workflows),
  'HOST_BINARY_PRODUCER_MUST_EXECUTE');
assert.throws(() => validate(changeJobInput(source, 'host_controller_launcher_checks',
  'cargo test --locked -p okx-host-protocol -p okx-host-launcher -p okx-host-controller -p okx-bridge-mcp',
  'Write-Host skipped-host-contracts'), workflows),
  'HOST_TYPED_CONTRACTS_MUST_EXECUTE');
for (const [owner, name] of [
  ['host_component_release_windows', 'control-build'],
  ['host_controller_launcher_checks', 'control-tests'],
]) {
  const scopedSkip = "check_result '${{ needs." + owner + ".result }}' skipped " + name;
  assert.throws(() => validate(changeJobInput(source, 'required_ci', scopedSkip, 'true'), workflows),
    'CI_MUST_REJECT_UNEXPECTED_HOST_SKIP');
}
for (const [id, prefix, , save] of nativeCacheJobs) {
  for (const [before, after] of [
    [`prefix-key: ${prefix}`, `prefix-key: ${prefix === 'v0-rust' ? 'v1-rust' : 'v0-rust'}`],
    [`cache-workspace-crates: ${expectedWorkspaceCache(id)}`,
      `cache-workspace-crates: ${expectedWorkspaceCache(id) === 'false' ? 'true' : 'false'}`],
    [`save-if: ${save}`, 'save-if: true'],
  ]) {
    assert.throws(() => validate(changeJobInput(source, id, before, after), workflows));
  }
}
assert.throws(() => validate(changeJobInput(source, 'research_ipc_windows',
  'ipc_process -- --nocapture --test-threads 1',
  'ipc_process -- --nocapture --test-threads 8'), workflows));
assert.throws(() => validate(changeJobInput(source, 'research_ipc_windows',
  windowsIpcSummary, String.raw`test result: ok\. 9 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;`), workflows),
  'WINDOWS_RESEARCH_IPC_STALE_NINE_MUST_FAIL');
assert.throws(() => validate(changeJobInput(source, 'research_ipc_windows',
  windowsIpcSummary, String.raw`test result: ok\. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;`), workflows),
  'WINDOWS_RESEARCH_IPC_INVENTED_ELEVEN_MUST_FAIL');
assert.throws(() => validate(changeJobInput(source, 'research_ipc_windows',
  windowsIpcSummary, String.raw`test result: ok\. 10 passed; 0 failed;`), workflows),
  'WINDOWS_RESEARCH_IPC_IGNORED_OR_FILTERED_NOT_ACCEPTED');
assert.throws(() => validate(changeJobInput(source, 'research_ipc_windows',
  'RESEARCH_IPC_ALL_TEN_TESTS_REQUIRED', 'RESEARCH_IPC_ALL_NINE_TESTS_REQUIRED'), workflows),
  'WINDOWS_RESEARCH_IPC_FAILURE_CODE_CANNOT_DRIFT');
assert.throws(() => validate(changeJobInput(source, 'research_service_tests_windows',
  'cargo test --locked -p okx-strategy-core -p okx-research -p okx-analysis',
  'cargo test --locked -p okx-strategy-core -p okx-research -p okx-research-service -p okx-analysis'), workflows));
for (const id of ['research_ipc_windows', 'research_service_tests_windows', 'research_component_release_windows']) {
  for (const [before, after, reason] of [
    ["$env:CARGO_LOG = 'cargo::compiler::fingerprint=info'", "$env:CARGO_LOG = 'cargo::core::compiler::fingerprint=info'", 'FINGERPRINT_WRONG_MODULE'],
    ['Write-ResearchCargoMtimeSnapshot', 'Skip-ResearchCargoMtimeSnapshot', 'FINGERPRINT_MTIME_REMOVED'],
    ['Test-ResearchCargoFingerprintLogLine', 'Write-Output', 'FINGERPRINT_RAW_LOG_EXPOSED'],
    ['Remove-Item Env:CARGO_LOG', 'Write-Host CARGO_LOG_LEFT_SET', 'FINGERPRINT_ENV_LEAKED'],
  ]) {
    const mutated = changeJobInput(source, id, before, after);
    assert.throws(() => validate(mutated, workflows), reason + ':' + id);
  }
}
assert.throws(() => validate(changeJobInput(source, 'research_component_release_windows',
  '$buildCode = $LASTEXITCODE', '$buildCode = 0'), workflows),
  'RELEASE_CARGO_FAILURE_CANNOT_BE_IGNORED');
assert.throws(() => validate(changeJobInput(source, 'research_ipc_windows',
  '$code = $LASTEXITCODE', '$code = 0'), workflows),
  'IPC_CARGO_FAILURE_CANNOT_BE_IGNORED');
assert.throws(() => validate(changeJobInput(source, 'research_service_tests_windows',
  '& ./scripts/test-research-cargo-fingerprint-evidence.ps1',
  'Write-Host SKIPPED_PARSER_FIXTURE'), workflows),
  'RESEARCH_OWNER_CANNOT_SKIP_WINDOWS_PARSER_TEST');
// Cargo 1.100 reports absent/corrupt cache artifacts via an adjacent
// `fingerprint error for ...` / `err: ...` pair, not a `dirty: ...` reason.
// Require per-crate bounded categorization, with no raw debug-error output.
function validateFingerprintErrorEvidence(script) {
  assert.match(script, /fingerprint \(dirty\|error\) for/,
    'CACHE_MISS_ERROR_HEADER_REQUIRED');
  assert.match(script, /\$Counts\.workspace\[\$crate\]\.error_headers\+\+/,
    'CACHE_MISS_ERROR_PER_CRATE_REQUIRED');
  assert.match(script, /\$Counts\.pending_kind -eq 'error'/,
    'CACHE_MISS_ERROR_ADJACENCY_REQUIRED');
  assert.match(script, /\\berr:\\s\*/,
    'CACHE_MISS_ERROR_REASON_REQUIRED');
  assert.match(script, /'missing'/,
    'CACHE_MISS_ERROR_MISSING_CATEGORY_REQUIRED');
  assert.match(script, /'corrupt'/,
    'CACHE_MISS_ERROR_CORRUPT_CATEGORY_REQUIRED');
  assert.match(script, /'other'/,
    'CACHE_MISS_ERROR_OTHER_CATEGORY_REQUIRED');
  assert.match(script, /error_reasons\[\$reason\]\+\+/,
    'CACHE_MISS_ERROR_REASON_INCREMENT_REQUIRED');
  assert.match(script, /paired_error_reasons=\$errorSummary/,
    'CACHE_MISS_ERROR_SUMMARY_REQUIRED');
  assert.match(script, /NOT per-unit freshness proof/,
    'MTIME_SAMPLE_MUST_NOT_CLAIM_UNIT_FRESHNESS_PROOF');
}
validateFingerprintErrorEvidence(researchFingerprint);
// Cargo 1.100 changed the default on-disk build-unit directory layout. The
// original snapshot only inspected legacy `.fingerprint/<pkg>-<hash>` and
// falsely reported six depinfo_count=0 samples despite an exact restored key.
// Never treat that old path as authoritative for a current Cargo unit.
function validateResearchCargoLayoutEvidence(script) {
  for (const required of [
    "Join-Path $profileRoot 'build'",
    'Join-Path $modernBuild $crate',
    "Join-Path $unit.FullName 'fingerprint'",
    "Get-ChildItem -LiteralPath $unitFingerprint -File -Filter 'dep-*'",
    "if ($layout -eq 'cargo100')",
    "'fs_status_unspecified'",
    String.raw`FsStatusOutdated\(StaleItem\(ChangedFile\b`,
    String.raw`FsStatusOutdated\(StaleItem\(MissingFile\b`,
    String.raw`FsStatusOutdated\(StaleItem\(FailedToReadMetadata\b`,
    String.raw`FsStatusOutdated\(StaleDepFingerprint\b`,
  ]) {
    assert.ok(script.includes(required), `CARGO_1_100_LAYOUT_OR_STALE_REASON_MISSING:${required}`);
  }
  assert.match(script, /layout=\$layout/);
  assert.match(script, /sample_limit_reached/);
  assert.match(script, /NOT per-unit freshness proof/);
}
validateResearchCargoLayoutEvidence(researchFingerprint);
function validateFingerprintLayoutFixture(fixture) {
  for (const required of [
    '$env:RUNNER_TEMP',
    'target/release/build/okx-research-domain/unit123/fingerprint',
    'target/release/.fingerprint/okx-research-protocol-unit456',
    'Write-ResearchCargoMtimeSnapshot -Profile release',
    'layout=cargo100 source_utc=',
    'layout=legacy source_utc=',
    'RESEARCH_FINGERPRINT_CARGO100_ANCHOR_NOT_FOUND',
    'RESEARCH_FINGERPRINT_LEGACY_ANCHOR_MISLABELED',
    '$env:GITHUB_WORKSPACE = $priorWorkspace',
    '$env:CARGO_TARGET_DIR = $priorTarget',
    '$env:GITHUB_STEP_SUMMARY = $priorSummary',
    'Remove-Item -LiteralPath $fixtureRoot -Recurse -Force',
  ]) {
    assert.ok(fixture.includes(required), `CARGO_100_EXECUTABLE_LAYOUT_FIXTURE_MISSING:${required}`);
  }
}
validateFingerprintLayoutFixture(researchFingerprintFixture);
for (const [before, after, reason] of [
  ['layout=cargo100 source_utc=', 'layout=legacy source_utc=', 'MODERN_LAYOUT_RUNTIME_ASSERT_REQUIRED'],
  ['layout=legacy source_utc=', 'layout=cargo100 source_utc=', 'LEGACY_LAYOUT_RUNTIME_ASSERT_REQUIRED'],
  ['$env:GITHUB_WORKSPACE = $priorWorkspace', '$env:GITHUB_WORKSPACE = $fixtureRoot', 'RESTORE_WORKSPACE_REQUIRED'],
  ['Remove-Item -LiteralPath $fixtureRoot -Recurse -Force', 'Write-Host TMP_LEFT_BEHIND', 'CLEAN_ONLY_OWNED_TEMP_REQUIRED'],
]) {
  assert.ok(researchFingerprintFixture.includes(before), `CARGO_100_FIXTURE_MUTATION_NOT_FOUND:${reason}`);
  assert.throws(() => validateFingerprintLayoutFixture(researchFingerprintFixture.replace(before, after)), reason);
}
for (const [before, after, reason] of [
  ["Join-Path $profileRoot 'build'", "Join-Path $profileRoot '.fingerprint'", 'CARGO_100_PATH_REQUIRED'],
  ["Join-Path $unit.FullName 'fingerprint'", "Join-Path $unit.FullName 'stale'", 'CARGO_100_UNIT_FINGERPRINT_REQUIRED'],
  ["Get-ChildItem -LiteralPath $unitFingerprint -File -Filter 'dep-*'", "Get-ChildItem -LiteralPath $legacyFingerprints -File -Filter 'dep-*'", 'CARGO_100_DEPINFO_REQUIRED'],
  ["if ($layout -eq 'cargo100')", "if ($layout -eq 'legacy')", 'NO_LEGACY_ANCHOR_SUBSTITUTION'],
  [String.raw`FsStatusOutdated\(StaleItem\(ChangedFile\b`, String.raw`\bChangedFile\b`, 'NESTED_ENUM_NOT_ARBITRARY_PATH'],
  ["'fs_status_unspecified'", "'changed_file_mtime'", 'UNKNOWN_STALE_ITEM_NOT_INVENTED'],
]) {
  assert.ok(researchFingerprint.includes(before), `CARGO_100_NEGATIVE_MUTATION_NOT_FOUND:${reason}`);
  assert.throws(() => validateResearchCargoLayoutEvidence(researchFingerprint.replace(before, after)), reason);
}
for (const [before, after, reason] of [
  ['fingerprint (dirty|error) for', 'fingerprint dirty for', 'ERROR_HEADERS_MUST_NOT_DISAPPEAR'],
  ['$Counts.workspace[$crate].error_headers++', 'Write-Host raw_error', 'ERROR_COUNT_MUST_BE_PER_CRATE'],
  ["$Counts.pending_kind -eq 'error'", "$Counts.pending_kind -eq 'dirty'", 'ERROR_REASON_MUST_PAIR_TO_ERROR_HEADER'],
  ["'missing'", "'other'", 'MISSING_ARTIFACT_MUST_BE_CLASSIFIED'],
  ["'corrupt'", "'other'", 'CORRUPT_ARTIFACT_MUST_BE_CLASSIFIED'],
  ['error_reasons[$reason]++', 'raw_error_count++', 'ERROR_REASON_COUNTS_MUST_BE_BOUNDED'],
  ['paired_error_reasons=$errorSummary', 'raw_error=$value', 'RAW_ERROR_MUST_NEVER_BE_SERIALIZED'],
  ['NOT per-unit freshness proof', 'proves every Cargo unit fresh', 'SAMPLE_MUST_BE_LABELED_ILLUSTRATIVE'],
]) {
  assert.ok(researchFingerprint.includes(before), `ERROR_EVIDENCE_MUTATION_NOT_FOUND:${reason}`);
  assert.throws(() => validateFingerprintErrorEvidence(researchFingerprint.replace(before, after)), reason);
}
for (const profile of ['DEV', 'TEST']) {
  assert.throws(() => validate(changeJobInput(source, 'trading_engine_build_windows',
    `CARGO_PROFILE_${profile}_DEBUG: 0`, `CARGO_PROFILE_${profile}_DEBUG: ''`), workflows));
}
for (const [before, after, reason] of [
  ["'okx-host-protocol','okx-bridge-mcp')) {", "'okx-host-protocol')) {", 'EXACT_REGRESSION_PACKAGE_REQUIRED'],
  ['cargo test --locked --no-run -p $package', 'cargo test --locked -p $package', 'COMPILE_ONLY_SEED_REQUIRED'],
  ['cargo test --locked --no-run -p $package', 'cargo test --locked --no-run --all-targets -p $package', 'EXACT_TARGET_SELECTION_REQUIRED'],
]) {
  const mutated = changeJobInput(source, 'trusted_main_cache_prime', before, after);
  assert.notEqual(mutated, source, reason);
  assert.throws(() => validate(mutated, workflows), reason);
}
for (const [before, after] of [
  ['--exact --test-threads 2 @cashLifecycle', '--exact --test-threads 4 @cashLifecycle'],
  ['foreach ($testName in $lifecycleWitnesses)', 'foreach ($testName in $serialLifecycle)'],
  ['NATIVE_CASH_LIFECYCLE_ALL_SIX_REQUIRED', 'NATIVE_CASH_LIFECYCLE_COUNT_UNCHECKED'],
]) {
  const mutated = changeNamedStepInput(source, 'trading_engine_regressions_windows',
    'Remaining native regression tests for this suite', before, after);
  assert.notEqual(mutated, source);
  assert.throws(() => validate(mutated, workflows), /NATIVE_LIFECYCLE_PARTITION_REQUIRED/);
}
for (const [job, step, before, after] of [
  ['rust_tests_linux', 'Enable read-only portable compiler cache', 'SCCACHE_GHA_RW_MODE=READ_ONLY', 'SCCACHE_GHA_RW_MODE=READ_WRITE'],
  ['trusted_main_cache_prime', 'Enable trusted main portable compiler cache writer', 'UNTRUSTED_PORTABLE_SCCACHE_WRITER', 'UNVERIFIED_PORTABLE_CACHE'],
  ['trusted_main_cache_prime', 'Prime portable Linux dependency cache from trusted main', "if: matrix.profile == 'portable'", "if: matrix.profile == 'portable' && steps.prime-cache.outputs.cache-hit != 'true'"],
]) {
  const mutated = changeNamedStepInput(source, job, step, before, after);
  assert.notEqual(mutated, source);
  assert.throws(() => validate(mutated, workflows));
}
for (const command of [
  'cargo clippy --locked -p okx-host-protocol -p okx-host-launcher -p okx-host-controller -p okx-bridge-mcp --all-targets -- -D warnings',
  'cargo test --locked --no-run -p okx-host-protocol -p okx-host-launcher -p okx-host-controller -p okx-bridge-mcp',
]) {
  const mutated = changeNamedStepInput(source, 'trusted_main_cache_prime',
    'Prime Windows debug/test compiler cache from trusted main', command, 'Write-Host SKIPPED_HOST_SEED');
  assert.notEqual(mutated, source);
  assert.throws(() => validate(mutated, workflows), /WINDOWS_HOST_ONLY_SEED_MUST_MATCH_GROUPED_GRAPH/);
}
for (const [id, command] of [
  ['trading_engine_isolation_windows', 'cargo test --locked -p okx-research-service --lib edge_runtime::standalone_mcp_tests::standalone_catalog_reopens_through_real_mcp_do_websocket --timings -- --exact --ignored --nocapture'],
  ['trading_engine_isolation_windows', 'cargo test --locked -p okx-trading-engine --lib accounts::native_trade_contracts::native_crash::risk_book_contract_native_os_kill_pending_fill_projects_once --timings -- --exact --test-threads 1'],
  ['trading_engine_regressions_windows', 'cargo test --locked -p okx-research-service --lib --timings -- --skip analytics::cpu_executor::heavy_fixtures::two_heavy_research_jobs_ingestion_stop_and_cancel_latency --test-threads 2'],
  ['trading_engine_isolation_windows', 'cargo test --locked -p okx-research-service --test ipc_process --timings -- --nocapture --test-threads 1'],
  ['trading_engine_regressions_windows', 'cargo test --locked -p okx-research-service --lib edge_runtime::standalone_mcp_tests::standalone_catalog_reopens_through_real_mcp_do_websocket --timings -- --exact --ignored --nocapture'],
]) {
  assert.throws(() => validate(changeJobInput(source, id, command, command.replace(' --timings', '')), workflows), 'TIMING_MUST_NOT_SILENTLY_DISAPPEAR:' + id);
}
for (const [id, name, before, after] of [
  ['trading_engine_isolation_windows', 'Previous Research catalog through MCP with Engine absent', "if: needs.component_impact.outputs.edge_required == 'true' && needs.component_impact.outputs.component_scope == 'engine'", "if: needs.component_impact.outputs.edge_required == 'true'"],
  ['trading_engine_regressions_windows', 'Previous Research catalog through MCP with Engine absent', "if: matrix.suite == 'research' && needs.component_impact.outputs.edge_required == 'true'", "if: false"],
  ['trading_engine_isolation_windows', 'Research real IPC child contracts on full Windows', "if: needs.component_impact.outputs.component_scope != 'engine'", "if: false"],
  ['trading_engine_isolation_windows', 'Research real IPC child contracts on full Windows', 'WORKER_IPC_ALL_TEN_TESTS_REQUIRED', 'MISSING_IPC_ALLOWED'],
]) {
  const mutated = changeNamedStepInput(source, id, name, before, after);
  assert.notEqual(mutated, source);
  assert.throws(() => validate(mutated, workflows), 'RESEARCH_WITNESS_SCHEDULE_MUST_FAIL_CLOSED');
}
const financeSeedCommand = 'cargo test --locked --no-run --lib -p okx-trade-execution -p okx-trading-engine -p okx-ipc-contracts -p okx-market-runtime';
for (const [before, after] of [
  ['--lib -p okx-trade-execution -p okx-trading-engine', '--lib -p okx-engine-domain -p okx-trade-execution -p okx-trading-engine'],
  [' -p okx-ipc-contracts -p okx-market-runtime', ' -p okx-ipc-contracts'],
]) {
  const mutated = changeNamedStepInput(source, 'trusted_main_cache_prime',
    'Prime Windows debug/test compiler cache from trusted main',
    financeSeedCommand, financeSeedCommand.replace(before, after));
  assert.throws(() => validate(mutated, workflows), /WINDOWS_FINANCE_LIBTEST_GRAPH_MUST_MATCH_COLLECTOR/);
}
assert.throws(() => validateFinanceSeedGraph(financeSeedCommand,
  financeCollector.replace('const PACKAGES: [&str; 4]', 'const PACKAGES: [&str; 5]')),
  /FINANCE_COLLECTOR_PACKAGE_COUNT_INVALID/);
console.log('CI_LEAN_MAIN_ROUTING_CONTROLS=PASS');
