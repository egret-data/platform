import { defineConfig } from "@playwright/test";
import base from "./playwright.config";

/**
 * The mock-API specs (`*-mock.spec.ts`) against a production build: `npm run test:e2e:mock`.
 * It builds `dist-e2e`, serves it with `vite preview` and needs no backend. See tests/e2e/README.md.
 */
const port = Number(process.env.EGRET_E2E_MOCK_PORT ?? 5198);
const url = `http://localhost:${port}`;
process.env.EGRET_E2E_BASE_URL = url;

// Each spec is opt-in under the dev-server config; running this config is the opt-in for all of them.
for (const flag of [
  "AIRFLOW_MOCK", "APPS_CREATE_MOCK", "B12_AXIS_MOCK", "BOXPLOT_MOCK", "CHART_LAYOUT_MOCK", "DBT_MOCK", "EXPLORE_MOCK",
  "FILTERMAP_MOCK", "GOV_LAYOUT", "PLANNING_MOCK", "SHEETS_ADMIN_MOCK", "SHEETS_CALC_MOCK",
  "SHEETS_COEDIT_DOCS_MOCK", "SHEETS_COEDIT_PRESENCE_MOCK", "SHEETS_COEDIT_TYPING_MOCK", "SHEETS_EDGES_MOCK",
  "SHEETS_EXPORT_MOCK", "SHEETS_F6_MOCK", "SHEETS_FILTER_MOCK", "SHEETS_FOLDERS_MOCK", "SHEETS_FONT_MOCK",
  "SHEETS_G1_MOCK", "SHEETS_G3_MOCK", "SHEETS_G4_MOCK", "SHEETS_G5_MOCK", "SHEETS_G6_MOCK",
  "SHEETS_G7A_PAINT_MOCK", "SHEETS_G7A_VISUAL_MOCK", "SHEETS_G7B_MOCK", "SHEETS_NOTICES_MOCK",
  "SHEETS_NUMBER_WIDTH_MOCK", "SHEETS_POLISH_MOCK", "SHEETS_READ409_MOCK", "SHEETS_REFRESH_MOCK",
  "SHEETS_S2_CLIPBOARD_MOCK", "SHEETS_S2_SHEETTAB_MOCK", "SHEETS_S2_SHOTS_MOCK", "SHEETS_S3_KEYS_MOCK",
  "SHEETS_S3_MOCK", "SHEETS_S4_IO_MOCK", "SHEETS_S5_COMMENTS_MOCK", "SHEETS_S5_MENTIONS_MOCK", "SHEETS_S5_MOCK",
  "SHEETS_S5_ROWS_MOCK", "SHEETS_SHARE_MOCK", "SHEETS_STATUS_MOCK", "SHEETS_TABSTRIP_MOCK",
  "SHEETS_TOOLBAR_MOCK", "SHEETS_VERSION_NAMES_MOCK", "SQLLAB_MOCK",
]) process.env[`EGRET_E2E_${flag}`] ??= "1";

export default defineConfig({
  ...base,
  testMatch: "**/*-mock.spec.ts",
  use: { ...base.use, baseURL: url },
  webServer: {
    command: `npx vite build --config tests/e2e/vite.mock.config.mts && npx vite preview --config tests/e2e/vite.mock.config.mts --port ${port}`,
    url,
    reuseExistingServer: false,
    timeout: 600_000,
  },
});
