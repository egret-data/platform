// The production build the mock specs (`*-mock.spec.ts`) run against: `vite.config.ts` unchanged, plus the harness
// pages, which only the dev server would otherwise serve. The output is `dist-e2e`, never the shipped `dist`.
//
// Why not the dev server: it hands the browser hundreds of modules per page. One that arrives late, or is aborted
// by `net::ERR_NETWORK_CHANGED` when a network interface appears on the host (Docker), leaves the page blank.
import { readdirSync } from "node:fs";
import path from "node:path";
import type { ConfigEnv, UserConfig } from "vite";
import base from "../../vite.config.ts";

const frontend = path.resolve(import.meta.dirname, "../..");
const harness = path.join(import.meta.dirname, "harness");

export default (env: ConfigEnv): UserConfig => {
  const config = (typeof base === "function" ? base(env) : base) as UserConfig;
  const pages = readdirSync(harness).filter((f) => f.endsWith(".html"));
  return {
    ...config,
    root: frontend,
    build: {
      ...config.build,
      outDir: "dist-e2e",
      rolldownOptions: {
        input: [path.join(frontend, "index.html"), ...pages.map((f) => path.join(harness, f))],
      },
    },
    // Every `/api` call is mocked in the browser; one that is not must fail, not reach a backend on :8080.
    preview: { strictPort: true, proxy: {} },
  };
};
