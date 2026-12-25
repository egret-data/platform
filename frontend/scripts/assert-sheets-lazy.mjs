#!/usr/bin/env node
/**
 * IS THE WORKBOOK SCREEN (THE SHEETS SHELL) OUT OF THE ENTRY CHUNK?
 *
 * `App.tsx` reaches `SheetView.tsx` (menu bar, toolbar, name box, side panel, the grid, pivot and chart editors)
 * only through `lazy(() => import("@/routes/explore/SheetView"))`. A visitor who never opens a workbook must not
 * download it, and the shell must not drag the `.xlsx` writer or Monaco along.
 *
 *   NEITHER VITEST NOR `vite dev` CODE-SPLITS. Every unit test passes with the screen eager or lazy; the property
 *   exists only in a production build (same reason as `assert-dbt-lazy.mjs`, `assert-xlsx-lazy.mjs`).
 *
 * Markers are string literals that survive minification and that nothing outside the shell spells:
 *   SHELL  - the gridlines preference key (`SheetView.tsx`) and the View menu's editor item (`menuModel.ts`).
 *   XLSX   - the `.xlsx` writer's part name (see `assert-xlsx-lazy.mjs`).
 *   MONACO - Monaco-internal identifiers (see `assert-monaco-lazy.mjs`).
 *   COMMENTS - the comment box's notice (`CommentBox.tsx`): the comments pane is its own `lazy()` chunk, opened
 *              only when someone shows the pane, so it is in neither the entry nor the shell chunk.
 * Assertions: no SHELL marker in the entry; each SHELL marker in some chunk (a renamed literal must fail loudly,
 * not pass forever); the chunk that carries the shell carries neither XLSX nor MONACO.
 */
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { entryChunkName } from "./dist-entry.mjs";

const DIST = join(dirname(fileURLToPath(import.meta.url)), "..", "dist");
const ASSETS = join(DIST, "assets");
const SHELL = ["egret.sheets.gridlines", "Pivot or chart editor"];
const COMMENTS = "Everyone who can open this workbook can read this";
const HEAVY = [["the .xlsx writer", "xl/worksheets/sheet"], ["Monaco", "editorWorkerService"], ["Monaco", "MonacoEnvironment"]];

const die = (m) => {
  console.error(`\n  ✗ ${m}\n`);
  process.exit(1);
};

let files;
try {
  files = readdirSync(ASSETS).filter((f) => f.endsWith(".js"));
} catch {
  die(`no ${ASSETS} — run \`npm run build\` first. This check reads the production bundle.`);
}
let entry;
try {
  entry = entryChunkName(DIST);
} catch (e) {
  die(e.message);
}
const text = new Map(files.map((f) => [f, readFileSync(join(ASSETS, f), "utf8")]));
const carriers = (m) => files.filter((f) => text.get(f).includes(m));
const size = (f) => statSync(join(ASSETS, f)).size;

for (const m of SHELL) {
  const where = carriers(m);
  if (where.includes(entry)) die(`${entry} (${size(entry)} bytes) contains "${m}" — the Sheets shell is in the ENTRY bundle. Check App.tsx still reaches SheetView through lazy().`);
  if (where.length === 0) die(`no chunk contains "${m}" — the marker was renamed or the code is gone. Update this script.`);
}
const shellChunks = [...new Set(SHELL.flatMap(carriers))];
for (const [what, marker] of HEAVY) {
  const shared = carriers(marker).filter((f) => shellChunks.includes(f));
  if (shared.length) die(`${what} ("${marker}") is in ${shared.join(", ")}, the chunk of the Sheets shell. It must stay behind its own dynamic import.`);
}
const paneChunks = carriers(COMMENTS);
if (paneChunks.length === 0) die(`no chunk contains "${COMMENTS}" — the comment box notice was renamed. Update this script.`);
const eager = paneChunks.filter((f) => f === entry || shellChunks.includes(f));
if (eager.length) die(`the comments pane ("${COMMENTS}") is in ${eager.join(", ")}. It must stay behind its own lazy() import in SheetView.`);
console.log(`  ✓ the comments pane is in ${paneChunks.join(", ")}, apart from the entry and the shell`);
console.log(`  ✓ ${entry} carries no Sheets shell; it is in ${shellChunks.join(", ")}, without the .xlsx writer or Monaco`);
