import { defineConfig, configDefaults } from "vitest/config";
import linaria from "@linaria/vite";
import react from "@vitejs/plugin-react";
import path from "node:path";

// `import.meta.dirname` rather than `__dirname`: Vite 8's native config loader cannot
// see CJS globals, and warns that it will become the default in a future major.
const here = import.meta.dirname;

// Node 25+ enables a built-in Web Storage whose `localStorage` getter is undefined without
// --localstorage-file and hides jsdom's. Turn it off in the test workers; the flag exists from
// Node 22.4 and older Node rejects unknown flags, so gate on the version (CI runs Node 20).
const [nodeMajor, nodeMinor] = process.versions.node.split(".").map(Number);
const webStorageFlag = nodeMajor > 22 || (nodeMajor === 22 && nodeMinor >= 4) ? ["--no-experimental-webstorage"] : [];

export default defineConfig({
  plugins: [
    react(),
    linaria({
      include: /vendor\/glide-data-grid\/src/,
      babelOptions: {
        presets: [
          ["@babel/preset-typescript", { allExtensions: true, isTSX: true }],
          ["@babel/preset-react", { runtime: "automatic" }],
        ],
      },
    }),
  ],
  resolve: {
    alias: [
      { find: "@", replacement: path.resolve(here, "src") },
      { find: "@glide-grid", replacement: path.resolve(here, "vendor/glide-data-grid/src/index.ts") },
      // `monaco-yaml`'s worker (through `monaco-worker-manager/worker`) imports
      // `monaco-editor/esm/vs/editor/editor.worker.js`, a path monaco 0.56's
      // exports map rewrites to `esm/vs/esm/vs/…`, which does not exist.
      {
        find: /^monaco-editor\/esm\/vs\/editor\/editor\.worker\.js$/,
        replacement: path.resolve(here, "node_modules/monaco-editor/esm/vs/editor/editor.worker.js"),
      },
    ],
  },
  // `frontend/` carries its own lockfile, so Vite infers it as the workspace root and refuses
  // to load anything above it — which is where the harness script lives. Test-only config; the
  // dev/build server (vite.config.ts) keeps the default.
  server: { fs: { allow: [path.resolve(here, "..")] } },
  test: {
    environment: "jsdom",
    execArgv: webStorageFlag,
    globals: true,
    setupFiles: ["./vitest.setup.ts"],
    // 5 s is the right budget on an idle machine, not under load: a Radix form driven by real
    // clicks takes 1.5-4 s idle and 3-5x that when CI or a laptop is busy, and which test of the
    // few hundred heavy ones crosses 5 s changes from run to run. Hangs still fail, 10 s later.
    // Trade-off: a hung test now reports 10 s later than with the 5 s default. No file overrides this;
    // after the `fill` helper (src/test/fill.ts) the slowest measured test under load is ~11 s.
    // CI runners stall for seconds at a time, which is not a slow test: they get twice the time (and twice the
    // testing-library wait, vitest.setup.ts). Locally the limits stay, so a slow test is still seen. No retries.
    testTimeout: process.env.CI ? 30_000 : 15_000,
    // Playwright e2e specs live under tests/e2e and run via `npm run test:e2e`,
    // not Vitest — exclude them so `vitest run` doesn't try to execute them.
    exclude: [...configDefaults.exclude, "tests/e2e/**", "vendor/**"],
    // Vitest leaves node_modules to Node, which never sees the alias above, so the two
    // packages on the path to it (`monaco-yaml`'s worker imports the other) run through Vite.
    server: { deps: { inline: ["monaco-yaml", "monaco-worker-manager"] } },
    // The parity-harness seed script lives at the repo root (../scripts/harness) because it
    // is tooling, not app code — but it imports the app's own viz descriptors, so its tests
    // must run in this project or they cannot resolve `@/`. The default `include` is rooted
    // at `frontend/` and never escapes it, so name the directory explicitly.
    include: [...configDefaults.include, "../scripts/harness/**/*.{test,spec}.?(c|m)[jt]s?(x)"],
  },
});
