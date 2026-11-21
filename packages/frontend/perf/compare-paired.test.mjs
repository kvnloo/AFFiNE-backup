import assert from 'node:assert/strict';
import childProcess, { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { syncBuiltinESMExports } from 'node:module';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { compare, compareBlocks, comparisonMode, findParentArtifact, measureBlocks, parseRunnerImage, signTest } from './compare-paired.mjs';
import { compatibleParents, readNativeUiPaths } from './paired-lineage.mjs';

const key = 'doc_1k_edits_ms';

function block(order, medians) {
  return { order, slots: medians.map(value => ({ medians: { [key]: value } })) };
}

test('ABBA and BAAB form adjacent pairs and normalize by the block parent mean', () => {
  const row = compareBlocks([
    block('ABBA', [10, 14, 21, 20]),
    block('BAAB', [39, 30, 50, 54]),
  ])[0];

  assert.equal(row.key, key);
  assert.deepEqual(row.pairs.map(pair => pair.delta), [4, 1, 9, 4]);
  assert.deepEqual(row.pairs.map(pair => pair.relative_pct), [400 / 15, 100 / 15, 900 / 40, 400 / 40]);
  assert.deepEqual(row.pair_relative_range_pct, [100 / 15, 400 / 15]);
  assert.equal(row.pair_median_relative_pct, 16.25);
  assert.equal(row.block_median_delta, 4.5);
  assert.equal(row.block_median_relative_pct, (250 / 15 + 650 / 40) / 2);
  assert.deepEqual(row.pair_signs, { slower: 4, tied: 0, faster: 0, missing: 0 });
  assert.deepEqual(row.block_signs, { slower: 2, tied: 0, faster: 0, missing: 0 });
  assert.equal(row.pair_sign_p_value, 0.125);
  assert.equal(row.block_sign_p_value, 0.5);
  assert.equal(row.conclusion, 'paired slowdown');
});

test('ties and missing samples stay distinct and leave the sign test', () => {
  const [row, missing] = compareBlocks([
    block('ABBA', [10, 10, 11, 10]),
    block('BAAB', [8, 10, 10, null]),
  ]);

  assert.deepEqual(row.pairs.map(pair => pair.relative_pct), [0, 10, -20, null]);
  assert.deepEqual(row.pair_signs, { slower: 1, tied: 1, faster: 1, missing: 1 });
  assert.deepEqual(row.block_signs, { slower: 1, tied: 0, faster: 0, missing: 1 });
  assert.equal(row.pair_sign_p_value, 1);
  assert.equal(row.block_sign_p_value, 1);
  assert.equal(row.conclusion, null);
  assert.deepEqual(missing.pair_signs, { slower: 0, tied: 0, faster: 0, missing: 4 });
  assert.equal(missing.pair_median_relative_pct, null);
  assert.equal(missing.pair_relative_range_pct, null);
  assert.equal(missing.pair_sign_p_value, null);
  assert.equal(missing.block_median_delta, null);
});

test('reports a slowdown only when all four positive pairs exceed 10% at the median', () => {
  const cases = [
    [[10, 11, 11, 10], [11, 10, 10, 11], 'not flagged'],
    [[1, 1.1, 1.1, 1], [1.1, 1, 1, 1.1], 'not flagged'],
    [[10, 5, 5, 10], [5, 10, 10, 5], 'not flagged'],
    [[10, 12, 12, 10], [12, 10, 10, 10], 'not flagged'],
    [[10, 12, 12, 10], [12, 10, 10, 9.9], 'not flagged'],
    [[10, 12, 12, 10], [12, 10, 10, 10.5], 'paired slowdown'],
    [[0, 1, 1, 0], [1, 0, 0, 1], null],
  ];
  for (const [abba, baab, expected] of cases) {
    const [row] = compareBlocks([block('ABBA', abba), block('BAAB', baab)]);
    assert.equal(row.conclusion, expected, JSON.stringify([abba, baab]));
  }
});

test('calculates two-sided exact sign test probabilities', () => {
  for (const [slower, faster, expected] of [
    [0, 0, null],
    [0, 1, 1],
    [1, 0, 1],
    [1, 3, 0.625],
    [4, 0, 0.125],
    [4, 2, 0.6875],
  ]) {
    assert.equal(signTest(slower, faster), expected, `${slower}/${faster}`);
  }
});

test('equal stripped hashes replace all candidate slots with parent slots', () => {
  for (const [hash, expectedMode, expectedOrder] of [
    ['a', 'parent_self', 'AAAAAAAA'],
    ['b', 'parent_candidate', 'ABBABAAB'],
  ]) {
    const mode = comparisonMode('a', hash);
    const blocks = measureBlocks(mode, ({ useCandidate }) => useCandidate ? 'B' : 'A');
    assert.equal(mode, expectedMode);
    assert.equal(blocks.flatMap(({ slots }) => slots).join(''), expectedOrder);
  }
  assert.equal(comparisonMode(null, null), null);
  assert.equal(comparisonMode(null, 'b'), null);
  const [row] = compareBlocks([
    block('ABBA', [10, 12, 12, 10]),
    block('BAAB', [12, 10, 10, 12]),
  ], 'parent_self');
  assert.equal(row.conclusion, 'A/A noise');
});

test('a stopped measurement keeps completed slots and marks the remaining pairs missing', () => {
  const blocks = [];
  const stop = new Error('Stopped');
  assert.throws(() => measureBlocks('parent_candidate', ({ block, index }) => {
    if (block === 1 && index === 1) throw stop;
    const value = index === 1 || index === 2 ? 12 : 10;
    return { medians: { [key]: value } };
  }, blocks), error => error === stop);

  const [row] = compareBlocks(blocks);
  assert.deepEqual(blocks.map(({ slots }) => slots.length), [4, 1]);
  assert.deepEqual(row.pair_signs, { slower: 2, tied: 0, faster: 0, missing: 2 });
  assert.deepEqual(row.block_signs, { slower: 1, tied: 0, faster: 0, missing: 1 });
  assert.equal(row.conclusion, null);
});

test('uses a live integration-branch artifact when the parent has none or a topic run comes first', () => {
  const parent = '1'.repeat(40);
  const ancestor = '2'.repeat(40);
  const lookedUp = [];
  const artifact = { id: 4, name: 'harness-linux-x64-bs', expired: false };
  const found = findParentArtifact([parent, ancestor], 'example/repo', 'darksky/np/mobile', endpoint => {
    if (endpoint.includes(`head_sha=${parent}`)) {
      assert.match(endpoint, /branch=darksky%2Fnp%2Fmobile/);
      assert.doesNotMatch(endpoint, /status=success/);
      return { workflow_runs: [
        { id: 1, head_sha: parent, event: 'push', head_branch: 'darksky/np/mobile-topic' },
        { id: 2, head_sha: parent, event: 'push', head_branch: 'darksky/np/mobile' },
      ] };
    }
    if (endpoint.includes(`head_sha=${ancestor}`)) {
      return { workflow_runs: [{
        id: 3, head_sha: ancestor, head_branch: 'darksky/np/mobile', event: 'push',
        status: 'in_progress', run_attempt: 1,
      }] };
    }
    const run = Number(/\/runs\/(\d+)\//.exec(endpoint)[1]);
    lookedUp.push(run);
    return { artifacts: run === 2 ? [{ ...artifact, expired: true }] : [artifact] };
  });
  assert.deepEqual(lookedUp, [2, 3]);
  assert.deepEqual(found, { commit: ancestor, runId: 3, attempt: 1, artifact });
});

test('reads the runner image after the provisioner group', () => {
  const log = [
    'timestamp ##[group]Runner Image Provisioner',
    'timestamp Version: 20261111.635',
    'timestamp ##[endgroup]',
    'timestamp ##[group]Runner Image',
    'timestamp Image: ubuntu-24.04',
    'timestamp Version: 20261129.29.1',
    'timestamp ##[endgroup]',
  ].join('\n');
  assert.deepEqual(parseRunnerImage(log), { os: 'ubuntu-24.04', version: '20261129.29.1' });
  assert.equal(parseRunnerImage(log.split('\n').slice(0, 3).join('\n')), null);
});

test('compares only five first-parent ancestors and uses the native UI path filter', t => {
  const directory = mkdtempSync(join(tmpdir(), 'paired-lineage-test-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const git = args => execFileSync('git', args, { cwd: directory, encoding: 'utf8' }).trim();
  const commit = (file, content) => {
    writeFileSync(join(directory, file), content);
    git(['add', file]);
    git(['-c', 'user.name=Perf Test', '-c', 'user.email=perf@example.com', 'commit', '--no-gpg-sign', '-qm', content]);
    return git(['rev-parse', 'HEAD']);
  };
  git(['init', '-q']);
  commit('tsconfig.perf.json', 'old config');
  const config = commit('tsconfig.perf.json', 'new config');
  commit('readme.md', 'one');
  const parent = commit('readme.md', 'two');
  commit('readme.md', 'current');
  assert.deepEqual(compatibleParents(directory), [parent, git(['rev-parse', 'HEAD~2']), config]);

  for (let i = 0; i < 6; i++) commit('readme.md', `change ${i}`);
  assert.deepEqual(compatibleParents(directory), git(['rev-list', '--first-parent', '-6', 'HEAD^1']).split('\n'));
});

test('reads the native UI paths directly from the workflow', () => {
  const paths = readNativeUiPaths();
  for (const path of ['blocksuite/**', 'packages/ui/**', 'packages/frontend/**', 'Cargo.lock']) {
    assert.ok(paths.includes(path), path);
  }
  assert.throws(() => readNativeUiPaths('  native-ui:\n    - packages/ui/**\n'), /Cannot read/);
});

test('a job past the start limit writes a skip summary without starting subprocesses', t => {
  const directory = mkdtempSync(join(tmpdir(), 'paired-budget-test-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const summary = join(directory, 'summary.md');
  const jobStarted = 1_000_000;
  t.mock.method(Date, 'now', () => jobStarted + 18 * 60_000);
  const exec = t.mock.method(childProcess, 'execFileSync', () => {
    throw new Error('Unexpected subprocess.');
  });
  syncBuiltinESMExports();
  try {
    compare(join(directory, 'staging'), 'bs-harness', {
      PAIRED_JOB_STARTED_AT_MS: String(jobStarted),
      GITHUB_STEP_SUMMARY: summary,
    });
    assert.equal(exec.mock.callCount(), 0);
    assert.equal(readFileSync(summary, 'utf8'), 'Same-job performance comparison skipped (paired_budget_exceeded).\n');
  } finally {
    exec.mock.restore();
    syncBuiltinESMExports();
  }
});

test('missing parent artifacts and unavailable lineage report distinct skips', t => {
  const directory = mkdtempSync(join(tmpdir(), 'paired-perf-test-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const cli = fileURLToPath(new URL('./compare-paired.mjs', import.meta.url));
  const bin = join(directory, 'bin');
  mkdirSync(bin);
  const commit = '2'.repeat(40);
  const candidate = join(directory, 'input');
  writeFileSync(candidate, 'test binary');
  writeFileSync(join(bin, 'strip'), `#!/usr/bin/env node
const { copyFileSync } = require('node:fs');
copyFileSync(process.argv[5], process.argv[4]);
`, { mode: 0o755 });
  for (const [parents, reason] of [['[]', 'no_parent_binary'], ['', 'lineage_unavailable']]) {
    const result = spawnSync(process.execPath, [cli, directory, candidate], {
      encoding: 'utf8',
      env: {
        ...process.env,
        PATH: `${bin}:${process.env.PATH}`,
        GITHUB_SHA: commit,
        GITHUB_STEP_SUMMARY: join(directory, 'summary.md'),
        PAIRED_PARENT_COMMITS: parents,
        PAIRED_JOB_STARTED_AT_MS: String(Date.now()),
      },
    });
    assert.equal(result.status, 0, result.stderr);
    const json = /^::group::perf-paired\.json\nPERF_PAIRED_JSON_BEGIN\n(\{[^\n]+\})\nPERF_PAIRED_JSON_END\n::endgroup::$/m.exec(result.stdout);
    assert.ok(json, result.stdout);
    const report = JSON.parse(json[1]);
    assert.equal(report.parent_source, null);
    assert.equal(report.status, 'skipped');
    assert.equal(report.reason, reason);
    assert.deepEqual(report.blocks, []);
  }
});
