import { test, expect, type Page } from "@playwright/test";

import { assertNoAxeViolations } from "./axe";

/**
 * The Airflow screens (slice A3) in a real browser, against an in-memory mock: list, create,
 * instance page, blocked instance, delete and the workspace settings section, in light and dark and at 390 px, by keyboard too.
 * Proves the UI, not the backend. Opt-in: EGRET_E2E_AIRFLOW_MOCK=1. Screenshots go to
 * EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_AIRFLOW_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const LONG = "sales-analytics-and-reporting-team-prod0";

const ago = (ms: number) => new Date(Date.now() - ms).toISOString();
const DAY = 86_400_000;

const instance = (id: string, name: string, over: object = {}) => ({
  id,
  name,
  workspace_id: "w1",
  workspace_name: "Sales",
  tier: "production",
  namespace: "airflow-1",
  desired: "running",
  delete_data: false,
  max_task_pods: 20,
  phase: "running",
  phase_since: ago(DAY),
  version: "3.4.1",
  generation: 1,
  observed_generation: 1,
  created_at: ago(12 * DAY),
  ...over,
});

const INSTANCES = [
  instance("i1", "sales-prod"),
  instance("i2", "sales-dev", { tier: "non_production", namespace: "airflow-2", phase: "stopped", desired: "stopped" }),
  instance("i3", "finance-prod", {
    workspace_id: "w3",
    workspace_name: "Finance",
    namespace: "airflow-3",
    phase: "blocked",
    reason: "database_access",
    version: null,
    created_at: ago(3 * 3_600_000),
    phase_since: ago(2 * 3_600_000),
  }),
];

const checks = (bad: boolean) =>
  ["namespace", "network", "database", "keys", "logs", "task_pods", "api_access"].map((check) => ({
    check,
    state: bad && check === "database" ? "failed" : bad && check !== "namespace" ? "not_checked" : "passed",
    checked_at: bad && check !== "database" && check !== "namespace" ? null : ago(3_600_000),
  }));

function detail(i: (typeof INSTANCES)[number]) {
  const blocked = i.phase === "blocked";
  return {
    instance: i,
    creation_step: blocked ? "installing" : null,
    fix: blocked ? { command: "GRANT CONNECT ON DATABASE airflow_finance TO airflow_finance;" } : null,
    // As the design sizes them: production runs two API servers and one of each other component.
    components: ["api_server", "scheduler", "dag_processor", "triggerer"].map((component) => {
      const pods = blocked ? null : component === "api_server" && i.tier === "production" ? 2 : 1;
      return { component, ready: !blocked, replicas: pods, ready_replicas: pods };
    }),
    running_task_pods: blocked ? null : 3,
    namespace_gone: false,
    checks: checks(blocked),
    environments: blocked ? [] : [{ environment_id: "e1", environment_name: "production", project_id: "p1", project_name: "shop" }],
    events: [
      { at: ago(3_600_000), phase: i.phase, message: blocked ? "The database refused the instance" : "Daily check passed" },
      { at: ago(12 * DAY), phase: "running", message: "Airflow started" },
    ],
    keys: [],
  };
}

const OPTIONS = { configured: true, missing: [], namespaces: ["airflow-4", "airflow-5"], max_task_pods: 20, version: "3.4.1" };

async function mockApi(page: Page, opts: { instances?: typeof INSTANCES; options?: object } = {}) {
  const instances = opts.instances ?? INSTANCES.map((i) => ({ ...i }));
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me")
      return json({ user_id: "u1", email: "alice@example.com", platform_roles: ["platform_admin"], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") return json([]);
    if (path === "/api/admin/workspaces")
      return json(
        ["Sales", "Marketing", "Finance"].map((name, n) => ({
          id: `w${n === 0 ? 1 : n === 1 ? 2 : 3}`,
          slug: name.toLowerCase(),
          name,
          status: "active",
          created_at: "2026-01-01T00:00:00Z",
        })),
      );
    if (path === "/api/control-plane/airflow/options") return json(opts.options ?? OPTIONS);
    if (path === "/api/control-plane/airflow/instances") {
      if (req.method() !== "POST") return json({ instances });
      const body = req.postDataJSON() as { name: string };
      const created = instance("i9", body.name, { workspace_id: "w2", workspace_name: "Marketing", phase: "checking", phase_since: ago(20_000), created_at: ago(30_000), version: null });
      instances.push(created);
      return json(created, 202);
    }
    const one = path.match(/^\/api\/control-plane\/airflow\/instances\/([^/]+)/);
    if (one) {
      const found = instances.find((i) => i.id === one[1]);
      if (!found) return json({ error: "not found: airflow instance", code: "not_found" }, 404);
      if (req.method() === "DELETE") {
        found.phase = "deleting";
        return json(found, 202);
      }
      const d = detail(found);
      if (found.phase === "checking") return json({ ...d, creation_step: "checking", checks: checks(false).map((c) => ({ ...c, state: "not_checked", checked_at: null })), environments: [], components: d.components.map((c) => ({ ...c, ready: false })), events: [] });
      return json(d);
    }
    return json([]);
  });
}

/** The workspace side: two dbt environments, one instance per tier; the map call is remembered. */
async function mockWorkspace(page: Page) {
  const held: Record<string, string | null> = { e1: "i1", e2: null };
  await page.route((u) => u.pathname.startsWith("/api/me/workspaces") || u.pathname.startsWith("/api/ws/sales/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/me/workspaces")
      return json([{ id: "w1", slug: "sales", name: "Sales", status: "active", features: ["dbt"], permissions: ["dbt:environment:read", "dbt:environment:manage"] }]);
    if (path === "/api/ws/sales/airflow")
      return json({
        enabled: true,
        environments: Object.keys(held).map((e) => ({
          environment_id: e,
          environment_name: e === "e1" ? "production" : "staging",
          deployment_type: e === "e1" ? "production" : "staging",
          project_id: "p1",
          project_name: "shop",
          instance_id: held[e],
        })),
        instances: [
          ["i1", "sales-prod", "production", "running"],
          ["i2", "sales-dev", "non_production", "stopped"],
        ].map(([id, name, tier, state]) => ({
          id,
          name,
          tier,
          state,
          environments: Object.entries(held)
            .filter(([, v]) => v === id)
            .map(([e]) => ({ environment_id: e, project_id: "p1" })),
        })),
      });
    const map = path.match(/^\/api\/ws\/sales\/airflow\/environments\/([^/]+)$/);
    if (map && req.method() === "PUT") {
      held[map[1]] = (req.postDataJSON() as { instance_id: string | null }).instance_id;
      return route.fulfill({ status: 204 });
    }
    return json([]);
  });
}

async function theme(page: Page, value: "light" | "dark", width = 1280, height = 900) {
  await page.setViewportSize({ width, height });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), value);
}

const noSidewaysScroll = (page: Page) =>
  page.evaluate(() => [...document.querySelectorAll("html, main")].every((e) => e.scrollWidth <= e.clientWidth + 1));

async function shot(page: Page, name: string) {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png`, animations: "disabled" });
}

test.describe("airflow screens (mock API)", () => {
  test.skip(!ENABLED, "set EGRET_E2E_AIRFLOW_MOCK=1");
  test.use({ deviceScaleFactor: 2 });

  for (const mode of ["light", "dark"] as const) {
    for (const [size, width, height] of [["desktop", 1280, 900], ["phone", 390, 844]] as const) {
      test(`${mode}, ${size}: every screen renders, passes axe and does not scroll sideways`, async ({ page }) => {
        await theme(page, mode, width, height);
        await mockApi(page);
        const check = async (name: string) => {
          expect(await noSidewaysScroll(page), name).toBe(true);
          await shot(page, `${size}-${mode}-${name}`);
          // The page or the open dialog; the app frame has its own specs.
          // A button that was just enabled is still fading in, which axe would read as low contrast. Spinners never end.
          await page.evaluate(() => Promise.all(document.getAnimations().filter((x) => x instanceof CSSTransition).map((x) => x.finished.catch(() => undefined))));
          await assertNoAxeViolations(page, name, (await page.getByRole("dialog").count()) ? '[role="dialog"]' : "main");
        };

        await page.goto("/control-plane/airflow");
        await expect(page.getByRole("link", { name: "sales-prod" })).toBeVisible();
        // A phone shows the status under the name, so a blocked instance is seen without scrolling.
        // Once per row at each width: the hidden copy is out of the accessibility tree too.
        const blocked = page.getByRole("row", { name: /finance-prod/ });
        await expect(blocked.getByText("Blocked").filter({ visible: true })).toHaveCount(1);
        await expect(blocked.getByText("Blocked").filter({ visible: true })).toBeInViewport({ ratio: 1 });
        await expect(page.getByRole("columnheader", { name: "Status" })).toHaveCount(size === "phone" ? 0 : 1);
        await expect(blocked.getByRole("cell", { name: /Blocked/ })).toHaveAccessibleName(size === "phone" ? /finance-prod.*Blocked/ : "Blocked");
        await check("1-list");

        await page.getByRole("button", { name: "Create instance" }).click();
        const dialog = page.getByRole("dialog");
        await dialog.getByRole("combobox", { name: "Workspace" }).click();
        await page.getByRole("option", { name: "Marketing" }).click();
        await expect(dialog.getByText("marketing-prod")).toBeVisible();
        await check("3-create");
        await dialog.getByRole("button", { name: "Create instance" }).click();
        await expect(page.getByRole("list", { name: "Creation steps" })).toBeVisible();
        await check("4-creating");

        await page.goto("/control-plane/airflow/i1");
        await expect(page.getByRole("heading", { name: "sales-prod" })).toBeVisible();
        await expect(page.getByText("Tasks running now: 3 of 20")).toBeVisible();
        await expect(page.getByText("2 of 2 ready")).toHaveCount(1);
        await expect(page.getByText("1 of 1 ready")).toHaveCount(3);
        await check("5-running");

        await page.goto("/control-plane/airflow/i3");
        await expect(page.getByRole("region", { name: "The database refused the instance" })).toBeVisible();
        await check("6-blocked");

        await page.goto("/control-plane/airflow/i1");
        await page.getByRole("button", { name: "Delete" }).click();
        await page.getByRole("checkbox", { name: "Also delete run history and logs" }).click();
        await expect(page.getByRole("textbox", { name: "Type sales-prod to confirm" })).toBeVisible();
        await check("7-delete");
      });

      test(`${mode}, ${size}: workspace settings connects an environment`, async ({ page }) => {
        await theme(page, mode, width, height);
        await mockApi(page);
        await mockWorkspace(page);
        await page.goto("/explore/sales/settings/airflow");
        const staging = page.getByRole("combobox", { name: "Airflow of shop / staging" });
        await expect(staging).toBeVisible();
        await expect(page.getByRole("link", { name: "Airflow", exact: true }).filter({ visible: true }).last()).toBeVisible();
        await staging.click();
        await page.getByRole("option", { name: "sales-dev" }).click();
        await expect(staging).toHaveText("sales-dev");
        expect(await noSidewaysScroll(page)).toBe(true);
        // The status column is on screen too, not scrolled out of the table.
        expect(await page.getByRole("table").evaluate((t) => t.scrollWidth <= t.parentElement!.clientWidth + 1)).toBe(true);
        await shot(page, `${size}-${mode}-8-workspace-settings`);
        await assertNoAxeViolations(page, "workspace settings", "main");
      });
    }
  }

  test("empty and not set up", async ({ page }) => {
    await theme(page, "light");
    await mockApi(page, { instances: [] });
    await page.goto("/control-plane/airflow");
    await expect(page.getByText("No Airflow instance yet")).toBeVisible();
    await shot(page, "desktop-light-2-empty");
    await assertNoAxeViolations(page, "empty", "main");

    const other = await page.context().newPage();
    await theme(other, "light");
    await mockApi(other, { instances: [], options: { ...OPTIONS, configured: false, missing: ["enabled", "namespaces", "image", "database_egress", "logs_egress"], namespaces: [] } });
    await other.goto("/control-plane/airflow");
    await expect(other.getByText("airflow.database.egress")).toBeVisible();
    await expect(other.getByRole("button", { name: "Create instance" })).toHaveCount(0);
    await shot(other, "desktop-light-2b-not-set-up");
    await assertNoAxeViolations(other, "not set up", "main");
  });

  test("a 40 character name fits at 390 px", async ({ page }) => {
    expect(LONG).toHaveLength(40);
    await theme(page, "light", 390, 844);
    await mockApi(page, { instances: [instance("i1", LONG)] });
    await page.goto("/control-plane/airflow/i1");
    await expect(page.getByRole("heading", { name: LONG })).toBeVisible();
    expect(await noSidewaysScroll(page)).toBe(true);
    await page.getByRole("button", { name: "Delete" }).click();
    await page.getByRole("checkbox", { name: "Also delete run history and logs" }).click();
    const box = await page.getByRole("dialog").boundingBox();
    expect(box!.x).toBeGreaterThanOrEqual(0);
    expect(box!.x + box!.width).toBeLessThanOrEqual(390);
    expect(await page.locator('[data-slot="dialog-body"]').evaluate((e) => e.scrollWidth <= e.clientWidth + 1)).toBe(true);
  });

  test("keyboard: dialogs give the focus back, tabs move with arrows, Copy works", async ({ page, context }) => {
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);
    await theme(page, "light");
    await mockApi(page);
    await page.goto("/control-plane/airflow");
    const create = page.getByRole("button", { name: "Create instance" });
    await create.focus();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("dialog")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(create).toBeFocused();

    await page.goto("/control-plane/airflow/i3");
    const del = page.getByRole("button", { name: "Delete" });
    await del.focus();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("dialog")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(del).toBeFocused();

    await page.getByRole("button", { name: "Copy" }).focus();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("button", { name: "Copied" })).toBeFocused();
    expect(await page.evaluate(() => navigator.clipboard.readText())).toContain("GRANT CONNECT");

    await page.getByRole("tab", { name: "Overview" }).focus();
    await page.keyboard.press("ArrowRight");
    await expect(page.getByRole("tab", { name: "Events" })).toHaveAttribute("aria-selected", "true");
    await expect(page).toHaveURL(/tab=events/);
    await page.reload();
    await expect(page.getByRole("tab", { name: "Events" })).toHaveAttribute("aria-selected", "true");
  });
});
