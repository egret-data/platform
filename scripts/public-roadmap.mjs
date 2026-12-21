#!/usr/bin/env node
// Turns the release table in docs/en/plans/2026-12-11-product-roadmap.md §3 into a
// public roadmap table: columns Release | Goal | Status only.
//
// The source table is Phase | Content | Exit bar: it has no Status column, so status
// is mapped explicitly here. Update this map when a release moves.
import {readFileSync} from 'node:fs';

const STATUS_BY_RELEASE = {
  'R1 dbt finish': 'Done',
  'R1.5 Migrate from Airflow + Cosmos': 'Done',
  'R2 Polish pass, area by area': 'In progress',
  'R3 Production-ready': 'In progress',
  'R4 Community': 'In progress',
  'R5 Egret Sheets (connected spreadsheet)': 'Planned',
  'Later': 'Planned',
};

// R1 and R1.5 goals in the internal roadmap are phase codes and internal notes;
// these public sentences say the same thing without them.
const PUBLIC_GOAL_BY_RELEASE = {
  'R1 dbt finish':
    'Finish dbt Studio: backfill, health, data diff, freshness and alerts, with end-to-end tests, docs and screenshots',
  'R1.5 Migrate from Airflow + Cosmos':
    'Parity with what Airflow 3 + Cosmos give a data engineer, plus a migration path: a manual migration guide, non-dbt pipeline steps (SQL, script, HTTP, wait-until, notify, sub-pipeline) as a parallel graph with fan-out, external assets with AND/OR conditions, automatic retries, deadline alerts, pools, a StarRocks adapter, dbt version choice, run-operation, partitions beyond daily, a Runs grid, design approval, Slack notify, OpenLineage/artifact export and Iceberg maintenance',
};

// A row is dropped only when its Phase cell carries this explicit marker, e.g.
// "| R9 Secret work [internal] | ... |". The word "internal" elsewhere is ordinary text.
const INTERNAL_MARKER = /\[internal\]/i;

const EXPECTED_HEADER = ['Phase', 'Content', 'Exit bar'];

// Short month forms are also ordinary words ("may", "mar", "dec"), so they only count as
// a date when written as a date: capitalised (May, Dec) or all caps (DEC). Full month
// names other than May are not ordinary words and match in any case.
const SHORT_MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Sept', 'Oct', 'Nov', 'Dec'];
const SHORT_MONTH = `(?:${SHORT_MONTHS.flatMap((m) => [m, m.toUpperCase()]).join('|')})`;
const FULL_MONTH =
  '(?:January|February|March|April|June|July|August|September|October|November|December)';

const PUBLIC_LEAK_PATTERNS = [
  ['section reference', /§/],
  ['docs path', /docs\//],
  ['KI reference', /\bKI(?:[-\s]?\d|\b)/i],
  ['phase code', /\bP\d/],
  ['issue reference', /#\d/],
  ['date', /\b\d{4}[-/]\d{1,2}(?:[-/]\d{1,2})?\b|\b\d{4}\.\d{1,2}\.\d{1,2}\b/],
  [
    'date',
    new RegExp(`\\b${SHORT_MONTH}\\.?\\s+\\d{1,2}\\b|\\b\\d{1,2}\\s+${SHORT_MONTH}\\b`),
  ],
  [
    'date',
    new RegExp(`\\b${FULL_MONTH}\\.?\\s+\\d{1,2}\\b|\\b\\d{1,2}\\s+${FULL_MONTH}\\b`, 'i'),
  ],
  ['secret key', /\b(?:sk|pk|rk)_(?:live|test)_/i],
  ['AWS access key', /\bAKIA[0-9A-Z]{16}\b/],
  ['GitHub token', /\b(?:gh[pousr]_|github_pat_)\w/],
  ['bearer token', /\bBearer\s+(?:eyJ|(?=[\w.~+\/=-]*\d)[\w.~+\/=-]{8,})/i],
  ['worktree path', /(?<![\w-])wt\/[\w.-]+/],
  ['scheme URL', /\b[a-z][a-z0-9+.-]*:\/\/\S/i],
  ['backtick path', /`[^`]*\/[^`]*`/],
  ['absolute path', /(?:^|[\s(`"'])\/(?:home|Users|root|etc|var|tmp|opt|usr|mnt|srv)\b/],
  ['URL', /\b(?:https?|ftp|ssh|file):\/\//i],
  ['www host', /\bwww\.[\w-]+\.[\w.-]+/i],
  ['localhost', /\blocalhost\b/i],
  ['IPv4 address', /\b\d{1,3}(?:\.\d{1,3}){3}\b/],
  ['home path', /(?:^|[\s(`"'])~\//],
  ['windows path', /\b[A-Za-z]:\\/],
  ['email address', /[\w.+-]+@[\w-]+(?:\.[\w-]+)+/],
  [
    'repo path',
    /\b[\w.-]+(?:\/[\w.-]+)*\/[\w-]+\.(?:rs|tsx?|jsx?|mjs|cjs|py|md|toml|ya?ml|json|sql|sh|lock)\b|(?<![\w-])(?:crates|frontend|backend|deploy|scripts|src|tests?|\.github)\/[\w.-]+/,
  ],
  ['short date', /\b\d{1,2}\/\d{1,2}(?:\/\d{2,4})?\b/],
  ['bare issue number', /\b(?:issues?|PRs?|pull requests?|tickets?|bugs?)\s+#?\d+/i],
  ['competitor name', /\brow[\s_-]*zero\b/i],
];

function splitRow(line) {
  const trimmed = line.trim();
  const inner = trimmed.replace(/^\|/, '').replace(/\|$/, '');
  const cells = [];
  let cell = '';
  let inCode = false;
  for (let i = 0; i < inner.length; i++) {
    const ch = inner[i];
    if (ch === '`') {
      inCode = !inCode;
      cell += ch;
    } else if (ch === '|' && !inCode) {
      cells.push(cell.trim());
      cell = '';
    } else {
      cell += ch;
    }
  }
  cells.push(cell.trim());
  return cells;
}

function upperFirst(text) {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

function scrub(text) {
  let s = String(text);
  s = s.replace(/`[^`]*(?:\/|\.md\b)[^`]*`/g, '');
  s = s.replace(/\s*\([^)]*§[^)]*\)/g, '');
  s = s.replace(/,?\s*\binspired by Row Zero\b/gi, '');
  s = s.replace(/\s*\bGaps:[^.]*\.?/g, '');
  s = s.replace(/\bopen\s+KI\b/gi, 'open known issues');
  s = s.replace(
    /(^|[.!?]\s+)Finish\s+P\d+(?:\.\d+)?(?:\s+and\s+P\d+(?:\.\d+)?)*\s*\(([^)]*)\)/g,
    (_, prefix, inner) => prefix + upperFirst(inner),
  );
  s = s.replace(
    /\bFinish\s+P\d+(?:\.\d+)?(?:\s+and\s+P\d+(?:\.\d+)?)*\s*\(([^)]*)\)/g,
    '$1',
  );
  s = s.replace(/\bFinish\s+P\d+(?:\.\d+)?(?:\s+and\s+P\d+(?:\.\d+)?)*\s*/g, '');
  s = s.replace(
    /(^|[.!?]\s+)Then\s+P\d+(?:\.\d+)?\s*\(([^)]*)\)/g,
    (_, prefix, inner) => prefix + upperFirst(inner),
  );
  s = s.replace(/\bThen\s+P\d+(?:\.\d+)?\s*\(([^)]*)\)/g, '$1');
  s = s.replace(/\bThen\s+P\d+(?:\.\d+)?\s*/g, '');
  s = s.replace(/(^|[.!?]\s+)P\d+(?:\.\d+)?\s*:\s*([a-z])/g, (_, prefix, ch) => prefix + ch.toUpperCase());
  s = s.replace(/\bP\d+(?:\.\d+)?\s*:\s*/g, '');
  s = s.replace(/\bP\d+(?:\.\d+)?\b\s*/g, '');
  s = s.replace(/\b\d{4}-\d{2}(?:-\d{2})?\b/g, '');
  s = s.replace(/\b(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)\s+\d{1,2}\b/g, '');
  s = s.replace(/\bKI-\d+(?:\/\d+)*\b/g, '');
  s = s.replace(/\bS[1-4]\b/g, '');
  s = s.replace(/#\d+\b/g, '');
  s = s.replace(/,\s*\)/g, ')');
  s = s.replace(/\(\s*(?:and\s*)?[,\s;]*\)/g, '');
  s = s.replace(/\s+([,.;:])/g, '$1');
  s = s.replace(/([,;])(?:\s*[,;])+/g, '$1');
  s = s.replace(/\s+/g, ' ').trim();
  return s;
}

function assertPublic(text) {
  const s = String(text);
  const hits = PUBLIC_LEAK_PATTERNS.filter(([, pattern]) => pattern.test(s)).map(([label]) => label);
  if (hits.length > 0) {
    throw new Error(`public-roadmap guard: output contains internal text (${hits.join(', ')})`);
  }
}

function escapeCell(text) {
  return text.replace(/\|/g, '\\|');
}

function parseRoadmapTable(markdown) {
  const lines = markdown.split(/\r?\n/);
  const start = lines.findIndex((line) => /^##\s+3\.\s+Roadmap\b/.test(line));
  if (start === -1) {
    throw new Error('could not find the "## 3. Roadmap" section in the roadmap file');
  }
  let end = lines.length;
  for (let i = start + 1; i < lines.length; i++) {
    if (/^#{1,2}\s/.test(lines[i])) {
      end = i;
      break;
    }
  }
  const tableLines = [];
  let inTable = false;
  for (let i = start + 1; i < end; i++) {
    const line = lines[i].trim();
    if (line.startsWith('|')) {
      inTable = true;
      tableLines.push(line);
    } else if (inTable) {
      break;
    }
  }
  if (tableLines.length === 0) {
    throw new Error('no roadmap table found in the "## 3. Roadmap" section');
  }
  return tableLines;
}

function renderRoadmap(markdown) {
  const tableLines = parseRoadmapTable(markdown);
  const header = splitRow(tableLines[0]);
  if (
    header.length !== EXPECTED_HEADER.length ||
    header.some((cell, i) => cell !== EXPECTED_HEADER[i])
  ) {
    throw new Error(
      `unexpected roadmap table header: expected "| ${EXPECTED_HEADER.join(' | ')} |", found "${tableLines[0]}"`,
    );
  }
  if (tableLines.length < 2 || !/^\|(?:\s*:?-+:?\s*\|)+$/.test(tableLines[1])) {
    throw new Error('roadmap table is missing its separator row');
  }
  const dataLines = tableLines.slice(2);
  if (dataLines.length === 0) {
    throw new Error('roadmap table is empty: no data rows');
  }

  const rows = [];
  for (const line of dataLines) {
    const cells = splitRow(line);
    if (cells.length !== EXPECTED_HEADER.length) {
      throw new Error(`roadmap row has ${cells.length} cells, expected ${EXPECTED_HEADER.length}: ${line}`);
    }
    if (INTERNAL_MARKER.test(cells[0])) {
      continue;
    }
    const release = cells[0];
    const status = Object.hasOwn(STATUS_BY_RELEASE, release) ? STATUS_BY_RELEASE[release] : undefined;
    if (!status) {
      throw new Error(`no public status defined for release "${release}"`);
    }
    const rawGoal = Object.hasOwn(PUBLIC_GOAL_BY_RELEASE, release) ? PUBLIC_GOAL_BY_RELEASE[release] : cells[1];
    rows.push([scrub(release), scrub(rawGoal), status]);
  }
  if (rows.length === 0) {
    throw new Error('roadmap table is empty after filtering');
  }

  const out = ['| Release | Goal | Status |', '|---|---|---|'];
  for (const row of rows) {
    out.push(`| ${row.map(escapeCell).join(' | ')} |`);
  }
  const rendered = `${out.join('\n')}\n`;
  assertPublic(rendered);
  return rendered;
}

function main() {
  const file = process.argv[2];
  if (!file) {
    console.error('usage: node scripts/public-roadmap.mjs <roadmap.md>');
    process.exit(2);
  }
  try {
    const markdown = readFileSync(file, 'utf8');
    process.stdout.write(renderRoadmap(markdown));
  } catch (error) {
    console.error(`public-roadmap: ${error.message}`);
    process.exit(1);
  }
}

if (process.argv[1] && import.meta.url === new URL(`file://${process.argv[1]}`).href) {
  main();
}

export {renderRoadmap, scrub, splitRow, assertPublic};
