import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { computeGate } from "../../src/components/dbt/__tests__/fakeReviewGate";

/**
 * dbt P4.3 review UI in a real browser, against the IN-MEMORY MOCK of the API (`FakeDbtServer` +
 * `fakeReviewGate.ts`; the real routes are not built yet). Proves layout and the gate -> 409 -> override flow;
 * proves nothing about the real backend. Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173.
 * Screenshots go to EGRET_E2E_SHOTS (default /tmp/dbt-review-shots), never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-review-shots";
const READ = ["dbt:read", "dbt:cr:read", "dbt:environment:read", "dbt:release:read"];
const MERGER = [...READ, "dbt:review", "dbt:merge"];

async function mockApi(page: Page, server: FakeDbtServer) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["dbt", "sql_lab"], permissions: server.permissions }]);
    }
    if (path === `/api/ws/${WS}/databases`) return json(server.connections);
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/plain", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

async function go(page: Page, path: string, theme: "light" | "dark" = "light", width = 1440) {
  await page.setViewportSize({ width, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${path}`);
}

const noSideScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);

const env = (over: Record<string, unknown> = {}) => ({
  id: "env-prod", project_id: "p1", name: "prod", kind: "deployment", deployment_type: "production", git_ref: null,
  target_catalog: "analytics", target_schema: "marts", dbt_version: "1.9.4", env_vars: {}, run_as: { principal: "svc_dbt_acme_prod" },
  job_count: 2, state: null, release_id: null,
  promotion_policy: { mode: "manual", source_env: null, required_approvals: 1, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] },
  ...over,
});

test.describe("dbt review UI on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(90_000);
  mkdirSync(SHOTS, { recursive: true });

  function fresh(permissions = MERGER, opts: { platformPermissions?: string[] } = {}) {
    const server = new FakeDbtServer({ permissions, ...opts });
    server.seedChangeRequests();
    server.seedReviewGate();
    server.environments.push(env(), env({ id: "env-stg", name: "staging", deployment_type: "staging", job_count: 1 }));
    return server;
  }

  test("gate unmet, then 409 when a check turns red, then override with a reason", async ({ page }) => {
    const server = fresh(MERGER, { platformPermissions: ["dbt:gate:override"] });
    server.rg.ownerGroup.add("u1");
    server.rg.allowOverride = true;
    await mockApi(page, server);
    await go(page, "changes/p1/13");
    const bar = page.getByTestId("gate-bar");
    await expect(bar.getByTestId("gate-headline")).toContainText("Ask a reviewer for 1 more approval");
    await expect(bar.getByTestId("req-approvals")).toContainText("Not met");

    await page.getByRole("tab", { name: "Conversation" }).click();
    await page.getByTestId("review-form").getByRole("button", { name: "Approve" }).click();
    await expect(bar.getByTestId("gate-headline")).toHaveText("Ready to merge");

    // A check turns red after the page loaded; Merge still looks available.
    const cr = server.changeRequests.find((c) => c.number === 13)!;
    cr.ci = { ...cr.ci, state: "failed" };
    await page.getByTestId("merge-open").click();
    await page.getByTestId("merge-confirm").click();
    await expect(page.getByTestId("merge-refused")).toContainText("A check failed on this commit");
    expect(cr.status).toBe("open");

    await page.getByTestId("override-start").click();
    const confirm = page.getByTestId("merge-confirm");
    await page.getByLabel("Why is this safe to merge?").fill("too short");
    await expect(confirm).toBeDisabled();
    await page.getByLabel("Why is this safe to merge?").fill("CI runner is down, verified by hand");
    await expect(confirm).toBeEnabled();
    await confirm.click();
    await expect(page.getByTestId("gate-headline")).toHaveText("Merged");
    expect(cr.status).toBe("merged");
  });

  test("a viewer without review or merge permission sees why, and no action", async ({ page }) => {
    await mockApi(page, fresh(READ));
    await go(page, "changes/p1/13");
    await expect(page.getByTestId("merge-disabled")).toContainText("You need the dbt:merge permission to merge.");
    await expect(page.getByTestId("merge-open")).toHaveCount(0);
    await page.getByRole("tab", { name: "Conversation" }).click();
    await expect(page.getByTestId("review-no-permission")).toBeVisible();
    await expect(page.getByTestId("review-form").getByRole("button", { name: "Approve" })).toHaveCount(0);
  });

  test("a user without dbt:cr:read gets no gate", async ({ page }) => {
    await mockApi(page, fresh(["dbt:read"]));
    await go(page, "changes/p1/13");
    await expect(page.getByText(/dbt:cr:read/).first()).toBeVisible();
    await expect(page.getByTestId("gate-bar")).toHaveCount(0);
  });

  for (const [theme, width] of [["light", 1440], ["dark", 1440], ["light", 768], ["dark", 768]] as const) {
    test(`screenshots ${theme} ${width}`, async ({ page }) => {
      test.setTimeout(240_000); // about a dozen full-page captures and route changes in one test
      const server = fresh(MERGER, { platformPermissions: ["dbt:gate:override"] });
      server.rg.allowOverride = true;
      await mockApi(page, server);
      const tag = `${theme}-${width}`;
      const shot = async (name: string) => {
        expect(await noSideScroll(page), `${name} scrolls sideways`).toBe(true);
        await page.waitForTimeout(400); // let dialog and button transitions settle
        await page.screenshot({ path: `${SHOTS}/${name}-${tag}.png`, fullPage: true });
      };

      await go(page, "changes/p1/13", theme, width);
      await expect(page.getByTestId("gate-bar")).toBeVisible();
      await shot("1-merge-status");
      await page.getByTestId("merge-open").click();
      await page.getByLabel("Why is this safe to merge?").fill("Hotfix for the finance close, reviewed offline.");
      await expect(page.getByTestId("merge-confirm")).toBeEnabled();
      await shot("4-merge-override");
      await page.keyboard.press("Escape");

      await go(page, "changes/p1/13?tab=files", theme, width);
      await page.getByTestId("file-models/marts/finance/revenue_by_region.sql").getByRole("button").first().click();
      await expect(page.getByTestId("patch")).toBeVisible();
      await shot("2a-files");
      await go(page, "changes/p1/13?tab=impact", theme, width);
      await expect(page.getByTestId("impact-panel")).toBeVisible();
      await shot("2b-impact");

      await go(page, "changes/p1/13?tab=reviews", theme, width);
      await expect(page.getByTestId("review-form")).toBeVisible();
      await page.getByTestId("review-form").getByRole("radio", { name: "Request changes" }).click();
      await page.getByLabel("What should change?").fill("Cast amount_vnd to decimal(18, 0) before the sum.");
      await page.getByTestId("review-form").getByRole("button", { name: "Request changes" }).click();
      await expect(page.getByTestId("review-rv1")).toBeVisible();
      await shot("3-reviews");

      await go(page, "p1?tab=policy", theme, width);
      await expect(page.getByTestId("policy-panel")).toBeVisible();
      await shot("5-policy");

      await go(page, "p1?tab=environments", theme, width);
      await page.getByRole("button", { name: "Who can deploy to prod" }).click();
      await expect(page.getByTestId("access-table")).toBeVisible();
      await shot("6-env-access");
    });
  }

  test("empty, error and no-permission states render", async ({ page }) => {
    const server = fresh(READ);
    server.rg.gateReply = { status: 500, body: { error: "gate store down" } };
    await mockApi(page, server);
    await go(page, "changes/p1/14?tab=files", "light", 1440);
    await expect(page.getByTestId("merge-line")).toContainText("Could not load the merge status");
    await expect(page.getByTestId("files-empty")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/states-gate-error-files-empty.png`, fullPage: true });
    await page.getByTestId("merge-line").click();
    await expect(page.getByTestId("gate-error")).toBeVisible();
    await go(page, "changes/p1/14?tab=impact");
    await expect(page.getByTestId("impact-not-ready")).toBeVisible();
    await go(page, "changes/p1/13?tab=reviews");
    await expect(page.getByTestId("reviews-empty")).toBeVisible();
  });

  test("several rules fixed by running CI share one Re-run checks button", async ({ page }) => {
    const server = fresh([...MERGER, "dbt:ci:run"]);
    const c = server.changeRequests.find((x: any) => x.number === 11)!;
    c.ci.state = "stale";
    const gate = computeGate(server, c);
    const slim = gate.requirements.find((r: any) => r.fix?.action.kind === "rerun_ci");
    gate.requirements.push({ ...slim, id: "checks:parse", title: "CI: parse" });
    server.failAlways.set("GET /change-requests/11/gate", { status: 200, body: gate });
    await mockApi(page, server);
    await go(page, "changes/p1/11");
    const bar = page.getByTestId("gate-bar");
    await expect(bar.getByTestId("req-checks:parse")).toBeVisible();
    await expect(bar.getByRole("button", { name: "Re-run checks" })).toHaveCount(1);
    await page.screenshot({ path: `${SHOTS}/merge-gate-rerun.png` });
  });
});
