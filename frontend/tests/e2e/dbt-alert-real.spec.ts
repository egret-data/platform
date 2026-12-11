import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { loginLocalAdmin } from "./helpers";

/**
 * dbt alert (P4.5 PR-E) in Alerts & Reports against the REAL backend (egret serve + Postgres).
 * Opt-in: EGRET_E2E_DBT_REAL=1, Vite on :5173 proxying /api to :8080, a seeded project and environment
 * (EGRET_E2E_DBT_PROJECT, EGRET_E2E_DBT_ENV) and the admin password in EGRET_E2E_PASSWORD.
 * Shots go to EGRET_E2E_SHOTS.
 */
const ENABLED = process.env.EGRET_E2E_DBT_REAL === "1";
const PID = process.env.EGRET_E2E_DBT_PROJECT ?? "";
const EID = process.env.EGRET_E2E_DBT_ENV ?? "";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-alert-real-shots";
const WS = "default";
const RUN = Date.now().toString(36);

const body = (name: string, scope: { kind: string; value: string | null }, extra: Record<string, unknown> = {}, kind = "node_failed", pid = PID) => ({
  type: "dbt_alert",
  name: `${name} ${RUN}`,
  crontab: "*/5 * * * *",
  timezone: "UTC",
  active: true,
  validator_type: "operator",
  validator_config: { op: ">", threshold: 0 },
  grace_period_s: 14400,
  recipients: [{ kind: "email", config: { addresses: ["ops@example.com"] } }],
  dbt_condition: { kind, project_id: pid, environment_id: EID, scope, send_resolved: true, ...extra },
});

async function post(page: Page, payload: unknown) {
  const csrf = (await page.context().cookies()).find((c) => c.name === "egret_csrf" || c.name === "__Host-egret_csrf")?.value ?? "";
  const r = await page.request.post(`/api/ws/${WS}/alerts`, { data: payload as object, headers: { "X-Egret-CSRF": csrf } });
  const text = await r.text().catch(() => "");
  let json: any = null;
  try {
    json = JSON.parse(text);
  } catch {
    /* plain text */
  }
  return { status: r.status(), json, text };
}

test.describe("dbt alert on the real API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_REAL=1 (real backend, Vite on :5173)");
  test.setTimeout(120_000);
  mkdirSync(SHOTS, { recursive: true });

  test("what the server answers, then the editor shows it", async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await loginLocalAdmin(page);
    const seen: Record<string, unknown> = {};

    const ok = await post(page, body("Whole project", { kind: "project", value: null }));
    seen.project = { status: ok.status, warnings: ok.json?.warnings };
    const warn = await post(page, body("Orders failed", { kind: "node", value: "model.shop.orders" }));
    seen.node = { status: warn.status, warnings: warn.json?.warnings };
    const tag = await post(page, body("Finance tag", { kind: "tag", value: "finance" }));
    seen.tag = { status: tag.status, warnings: tag.json?.warnings };
    const bad = await post(page, body("Bad", { kind: "node", value: "model.shop.orders" }, { threshold_pct: 200 }, "build_time_above"));
    seen.invalid = { status: bad.status, body: bad.json ?? bad.text };
    const missing = await post(page, body("Missing", { kind: "node", value: "" }));
    seen.required = { status: missing.status, body: missing.json ?? missing.text };
    const gone = await post(page, body("Gone", { kind: "project", value: null }, {}, "node_failed", "00000000-0000-4000-8000-000000000000"));
    seen.noProject = { status: gone.status, body: gone.json ?? gone.text };
    console.log("SERVER", JSON.stringify(seen, null, 1));

    expect(ok.status).toBeLessThan(300);
    expect(warn.json?.warnings?.length).toBeGreaterThan(0);

    // Editor: change the saved node alert, the warning comes back as a toast.
    for (const theme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme: theme });
      await page.goto(`/explore/${WS}/alerts`);
      await page.waitForLoadState("networkidle");
      await page.screenshot({ path: `${SHOTS}/alerts-list-dbt-${theme}.png` });
      await page.goto(`/explore/${WS}/alerts/${warn.json.id}`);
      await page.getByRole("tab", { name: "Condition" }).click();
      await expect(page.getByTestId("dbt-condition")).toBeVisible({ timeout: 30_000 });
      await page.screenshot({ path: `${SHOTS}/alert-dbt-editor-${theme}.png`, clip: { x: 224, y: 80, width: 1216, height: 540 } });
      // Saving the same condition again: the server still cannot check the model, and says so.
      await page.getByRole("button", { name: "Save" }).click();
      await expect(page.getByText(/cannot be checked/)).toBeVisible({ timeout: 15_000 });
      await page.screenshot({ path: `${SHOTS}/alert-dbt-warning-${theme}.png` });
    }
  });
});
