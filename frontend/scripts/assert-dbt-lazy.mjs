#!/usr/bin/env node
/**
 * IS THE dbt AREA OUT OF THE ENTRY CHUNK, AND THE STUDIO OUT OF THE PROJECT LIST'S?
 *
 * `App.tsx` reaches the dbt area only through `lazy(() => import("@/routes/dbt/DbtRoutes"))`, and
 * `DbtRoutes.tsx` reaches the Studio (`StudioPage.tsx`: the panes, the Git panel, the console, the
 * lineage graph) through a second `lazy()`. The project list and form need none of it.
 *
 *   NEITHER VITEST NOR `vite dev` CODE-SPLITS. Every unit test passes with the Studio eager or
 *   lazy; the property exists only in a production build (same reason as `assert-workflows-lazy.mjs`,
 *   `assert-monaco-lazy.mjs`).
 *
 * Markers are string literals that survive minification and that nothing outside the area spells:
 *   AREA   - the project list's 501 message (`routes/dbt/ProjectsList.tsx`).
 *   STUDIO - the wait screen's test id (`SessionGate.tsx`) and the editor's model scheme (`EditorArea.tsx`).
 * Assertions: no marker in the entry; each marker in some chunk (a renamed literal must fail
 * loudly, not pass forever); STUDIO markers not in the chunk that carries the AREA marker.
 */
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { entryChunkName } from "./dist-entry.mjs";

const DIST = join(dirname(fileURLToPath(import.meta.url)), "..", "dist");
const ASSETS = join(DIST, "assets");
const AREA = "The dbt service is not available yet on this server.";
const STUDIO = ["dbt-session-wait", "dbt:///"];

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

for (const m of [AREA, ...STUDIO]) {
  const where = carriers(m);
  if (where.includes(entry)) die(`${entry} (${size(entry)} bytes) contains "${m}" — dbt code is in the ENTRY bundle. Check App.tsx and DbtRoutes.tsx still use lazy().`);
  if (where.length === 0) die(`no chunk contains "${m}" — the marker was renamed or the code is gone. Update this script.`);
}
const areaChunks = carriers(AREA);
for (const m of STUDIO) {
  const shared = carriers(m).filter((f) => areaChunks.includes(f));
  if (shared.length) die(`"${m}" (the Studio) is in ${shared.join(", ")}, the chunk of the project list. Check DbtRoutes.tsx reaches StudioPage through lazy() only.`);
}
console.log(`  ✓ ${entry} carries no dbt code; the project list is in ${areaChunks.join(", ")}, the Studio in its own chunk`);
