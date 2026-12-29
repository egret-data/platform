#!/usr/bin/env node
/**
 * IS THE CO-EDITING QUEUE OUT OF THE ENTRY AND SHEETS SHELL CHUNKS?
 *
 * `coedit/useCoedit.ts` reaches `coedit/coeditQueue.ts` (and its `overlay.ts` sentences) only through
 * `import("./coeditQueue")`, and only when `EditState.mode` is `coedit`. With `sheets.coedit = off`
 * neither the login screen nor the sheets screen downloads any of it. Vite dev and vitest do not
 * code-split; only a production build can answer this (same reason as `assert-monaco-lazy.mjs`).
 *
 * Markers are the contract's sentences (string literals that survive minification and that nothing
 * outside the co-edit chunk spells). A marker in the entry chunk means a static import was added; a
 * marker in the sheets shell chunk (the chunk carrying `egret.sheets.gridlines`) means the import
 * became eager. A marker nowhere means it was renamed and this guard would pass forever.
 */
import { readdirSync, readFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { entryChunkName } from "./dist-entry.mjs";

const DIST = join(dirname(fileURLToPath(import.meta.url)), "..", "dist");
const ASSETS = join(DIST, "assets");
const MARKERS = ["of your changes had no place.", "20 people are editing. You can read along; editing opens when someone stops."];
const SHELL = "egret.sheets.gridlines";

function die(message) {
  console.error(`\n  ✗ ${message}\n`);
  process.exit(1);
}

let files;
try {
  files = readdirSync(ASSETS).filter(f => f.endsWith(".js"));
} catch {
  die(`no ${ASSETS} — run \`npm run build\` first. This check reads the production bundle.`);
}
const text = new Map(files.map(f => [f, readFileSync(join(ASSETS, f), "utf8")]));
let entry;
try {
  entry = entryChunkName(DIST);
} catch (e) {
  die(e.message);
}
const shellChunks = files.filter(f => text.get(f).includes(SHELL));
if (shellChunks.length === 0) die(`no chunk contains "${SHELL}" — the sheets shell marker is gone; fix this check.`);
const entryText = text.get(entry) ?? "";
for (const marker of MARKERS) {
  if (entryText.includes(marker)) die(`${entry} contains "${marker}" — a co-edit module is in the ENTRY bundle.`);
  for (const shell of shellChunks) {
    if (text.get(shell).includes(marker)) die(`${shell} contains "${marker}" — the co-edit queue is eager in the sheets shell chunk, not loaded only when mode is coedit.`);
  }
  const carriers = files.filter(f => text.get(f).includes(marker));
  if (carriers.length === 0) die(`no chunk contains "${marker}" — the marker was renamed or the co-edit code is gone.`);
}
console.log(`coedit lazy: ${MARKERS.length} markers only in ${files.filter(f => MARKERS.some(m => text.get(f).includes(m))).join(", ")} (not ${entry} nor ${shellChunks.join(", ")})`);
