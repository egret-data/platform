import {test} from 'node:test';
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdtempSync, writeFileSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, dirname} from 'node:path';
import {fileURLToPath, pathToFileURL} from 'node:url';

const script = join(dirname(fileURLToPath(import.meta.url)), 'public-roadmap.mjs');

const R1_PUBLIC_GOAL =
  'Finish dbt Studio: backfill, health, data diff, freshness and alerts, with end-to-end tests, docs and screenshots';
const R15_PUBLIC_GOAL =
  'Parity with what Airflow 3 + Cosmos give a data engineer, plus a migration path: a manual migration guide, non-dbt pipeline steps (SQL, script, HTTP, wait-until, notify, sub-pipeline) as a parallel graph with fan-out, external assets with AND/OR conditions, automatic retries, deadline alerts, pools, a StarRocks adapter, dbt version choice, run-operation, partitions beyond daily, a Runs grid, design approval, Slack notify, OpenLineage/artifact export and Iceberg maintenance';

function run(fixture) {
  const dir = mkdtempSync(join(tmpdir(), 'public-roadmap-'));
  try {
    const file = join(dir, 'roadmap.md');
    writeFileSync(file, fixture, 'utf8');
    return spawnSync(process.execPath, [script, file], {encoding: 'utf8'});
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
}

function tableFixture(header, rows) {
  return [
    '# Egret product direction and roadmap',
    '',
    '## 3. Roadmap (revised 2026-12-11)',
    '',
    header,
    '|---|---|---|',
    ...rows,
    '',
  ].join('\n');
}

const HEADER = '| Phase | Content | Exit bar |';

test('outputs exactly Release, Goal, Status columns and drops dates, KI ids, severities and PR refs', () => {
  const result = run(
    tableFixture(HEADER, [
      '| R3 Production-ready | Finish dbt on 2026-12-11 and Dec 12; close #1107, #1027; fix KI-015 and KI-137/138 (S2 and S3); issues S2 and S3 (incl. lineage, KI-015); keep S10 and S2x | Some exit bar |',
      '| R2 Polish pass, area by area | Polish every area | Area audit signed off |',
      '| R5 Egret Sheets (connected spreadsheet) | Spreadsheet on lakehouse data | Bar R5 |',
      '| Later | Realtime plugin triggers | |',
    ]),
  );

  assert.equal(result.status, 0, result.stderr);
  const lines = result.stdout.trim().split('\n');
  assert.equal(lines[0], '| Release | Goal | Status |');
  assert.equal(lines[1], '|---|---|---|');
  assert.deepEqual(lines.slice(2), [
    '| R3 Production-ready | Finish dbt on and; close, fix and; issues and (incl. lineage); keep S10 and S2x | In progress |',
    '| R2 Polish pass, area by area | Polish every area | In progress |',
    '| R5 Egret Sheets (connected spreadsheet) | Spreadsheet on lakehouse data | Planned |',
    '| Later | Realtime plugin triggers | Planned |',
  ]);
  for (const banned of ['2026-12-11', 'Dec 12', '#1107', '#1027', 'KI-015', ' S2 ', ' S3 ']) {
    assert.ok(!result.stdout.includes(banned), `leaked ${banned}`);
  }
});

test('drops only rows explicitly marked [internal] in the Phase cell and keeps row order', () => {
  const result = run(
    tableFixture(HEADER, [
      '| R2 Polish pass, area by area | First row | Exit |',
      '| R3 Production-ready [internal] | Dropped by marker | Exit |',
      '| R4 Community [INTERNAL] | Dropped by marker | Exit |',
      '| R5 Egret Sheets (connected spreadsheet) | Third row | Exit INTERNAL |',
      '| Later | Fourth row | Exit |',
    ]),
  );

  assert.equal(result.status, 0, result.stderr);
  const lines = result.stdout.trim().split('\n');
  assert.deepEqual(lines.slice(2), [
    '| R2 Polish pass, area by area | First row | In progress |',
    '| R5 Egret Sheets (connected spreadsheet) | Third row | Planned |',
    '| Later | Fourth row | Planned |',
  ]);
});

test('keeps a row whose goal, exit bar or other cells merely contain the word internal', () => {
  const result = run(
    tableFixture(HEADER, [
      '| R3 Production-ready | Harden internal services and internal APIs | Internal audit passed |',
      '| R4 Community | Docs for internal teams | Exit |',
    ]),
  );
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.stdout.trim().split('\n').slice(2), [
    '| R3 Production-ready | Harden internal services and internal APIs | In progress |',
    '| R4 Community | Docs for internal teams | In progress |',
  ]);
});

test('throws a clear error for a release with no public status, including prototype keys', () => {
  for (const name of ['R9 Unknown release', 'constructor', 'toString', '__proto__']) {
    const result = run(tableFixture(HEADER, [`| ${name} | Some goal | Exit |`]));
    assert.notEqual(result.status, 0, name);
    assert.equal(result.stdout, '', name);
    assert.match(result.stderr, /no public status defined for release/, name);
    assert.ok(result.stderr.includes(name), `names the release ${name}`);
  }
});

test('fails loudly when the table header changes', () => {
  const result = run(
    tableFixture('| Phase | Description | Exit bar |', [
      '| R2 Polish pass, area by area | Polish every area | Exit |',
    ]),
  );

  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /header/i);
  assert.equal(result.stdout, '');
});

test('fails when the table has no rows', () => {
  const result = run(tableFixture(HEADER, []));

  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /no rows|empty/i);
  assert.equal(result.stdout, '');
});

test('does not split a cell on a pipe inside backticks', () => {
  const result = run(
    tableFixture(HEADER, [
      '| R2 Polish pass, area by area | Use `a | b` selector syntax | Exit |',
    ]),
  );

  assert.equal(result.status, 0, result.stderr);
  const lines = result.stdout.trim().split('\n');
  assert.equal(lines.slice(2).length, 1);
  assert.equal(lines[2], '| R2 Polish pass, area by area | Use `a \\| b` selector syntax | In progress |');
});

test('scrubs phase codes, lead-ins, Gaps sentences, section refs and open KI', () => {
  const result = run(
    tableFixture(HEADER, [
      '| R2 Polish pass, area by area | P0: ship the guide. Then P1 (partitions beyond daily, Slack notify). Finish P4.4 and P4.5 (backfill, health); close #1107; fix open KI (S2 and S3) | Exit |',
      '| R5 Egret Sheets (connected spreadsheet) | Spreadsheet inspired by Row Zero (see §3a). Gaps: `docs/en/reviews/gap.md`; plan: `docs/en/plans/plan.md` | Exit |',
    ]),
  );

  assert.equal(result.status, 0, result.stderr);
  const lines = result.stdout.trim().split('\n');
  assert.deepEqual(lines.slice(2), [
    '| R2 Polish pass, area by area | Ship the guide. Partitions beyond daily, Slack notify. Backfill, health; close; fix open known issues | In progress |',
    '| R5 Egret Sheets (connected spreadsheet) | Spreadsheet. | Planned |',
  ]);
  for (const banned of ['§', 'docs/', 'open KI', 'P0', 'P1', 'P4', 'Gaps', '`', 'Row Zero']) {
    assert.ok(!result.stdout.includes(banned), `leaked ${banned}`);
  }
});

test('uses clean public goal overrides for R1 and R1.5', () => {
  const result = run(
    tableFixture(HEADER, [
      '| R1 dbt finish | Finish P4.4 and P4.5 (backfill); close #1107; e2e | Exit |',
      '| R1.5 Migrate from Airflow + Cosmos | P0: a manual migration guide. Then P1 (partitions). Gaps: `docs/en/reviews/x.md` | Exit |',
    ]),
  );

  assert.equal(result.status, 0, result.stderr);
  const lines = result.stdout.trim().split('\n');
  assert.deepEqual(lines.slice(2), [
    `| R1 dbt finish | ${R1_PUBLIC_GOAL} | Done |`,
    `| R1.5 Migrate from Airflow + Cosmos | ${R15_PUBLIC_GOAL} | Done |`,
  ]);
});

test('guard rejects every forbidden token shape', async () => {
  const mod = await import(pathToFileURL(script).href);
  assert.equal(typeof mod.assertPublic, 'function');
  for (const bad of [
    'see §3a',
    'docs/en/foo.md',
    'KI-123',
    'KI owner',
    'P4.4',
    'P0:',
    '#42',
    '2026-12-11',
    'Dec 12',
    '`docs/x.md`',
  ]) {
    assert.throws(() => mod.assertPublic(`| Release | ${bad} | Done |`), /guard|internal text/i, `allowed ${bad}`);
  }
  assert.doesNotThrow(() => mod.assertPublic('| R3 Production-ready | Production Helm topology | In progress |'));
});

test('fails loudly instead of printing internal text that scrubbing missed', () => {
  for (const leaked of ['Check §4', 'See docs/en/plans/x.md', 'Track KI owner', 'Due 2026/12/11']) {
    const result = run(
      tableFixture(HEADER, [`| R2 Polish pass, area by area | ${leaked} | Exit |`]),
    );
    assert.notEqual(result.status, 0, `should fail for ${leaked}`);
    assert.equal(result.stdout, '', `should not print for ${leaked}`);
    assert.match(result.stderr, /guard|internal text/i, `stderr for ${leaked}`);
  }
});

test('scrubs the competitor name from the R5 goal', () => {
  const result = run(
    tableFixture(HEADER, [
      '| R5 Egret Sheets (connected spreadsheet) | New feature for biz users and DA, inspired by Row Zero (see §3a). Spreadsheet on governed lakehouse data | Exit |',
    ]),
  );
  assert.equal(result.status, 0, result.stderr);
  const row = result.stdout.trim().split('\n')[2];
  assert.equal(
    row,
    '| R5 Egret Sheets (connected spreadsheet) | New feature for biz users and DA. Spreadsheet on governed lakehouse data | Planned |',
  );
  assert.ok(!/row\s*zero/i.test(result.stdout));
});

test('guard rejects competitor names even if scrubbing missed them', async () => {
  const mod = await import(pathToFileURL(script).href);
  for (const bad of ['Row Zero clone', 'like row zero', 'Rowzero']) {
    assert.throws(() => mod.assertPublic(`| R5 | ${bad} | Planned |`), /guard|internal text/i, bad);
  }
});

test('guard rejects paths, URLs, emails, repo paths, short dates and bare issue numbers', async () => {
  const mod = await import(pathToFileURL(script).href);
  for (const bad of [
    'see /home/viethq/notes.txt',
    'at (/home/x/y)',
    'https://github.com/egret-data/platform',
    'http://localhost:3000',
    'mail dev@egret.io',
    'edit crates/x/y.rs',
    'edit x/y.ts',
    'see src/app/page.tsx',
    'by 12/25',
    'due 1/5/2027',
    'see issue 1234',
    'Issues 12 and 13',
    'ticket #7',
    'KI-9',
    'KI15',
    'KI owner',
  ]) {
    assert.throws(() => mod.assertPublic(`| Release | ${bad} | Done |`), /guard|internal text/i, `allowed ${bad}`);
  }
});

test('guard does not false-positive on ordinary public wording', async () => {
  const mod = await import(pathToFileURL(script).href);
  for (const ok of [
    'Kibana dashboards and Kinesis sources',
    'KIBANA and KITCHEN-sink demos',
    'OpenLineage/artifact export and Iceberg maintenance',
    'alerts/reports, AND/OR conditions',
    'Airflow 3 + Cosmos parity',
    'Works with Slack, 24 hours a day',
    'issue tracker integration',
  ]) {
    assert.doesNotThrow(() => mod.assertPublic(`| R3 Production-ready | ${ok} | In progress |`), ok);
  }
});

test('guard rejects date, KI, competitor and location forms seen in QA S3', async () => {
  const mod = await import(pathToFileURL(script).href);
  for (const bad of [
    'due 25 Dec 2026',
    'on 3 March',
    'built 2026.12.25',
    'ki-9',
    'Ki 9',
    'ki15',
    'row-zero',
    'Row  Zero',
    'row_zero',
    'see ~/notes',
    'C:\\Users\\x',
    'file:///etc/hosts',
    'www.example.com/path',
    'localhost:3000',
    'localhost',
    'host 192.168.1.10',
    '10.0.0.1',
  ]) {
    assert.throws(() => mod.assertPublic(`| Release | ${bad} | Done |`), /guard|internal text/i, `allowed ${bad}`);
  }
  for (const ok of ['Kibana', 'KIBANA', 'OpenLineage/artifact', 'AND/OR', 'alerts/reports', 'Works 24 hours a day', 'dbt 1.8.2 support']) {
    assert.doesNotThrow(() => mod.assertPublic(`| R3 | ${ok} | Done |`), ok);
  }
});

test('guard rejects a bare repo path with no file extension (QA S4)', async () => {
  const mod = await import(pathToFileURL(script).href);
  for (const bad of ['crates/egret-dbt', 'frontend/src', 'scripts/foo', '.github/workflows', 'backend/api']) {
    assert.throws(() => mod.assertPublic(`| Release | ${bad} | Done |`), /guard|internal text/i, `allowed ${bad}`);
  }
});

test('guard rejects secret-like tokens, worktree paths, scheme URLs and lowercase dates (QA S3/S4)', async () => {
  const mod = await import(pathToFileURL(script).href);
  for (const bad of [
    'key sk_live_abc123',
    'sk_' + 'test_4eC39HqLyjWDarjtT1zdp7dc',
    'AKIAIOSFODNN7EXAMPLE',
    'token ghp_abcdefghijklmnop',
    'gho_abcdefghijklmnop',
    'github_pat_11ABCDEFG',
    'Authorization: Bearer abc123def456ghi',
    'Bearer eyJhbGciOiJIUzI1NiJ9',
    'see wt/r4-roadmap',
    'in wt/x/y',
    'deploy/demo',
    'deploy/docker/backend',
    's3://bucket/key',
    'gs://bucket',
    'postgres://user@host/db',
    'by DEC 12',
  ]) {
    assert.throws(() => mod.assertPublic(`| Release | ${bad} | Done |`), /guard|internal text/i, `allowed ${bad}`);
  }
  for (const ok of [
    'Bearer of good news',
    'Bearer authentication for the API',
    'S3 and S3-compatible object storage',
    'stores objects in s3 buckets',
    'You decide 5 tables to build',
    'Marked 3 times',
    'Augment 2 pipelines',
    'Deploy Helm and deploy previews',
    'Kibana and KIBANA',
    'OpenLineage/artifact export',
    'AND/OR conditions and alerts/reports',
    'Works 24 hours a day',
  ]) {
    assert.doesNotThrow(() => mod.assertPublic(`| R3 | ${ok} | Done |`), ok);
  }
});

test('date guard: lowercase short month words in prose pass, real dates stay blocked (QA S3)', async () => {
  const mod = await import(pathToFileURL(script).href);
  for (const ok of [
    'Phase 2 may ship later',
    'Up to 3 may be shared',
    '1 may apply',
    'the mar 5 teams',
    'the dec 12 nodes',
  ]) {
    assert.doesNotThrow(() => mod.assertPublic(`| R3 | ${ok} | Done |`), ok);
  }
  for (const bad of [
    'due May 5',
    'on 3 May',
    'DEC 12',
    '25 Dec 2026',
    'Dec 12',
    'december 5',
    'due march 5',
    '5 october',
    'Sept. 9',
    '2026-12-25',
  ]) {
    assert.throws(() => mod.assertPublic(`| Release | ${bad} | Done |`), /guard|internal text/i, `allowed ${bad}`);
  }
});

test('guard keeps blocking a slash-joined word that starts with a repo root (fail closed)', async () => {
  const mod = await import(pathToFileURL(script).href);
  assert.throws(() => mod.assertPublic('| R3 | we deploy/rollback safely | Done |'), /guard|internal text/i);
});
