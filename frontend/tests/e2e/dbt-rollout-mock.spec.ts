import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { deployment, environment, rollout, step } from "../../src/routes/dbt/deploy/rollout/__tests__/fakeRollout";
import type { DbtRollout, DbtRolloutDag, DbtRolloutStep } from "../../src/api/generated/model";
import { assertNoAxeViolations } from "./axe";
import { answerRollout } from "./dbtRolloutFront";

/**
 * The release page in a real browser, against an IN-MEMORY MOCK of the API (the rollout routes do not answer yet).
 * It proves layout, themes, keyboard and axe; it proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1. Screenshots go to EGRET_E2E_SHOTS (default /tmp/dbt-rollout-shots).
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-rollout-shots";
const PERMS = ["dbt:read", "dbt:environment:read", "dbt:release:read", "dbt:job:read", "dbt:run:read", "dbt:deploy"];
const LINH = { id: "u-linh", display_name: "Linh Tran" };
const LONG_DAG = "daily_sales_" + "x".repeat(238);

/** Seconds from now, so the counting the page does in the browser matches the picture. */
const ago = (s: number) => new Date(Date.now() - s * 1000).toISOString();
const timed = (name: DbtRolloutStep["step"], state: DbtRolloutStep["state"], startedAgo: number, seconds: number | null, extra: Partial<DbtRolloutStep> = {}) => ({
  ...step(name, state, 0, null, extra),
  started_at: ago(startedAgo),
  finished_at: seconds === null ? null : ago(startedAgo - seconds),
});

const env = (id: string, name: string, type: string, release: string) => ({
  id, project_id: PROJECT, name, kind: "deployment", deployment_type: type, git_ref: null,
  target_catalog: "analytics", target_schema: "marts", dbt_version: "1.9.4", env_vars: {}, run_as: { principal: "svc" },
  job_count: 0, state: null, release_id: release,
  promotion_policy: { mode: "manual", source_env: null, required_approvals: 0, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] },
});

function seed(release = "rel-7") {
  const server = new FakeDbtServer({ permissions: PERMS });
  server.environments.push(env("env-stg", "Staging", "staging", release), env("env-prod", "Production", "production", release));
  for (const n of [8, 7]) {
    server.releases.push({
      id: `rel-${n}`, number: n, label: `r${n}`, sha: `7d20f5b${String(n).repeat(33)}`, created_at: ago(1200), created_by: LINH.id,
      dbt_version: "1.9.4", change_requests: [], running_in: [], source: "ci",
      changelog: [{ sha: `7d20f5b${String(n).repeat(33)}`, subject: "Add the daily_sales pipeline #24" }],
    });
  }
  return server;
}

type Cell = DbtRolloutDag["environments"][number]["state"];
const dags = (prod: Cell, long = false): DbtRolloutDag[] =>
  [long ? LONG_DAG : "daily_sales", "hourly_events", "stock_levels", "weekly_customers"].map((dag_id, i) => ({
    dag_id,
    change: i === 0 ? ("new" as const) : ("none" as const),
    environments: [
      { environment_id: "env-stg", state: "loaded" as const },
      // After a deployment went back, nothing of this release is loaded there.
      { environment_id: "env-prod", state: i === 0 ? prod : prod === "failed" ? ("not_deployed" as const) : ("loaded" as const) },
    ],
  }));

const staged = () =>
  environment({
    environment_id: "env-stg", environment_name: "Staging", deployment_type: "staging", release_now: { id: "rel-8", label: "r8" },
    deployment: deployment({
      id: "dep-stg", environment_id: "env-stg", status: "active", requested_by: LINH,
      timeline: { requested_at: ago(900), requested_by: LINH.id, started_at: ago(900), finished_at: ago(870), approvals: [] },
      steps: [timed("checking", "done", 900, 11), timed("pointing", "done", 889, 2), timed("confirming", "done", 887, 8, { done: 4, total: 4 })],
    }),
  });

const approvals = [{ user: "u-minh", display_name: "Minh Pham", decision: "approve" as const, at: ago(40) }];

const waiting = (long = false): DbtRollout =>
  rollout({
    environments: [
      staged(),
      environment({
        environment_name: "Production",
        deployment: deployment({
          requested_by: LINH, required_approvals: 1,
          timeline: { requested_at: ago(60), requested_by: LINH.id, started_at: ago(19), approvals },
          steps: [timed("checking", "done", 19, 11), timed("pointing", "done", 8, 2), timed("confirming", "running", 6, null, { done: 3, total: 4, waiting_for: ["daily_sales"] })],
        }),
      }),
    ],
    dags: dags("waiting", long),
  });

const wentBack = (): DbtRollout =>
  rollout({
    environments: [
      staged(),
      environment({
        environment_name: "Production",
        deployment: deployment({
          status: "failed", requested_by: LINH, required_approvals: 1,
          failure: { code: "not_confirmed", message: "not confirmed" },
          timeline: { requested_at: ago(200), requested_by: LINH.id, started_at: ago(140), finished_at: ago(70), approvals },
          steps: [
            timed("checking", "done", 140, 11), timed("pointing", "done", 129, 2),
            timed("confirming", "failed", 127, 60, { done: 3, total: 4, code: "not_confirmed" }), timed("returning", "done", 67, 3),
          ],
        }),
      }),
    ],
    dags: dags("failed"),
  });

async function open(page: Page, server: FakeDbtServer, answer: DbtRollout | null, theme: "light" | "dark", width: number) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Sales", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["dbt", "sql_lab"], permissions: server.permissions }]);
    }
    if (path === `/api/ws/${WS}/databases`) return json(server.connections);
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      if (answer && path.endsWith("/releases/rel-8/rollout")) return json(answer);
      if (answer && path.endsWith("/releases/rel-8")) return json(server.releases[0]);
      if (await answerRollout(route, server)) return;
      const r = server.handle(req.method(), path + url.search);
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
  await page.setViewportSize({ width, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/pipelines/${WS}/deploy/${PROJECT}/releases/rel-8`);
  await expect(page.getByRole("heading", { level: 1, name: "Release r8" })).toBeVisible();
}

/** Without Airflow: production runs r8 after one approval, staging has not had it. */
function plain() {
  const server = seed();
  server.environments[1]!.release_id = "rel-8";
  server.deployments.push({
    id: "dep-plain", environment_id: "env-prod", release_id: "rel-8", from_release_id: "rel-7", kind: "promote", status: "active", note: null,
    required_approvals: 1, updated_at: ago(300), activates_at: null, requested_by: LINH, viewer_can: { approve: false, reject: false, cancel: false },
    timeline: { requested_at: ago(900), requested_by: LINH.id, started_at: ago(320), finished_at: ago(300), approvals: [{ ...approvals[0]!, at: ago(600) }] },
  });
  return server;
}

const noSideScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);

test.describe("release page on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1");
  test.use({ deviceScaleFactor: 2 });
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  const states = [
    ["waiting", () => [seed(), waiting()] as const, "Waiting for Airflow to load it"],
    ["failed", () => [seed(), wentBack()] as const, "Put r7 back"],
    ["no-airflow", () => [plain(), null] as const, "Timeline"],
  ] as const;

  for (const [name, make, text] of states) {
    for (const [theme, width] of [["light", 1440], ["dark", 1440], ["light", 390]] as const) {
      test(`${name}, ${theme} ${width}px: no sideways scroll, passes axe`, async ({ page }) => {
        const [server, answer] = make();
        await open(page, server, answer, theme, width);
        await expect(page.getByText(text).first()).toBeVisible();
        expect(await noSideScroll(page)).toBe(true);
        await assertNoAxeViolations(page, `${name} ${theme} ${width}`, "main");
        // The app shell scrolls inside itself: grow the window so the picture has the whole page.
        const hidden = await page.evaluate(() => Math.max(0, ...[...document.querySelectorAll("*")].filter((e) => /auto|scroll/.test(getComputedStyle(e).overflowY)).map((e) => e.scrollHeight - e.clientHeight)));
        await page.setViewportSize({ width, height: 900 + hidden });
        await page.screenshot({ path: `${SHOTS}/${name}-${theme}-${width}.png`, fullPage: true });
      });
    }
  }

  test("at 390px all four columns of the DAG table show, with icons for the environments", async ({ page }) => {
    await open(page, seed(), waiting(), "light", 390);
    const table = page.getByRole("table", { name: "DAGs in this release" });
    await expect(table.getByRole("columnheader")).toHaveCount(4);
    expect(await table.evaluate((t) => t.parentElement!.scrollWidth <= t.parentElement!.clientWidth)).toBe(true);
    await expect(table.getByText("Prod.", { exact: true })).toBeVisible();
    // The word is there for screen readers only.
    const word = await table.getByText("Waiting", { exact: true }).boundingBox();
    expect(word!.width).toBeLessThanOrEqual(1);
  });

  test("a DAG id of 250 characters at 390px does not widen the page", async ({ page }) => {
    await open(page, seed(), waiting(true), "light", 390);
    await expect(page.getByRole("cell", { name: LONG_DAG })).toBeVisible();
    expect(await noSideScroll(page)).toBe(true);
  });

  test("keyboard: the Details of a card opens with Enter", async ({ page }) => {
    await open(page, seed(), waiting(), "light", 1440);
    const summary = page.getByTestId("card-env-prod").locator("summary");
    await summary.focus();
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("card-env-prod").getByRole("heading", { name: "Approvals" })).toBeVisible();
  });
});
