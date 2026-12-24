// Opt-in config for the real-server G7a spec (tests/e2e/sheets-g7a-real.spec.ts): the repo config with the API proxy (and websockets) pointed at a local server on 18480.
import { defineConfig, mergeConfig } from "vite";
import base from "./vite.config";
export default defineConfig(env => {
  const b = typeof base === "function" ? base(env) : base;
  return mergeConfig(b as object, {
    server: { proxy: { "/api": { target: "http://127.0.0.1:18480", changeOrigin: true, ws: true } } },
  });
});
