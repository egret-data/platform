import { test, expect, type Locator, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { settled } from "./settled";

/**
 * The dbt Studio in a real browser, against an IN-MEMORY MOCK of the API (the backend does not
 * exist yet): every `/api/**` request is answered by `FakeDbtServer`, the same fake the unit tests
 * use. It proves the layout, Monaco and the panes work together; it proves nothing about the real
 * backend. Opt-in, like the other specs here: EGRET_E2E_DBT_MOCK=1, with the Vite dev server up.
 * Screenshots go to EGRET_E2E_SHOTS (default /tmp/dbt-studio-shots), never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-studio-shots";

async function mockApi(page: Page, server: FakeDbtServer, platformPermissions: string[] = []) {
  // Only the API: Vite serves modules under /src/api/ too, which a "**/api/**" glob would swallow.
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") {
      return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: platformPermissions });
    }
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["dbt", "sql_lab"], permissions: server.permissions }]);
    }
    if (path === `/api/ws/${WS}/databases`) return json(server.connections);
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/event-stream", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

/** The tree opens its top level on its own: click a folder only when it is closed. */
async function openPath(tree: Locator, parts: string[]) {
  for (const [i, part] of parts.entries()) {
    const row = tree.getByRole("treeitem").filter({ has: tree.page().getByText(part, { exact: true }) }).first();
    const last = i === parts.length - 1;
    // The top level opens a moment after the files arrive: give that a chance before toggling it shut.
    const open = last
      ? false
      : await expect.poll(() => row.getAttribute("aria-expanded"), { timeout: 1500 }).toBe("true").then(() => true, () => false);
    if (!open) await tree.getByText(part, { exact: true }).click();
  }
}

/** Empty the focused Monaco model. Select all and Delete, until it is empty. */
async function clearEditor(page: Page) {
  const lines = page.locator(".monaco-editor .view-lines").first();
  await page.locator(".monaco-editor").first().click();
  await expect(async () => {
    // Control, not ControlOrMeta: Monaco's native edit context reads Meta+A as nothing on a macOS host.
    await page.keyboard.press("Control+a");
    await page.keyboard.press("Delete");
    expect((await lines.innerText()).trim()).toBe("");
  }).toPass({ timeout: 10_000 });
}

async function openStudio(page: Page, theme: "light" | "dark") {
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${PROJECT}/studio`);
  await expect(page.getByTestId("dbt-studio")).toBeVisible();
}

test.describe("dbt Studio on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(120_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const vp of [
    { name: "1440", width: 1440, height: 900 },
    { name: "768", width: 768, height: 1024 },
  ]) {
    for (const theme of ["light", "dark"] as const) {
      test(`edit, preview and commit flow, ${theme} at ${vp.name}`, async ({ page }) => {
        const server = new FakeDbtServer();
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await mockApi(page, server);
        await openStudio(page, theme);

        const tree = page.getByRole("tree", { name: "Project files" });
        await openPath(tree, ["models", "marts", "orders.sql"]);
        const editor = page.locator(".monaco-editor").first();
        await expect(editor).toBeVisible();
        await expect(page.getByText("stg_customers").first()).toBeVisible();

        // Edit, so the tab shows its unsaved dot, then save, so Git lists the change.
        await editor.click();
        await page.keyboard.type("-- note\n");
        await expect(page.getByLabel("Unsaved changes")).toBeVisible();
        await page.keyboard.press("ControlOrMeta+s");
        await expect(page.getByLabel("Unsaved changes")).toHaveCount(0);
        await expect(page.getByTestId("dbt-changes").getByText("orders.sql")).toBeVisible();

        await page.keyboard.press("ControlOrMeta+Enter");
        await expect(page.getByText("Customer 1")).toBeVisible();

        // The page itself must not scroll sideways, and the status bar must be on screen.
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        expect(overflow).toBeLessThanOrEqual(0);
        await expect(page.getByTestId("dbt-status-bar")).toBeInViewport();
        // The runtime dbt-core version comes from the session, not from the project's configured one.
        await expect(page.getByTestId("dbt-status-version")).toHaveText("dbt 1.9.4");
        await page.screenshot({ path: `${SHOTS}/studio-${theme}-${vp.name}.png` });
      });
    }
  }


  // #955: the git secret picker without a bind right, and the 403 when a credentialed repository changes host.
  const P955 = process.env.P955_SHOTS ?? SHOTS;
  for (const vp of [
    { name: "1440", width: 1440, height: 900 },
    { name: "768", width: 768, height: 1024 },
  ]) {
    for (const theme of ["light", "dark"] as const) {
      test(`project form: git secret picker locked without secret:use, ${theme} at ${vp.name}`, async ({ page }) => {
        mkdirSync(P955, { recursive: true });
        const server = new FakeDbtServer({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"] });
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await mockApi(page, server);
        await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
        await page.goto(`/explore/${WS}/dbt/${PROJECT}/settings`);
        await expect(page.getByRole("combobox", { name: "Git secret" })).toBeDisabled({ timeout: 20_000 });
        await expect(page.getByText(/Attaching a git secret needs secret:use/)).toBeVisible();
        await expect(page.getByRole("button", { name: "Add git secret" })).toHaveCount(0);
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        expect(overflow).toBeLessThanOrEqual(0);
        await page.getByLabel("Git secret").scrollIntoViewIfNeeded();
        await page.screenshot({ path: `${P955}/git-secret-locked-${theme}-${vp.name}.png` });
      });

      test(`project form: 403 when the host of a credentialed repository changes, ${theme} at ${vp.name}`, async ({ page }) => {
        mkdirSync(P955, { recursive: true });
        // The page lets the user try (secret:read on the platform); the server then refuses the host change.
        const server = new FakeDbtServer({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"], bindRight: false, attachedSecret: "sec1" });
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await mockApi(page, server, ["secret:read"]);
        await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
        await page.goto(`/explore/${WS}/dbt/${PROJECT}/settings`);
        const repo = page.getByLabel("Repository URL");
        await expect(repo).toBeVisible({ timeout: 20_000 });
        await expect(page.getByRole("combobox", { name: "Git secret" })).toBeEnabled();
        await repo.fill("https://git.other.example/acme/shop.git");
        await page.getByRole("button", { name: "Save" }).click();
        await expect(page.getByRole("alert").filter({ hasText: "different host" })).toBeVisible();
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        expect(overflow).toBeLessThanOrEqual(0);
        await page.screenshot({ path: `${P955}/git-host-change-forbidden-${theme}-${vp.name}.png` });
      });
    }
  }

  // Screenshots for the docs go to P1C_SHOTS (default: next to the others), never into the repo.
  const P1C = process.env.P1C_SHOTS ?? SHOTS;
  for (const vp of [
    { name: "1440", width: 1440, height: 900 },
    { name: "768", width: 768, height: 1024 },
  ]) {
    for (const theme of ["light", "dark"] as const) {
      for (const failure of [
        { code: "subdirectory_not_found", status: 422, message: "the project subdirectory is not in the repository", heading: "The project folder is not in the repository" },
        { code: "default_branch_not_found", status: 422, message: "the default branch is not in the repository", heading: "The default branch is not in the repository" },
      ]) {
        test(`a session failed with ${failure.code}, ${theme} at ${vp.name}`, async ({ page }) => {
          mkdirSync(P1C, { recursive: true });
          const server = new FakeDbtServer();
          server.openFailure = { status: failure.status, code: failure.code, message: failure.message };
          await page.setViewportSize({ width: vp.width, height: vp.height });
          await mockApi(page, server);
          await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
          await page.goto(`/explore/${WS}/dbt/${PROJECT}/studio`);
          // The first files call fails; the gate then shows why, and the Studio is gone.
          await expect(page.getByTestId("dbt-session-failed")).toBeVisible({ timeout: 20_000 });
          await expect(page.getByRole("heading", { name: failure.heading })).toBeVisible();
          await expect(page.getByRole("link", { name: "Open project settings" })).toBeVisible();
          const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
          expect(overflow).toBeLessThanOrEqual(0);
          await page.screenshot({ path: `${P1C}/session-${failure.code}-${theme}-${vp.name}.png` });
        });
      }

      test(`a ready session with a default_branch_pending warning, ${theme} at ${vp.name}`, async ({ page }) => {
        mkdirSync(P1C, { recursive: true });
        const server = new FakeDbtServer();
        server.warning = "default_branch_pending: the default branch is now main but the working copy is on feat and models/a.sql, models/b.sql would be lost or overwritten (+3 more)";
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await mockApi(page, server);
        await openStudio(page, theme);
        const banner = page.getByTestId("dbt-session-warning");
        await expect(banner).toBeVisible();
        await expect(banner).toContainText("still on the old branch");
        await expect(banner.getByRole("button", { name: "Restart session" })).toBeVisible();
        // The Studio stays usable and nothing spills out sideways.
        await expect(page.getByTestId("dbt-status-bar")).toBeInViewport();
        await expect(page.getByRole("tree", { name: "Project files" })).toBeVisible();
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        expect(overflow).toBeLessThanOrEqual(0);
        await page.screenshot({ path: `${P1C}/session-warning-default_branch_pending-${theme}-${vp.name}.png` });
      });

      test(`a command that ended in error shows its reason, ${theme} at ${vp.name}`, async ({ page }) => {
        mkdirSync(P1C, { recursive: true });
        const server = new FakeDbtServer();
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await mockApi(page, server);
        await openStudio(page, theme);
        await page.getByLabel("dbt command").fill("dbt build --select fail");
        await page.getByRole("button", { name: "Run", exact: true }).click();
        await expect(page.getByTestId("dbt-invocation-error")).toHaveText("stopped: the engine token expired", { timeout: 20_000 });
        await expect(page.getByRole("log", { name: "Command log" })).toBeVisible();
        await page.screenshot({ path: `${P1C}/command-error-${theme}-${vp.name}.png` });
      });
    }
  }

  test("lineage tab and commands tab, light at 1440", async ({ page }) => {
    const server = new FakeDbtServer();
    await page.setViewportSize({ width: 1440, height: 900 });
    await mockApi(page, server);
    await openStudio(page, "light");
    await openPath(page.getByRole("tree", { name: "Project files" }), ["models", "marts", "orders.sql"]);
    await expect(page.locator(".monaco-editor").first()).toBeVisible();
    await page.getByRole("tab", { name: "Lineage" }).click();
    await expect(page.locator(".react-flow__node").first()).toBeVisible();
    await expect(page.locator(".react-flow__edge path.react-flow__edge-path").first()).toBeAttached();
    await page.screenshot({ path: `${SHOTS}/lineage-light-1440.png` });

    await page.getByLabel("dbt command").fill("dbt build --select orders+");
    await page.getByRole("button", { name: "Run", exact: true }).click();
    await expect(page.getByRole("tab", { name: /Commands/ })).toHaveAttribute("aria-selected", "true");
    await expect(page.getByText("Done. PASS=3")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/commands-light-1440.png` });
  });

  test("Preview refused with upstream_not_built: Build upstream, then the rows, light at 1440", async ({ page }) => {
    const server = new FakeDbtServer({ upstreamMissing: ["stg_orders", "raw_orders"] });
    await page.setViewportSize({ width: 1440, height: 900 });
    await mockApi(page, server);
    await openStudio(page, "light");
    await openPath(page.getByRole("tree", { name: "Project files" }), ["models", "marts", "orders.sql"]);
    await expect(page.locator(".monaco-editor").first()).toBeVisible();
    await page.getByRole("button", { name: /Preview/ }).click();
    const panel = page.getByTestId("upstream-not-built");
    await expect(panel).toContainText("not built in your personal schema");
    await expect(panel.getByText("stg_orders", { exact: true })).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/build-upstream-light-1440.png` });
    await panel.getByRole("button", { name: "Build upstream" }).click();
    await expect(page.getByTestId("upstream-progress")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/build-upstream-building-light-1440.png` });
    await expect(page.getByText("Customer 1")).toBeVisible({ timeout: 20_000 });
    await expect(page.getByTestId("upstream-not-built")).toHaveCount(0);
  });

  test("a failed Build upstream says so and offers another try, light at 1440", async ({ page }) => {
    const server = new FakeDbtServer({ upstreamMissing: ["stg_orders"], upstreamBuildFails: true });
    await page.setViewportSize({ width: 1440, height: 900 });
    await mockApi(page, server);
    await openStudio(page, "light");
    await openPath(page.getByRole("tree", { name: "Project files" }), ["models", "marts", "orders.sql"]);
    await expect(page.locator(".monaco-editor").first()).toBeVisible();
    await page.getByRole("button", { name: /Preview/ }).click();
    await page.getByRole("button", { name: "Build upstream" }).click();
    await expect(page.getByTestId("upstream-failed")).toContainText("The build failed: stopped: the engine token expired.", { timeout: 20_000 });
    await expect(page.getByRole("button", { name: "Build upstream again" })).toBeEnabled();
    await page.screenshot({ path: `${SHOTS}/build-upstream-failed-light-1440.png` });
  });

  test("a commit on the protected branch invites a new branch", async ({ page }) => {
    const server = new FakeDbtServer();
    await mockApi(page, server);
    await openStudio(page, "light");
    await page.getByRole("tree", { name: "Project files" }).getByText("README.md", { exact: true }).click();
    // Wait for the file to load: typing into a tab that is still loading is dropped and cannot be saved.
    await expect(page.locator(".monaco-editor").first().getByText("A sample dbt project.")).toBeVisible();
    await page.locator(".monaco-editor").first().click();
    await page.keyboard.type("x");
    await expect(page.getByLabel("Unsaved changes")).toBeVisible();
    await page.keyboard.press("ControlOrMeta+s");
    await expect(page.getByLabel("Unsaved changes")).toHaveCount(0);
    await expect(page.getByRole("region", { name: "Git" }).getByRole("button", { name: /Create branch/ })).toBeVisible();
    await expect(page.getByTestId("dbt-status-branch")).toContainText("main");
    await expect(page.getByTestId("dbt-status-branch")).toContainText("protected");
    await page.screenshot({ path: `${SHOTS}/protected-branch-light.png` });
  });

  test("a lineage node with no original_file_path still opens its file", async ({ page }) => {
    const server = new FakeDbtServer(); // lineagePaths off: original_file_path is null
    await page.setViewportSize({ width: 1440, height: 900 });
    await mockApi(page, server);
    await openStudio(page, "light");
    await openPath(page.getByRole("tree", { name: "Project files" }), ["models", "marts", "orders.sql"]);
    await page.getByRole("tab", { name: "Lineage" }).click();
    await page.locator(".react-flow__node").filter({ hasText: "stg_customers" }).dblclick();
    await expect(page.getByRole("tab", { name: /stg_customers\.sql/ })).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/lineage-fallback-light.png` });
  });

  /** An empty model open in the Studio, with the manifest index already read. */
  async function emptyEditor(page: Page) {
    const server = new FakeDbtServer();
    await page.setViewportSize({ width: 1440, height: 900 });
    await mockApi(page, server);
    await openStudio(page, "light");
    await openPath(page.getByRole("tree", { name: "Project files" }), ["models", "staging", "stg_customers.sql"]);
    await expect(page.locator(".monaco-editor").first()).toBeVisible();
    // The index is read once the Studio is up: do not type before it arrived.
    await expect.poll(() => server.calls.some((c) => c.path.endsWith("/session/manifest/index"))).toBe(true);
    await clearEditor(page);
    return page.locator(".suggest-widget .monaco-list-row");
  }

  /**
   * Put the text in the editor in one edit and wait until the editor shows it. Typing it key by key
   * raced Monaco's auto-closed quote and re-render: on a busy machine the caret jumped (`ref('s')}}t_`),
   * so the suggestions were asked for in the wrong place. The trigger character is then replaced by an
   * explicit Ctrl+Space in `suggestionsFor`.
   */
  async function putText(page: Page, text: string) {
    await page.keyboard.insertText(text);
    await expect(page.locator(".monaco-editor .view-lines").first()).toContainText(text.replace(/\s/g, " "));
  }

  /** The trigger character can land before the editor re-reads the line on a busy machine: ask again. */
  async function suggestionsFor(page: Page, rows: Locator, text: string) {
    await expect(async () => {
      if ((await rows.filter({ hasText: text }).count()) === 0) await page.keyboard.press("Control+Space");
      await expect(rows.filter({ hasText: text })).toHaveCount(1, { timeout: 3000 });
    }).toPass({ timeout: 20_000 });
  }

  test.describe("autocomplete from the manifest index", () => {
    test("ref('…'): models, seeds and snapshots, never sources or tests", async ({ page }) => {
      const rows = await emptyEditor(page);
      await putText(page, "select * from {{ ref('stg_");
      await suggestionsFor(page, rows, "stg_orders");
      await expect(rows.filter({ hasText: "stg_customers" })).toHaveCount(1);
      await expect(rows.filter({ hasText: "countries" })).toHaveCount(0);
      await page.screenshot({ path: `${SHOTS}/autocomplete-ref-light-1440.png` });
    });

    test("source('src', 'table'): two levels", async ({ page }) => {
      const rows = await emptyEditor(page);
      await putText(page, "select * from {{ source('");
      await suggestionsFor(page, rows, "raw");
      await page.keyboard.press("Enter");
      await expect(page.locator(".monaco-editor .view-lines").first()).toContainText("source('raw");
      // Level two starts from a known text: the caret's place after accepting a suggestion depends on
      // the auto-closed quote and timing, which made this step flaky on a busy machine.
      await clearEditor(page);
      await putText(page, "select * from {{ source('raw', '");
      await suggestionsFor(page, rows, "orders");
      await expect(rows.filter({ hasText: "customers" })).toHaveCount(1);
      await page.screenshot({ path: `${SHOTS}/autocomplete-source-light-1440.png` });
    });

    test("macros: the project's own first, with its arguments", async ({ page }) => {
      const rows = await emptyEditor(page);
      await page.keyboard.insertText("select {{ cents");
      await page.keyboard.press("Control+Space");
      await expect(rows.first()).toContainText("cents_to_dollars");
      await expect(rows.nth(1)).toContainText("cents_builtin");
      await page.screenshot({ path: `${SHOTS}/autocomplete-macro-light-1440.png` });
    });

    test("columns of the node the file refs", async ({ page }) => {
      const rows = await emptyEditor(page);
      await page.keyboard.insertText("select order_tot from {{ ref('orders') }}");
      await page.keyboard.press("Home");
      for (let i = 0; i < 2; i++) await page.keyboard.press("Control+ArrowRight");
      await page.keyboard.press("Control+Space");
      await expect(rows.filter({ hasText: "order_total" })).toHaveCount(1);
      await page.screenshot({ path: `${SHOTS}/autocomplete-columns-light-1440.png` });
    });
  });

  test("F12 on a ref opens its file; a node with no file says so", async ({ page }) => {
    const server = new FakeDbtServer();
    await page.setViewportSize({ width: 1440, height: 900 });
    await mockApi(page, server);
    await openStudio(page, "light");
    await openPath(page.getByRole("tree", { name: "Project files" }), ["models", "marts", "orders.sql"]);
    const editor = page.locator(".monaco-editor").first();
    await expect(editor).toBeVisible();
    await expect.poll(() => server.calls.some((c) => c.path.endsWith("/session/manifest/index"))).toBe(true);
    await clearEditor(page);
    await page.keyboard.insertText("select * from {{ ref('stg_orders') }}");
    await page.keyboard.press("ArrowLeft"); // before the closing brace
    for (let i = 0; i < 5; i++) await page.keyboard.press("ArrowLeft"); // inside the name
    await page.keyboard.press("F12");
    await expect(page.getByRole("tab", { name: /stg_orders\.sql/ })).toHaveAttribute("aria-selected", "true");

    // A source whose node has no path: a light message, not an error.
    await clearEditor(page);
    await page.keyboard.insertText("select * from {{ source('raw', 'customers') }}");
    for (let i = 0; i < 8; i++) await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("F12");
    await expect(page.getByText("has no file in this repository to open")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/go-to-definition-no-file-light-1440.png` });
  });

  test("a seed opens as a table and a markdown file as a preview", async ({ page }) => {
    const server = new FakeDbtServer();
    await page.setViewportSize({ width: 1440, height: 900 });
    await mockApi(page, server);
    await openStudio(page, "light");
    const tree = page.getByRole("tree", { name: "Project files" });
    await openPath(tree, ["seeds", "countries.csv"]);
    const table = page.getByRole("table", { name: "CSV preview" });
    await expect(table.getByText("Vietnam")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/csv-preview-light-1440.png` });
    await page.getByRole("tab", { name: "Source" }).click();
    await expect(page.locator(".monaco-editor").first()).toBeVisible();

    await tree.getByText("README.md", { exact: true }).click();
    await page.getByRole("tab", { name: "Preview" }).click();
    await expect(page.getByTestId("dbt-md-preview").getByRole("heading", { name: "Shop" })).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/markdown-preview-light-1440.png` });
    await page.getByRole("tab", { name: "Source" }).click();
    await expect(page.locator(".monaco-editor").first()).toBeVisible();
  });

  test.describe("lint and format", () => {
    const DIRTY = "select id,  ";

    /** Open stg_customers with `lintMode`, and put a line with a lower-case keyword and trailing spaces in it. */
    async function dirtyEditor(page: Page, lintMode: "ok" | "501" | "409" | "400" = "ok") {
      const server = new FakeDbtServer({ lintMode });
      await page.setViewportSize({ width: 1440, height: 900 });
      await mockApi(page, server);
      await openStudio(page, "light");
      await openPath(page.getByRole("tree", { name: "Project files" }), ["models", "staging", "stg_customers.sql"]);
      await expect(page.locator(".monaco-editor").first()).toBeVisible();
      await clearEditor(page);
      await page.keyboard.insertText(`${DIRTY}\nname from t`);
      await expect(page.getByLabel("Unsaved changes")).toBeVisible();
      return server;
    }
    const lines = (page: Page) => page.locator(".monaco-editor .view-lines").first();

    test("Format replaces the text, undo brings it back, nothing is saved", async ({ page }) => {
      const server = await dirtyEditor(page);
      await page.getByRole("button", { name: /^Format/ }).click();
      await expect(lines(page)).toContainText("SELECT id,");
      await expect(lines(page)).toContainText("name FROM t");
      await page.screenshot({ path: `${SHOTS}/format-light-1440.png` });
      expect(server.calls.some((c) => c.method === "PUT")).toBe(false);
      await expect(page.getByLabel("Unsaved changes")).toBeVisible();
      await page.locator(".monaco-editor").first().click();
      await page.keyboard.press("Control+z");
      await expect(lines(page)).toContainText("select id,");
    });

    test("Shift-Alt-F formats", async ({ page }) => {
      await dirtyEditor(page);
      // The key is ignored until the session is ready; the button is enabled by the same state.
      await expect(page.getByRole("button", { name: /^Format/ })).toBeEnabled();
      // The editor's key takes up the typed text after the paint that shows it: pressed earlier, it formats the old text.
      await settled(page);
      await page.keyboard.press("Shift+Alt+f");
      await expect(lines(page)).toContainText("SELECT id,");
    });

    test("Lint marks the lines and fills Problems; a row jumps to its place", async ({ page }) => {
      await dirtyEditor(page);
      await page.getByRole("button", { name: /^Lint$/ }).click();
      const list = page.getByRole("list", { name: "Problems" });
      await expect(list.getByRole("button")).toHaveCount(3);
      await expect(page.getByRole("tab", { name: /Problems/ })).toContainText("3");
      await expect(page.locator(".monaco-editor .squiggly-warning").first()).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/lint-problems-light-1440.png` });
      await list.getByRole("button").nth(2).click();
      // The caret is now at 2:8, just before "from": typing lands there.
      await page.keyboard.insertText("X");
      await expect(lines(page)).toContainText("name Xfrom t");
    });

    test("Fix applies the fixed text", async ({ page }) => {
      await dirtyEditor(page);
      await page.getByRole("button", { name: /^Fix/ }).click();
      await expect(lines(page)).toContainText("SELECT id,");
      await expect(page.getByText("Fixes applied. Choose Lint to see what is left.")).toBeVisible();
    });

    test("501, 409 and 400 each say what happened", async ({ page }) => {
      await dirtyEditor(page, "501");
      await page.getByRole("button", { name: /^Lint$/ }).click();
      await expect(page.getByRole("alert").filter({ hasText: "Lint is not supported on this server yet." })).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/lint-not-supported-light-1440.png` });
    });

    test("409 session_busy and 400 are explained", async ({ page }) => {
      const server = await dirtyEditor(page, "409");
      await page.getByRole("button", { name: /^Format/ }).click();
      await expect(page.getByText(/busy with another command/)).toBeVisible();
      server.lintMode = "400";
      await page.getByRole("button", { name: /^Lint$/ }).click();
      await expect(page.getByRole("alert").filter({ hasText: "Line 2: the SQL could not be parsed" })).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/lint-error-400-light-1440.png` });
    });
  });

  test("project settings: git secret picker and the 403 explanation", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: ["dbt:read", "dbt:manage", "dbt:develop", "secret:use"] });
    await page.setViewportSize({ width: 1440, height: 900 });
    await mockApi(page, server);
    await page.addInitScript(() => localStorage.setItem("egret-theme", "light"));
    await page.goto(`/explore/${WS}/dbt/${PROJECT}/settings`);
    await page.getByRole("combobox", { name: "Git secret" }).click();
    await expect(page.getByRole("option", { name: /github-pat · token/ })).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/git-secret-picker-light.png` });
    await page.getByRole("option", { name: /github-pat/ }).click();
    server.failNext.set("PATCH ", { status: 403, body: { error: "forbidden" } });
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByRole("alert").filter({ hasText: "secret:use" })).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/git-secret-403-light.png` });
  });

  // Screenshots for the docs go to PVC_SHOTS (default: next to the others), never into the repo.
  const PVC = process.env.PVC_SHOTS ?? SHOTS;
  for (const vp of [
    { name: "1440", width: 1440, height: 900 },
    { name: "768", width: 768, height: 1024 },
  ]) {
    for (const theme of ["light", "dark"] as const) {
      test(`delete project box warns about working copies, ${theme} at ${vp.name}`, async ({ page }) => {
        mkdirSync(PVC, { recursive: true });
        const server = new FakeDbtServer();
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await mockApi(page, server);
        await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
        await page.goto(`/explore/${WS}/dbt/${PROJECT}/settings`);
        await page.getByRole("button", { name: "Delete project" }).click();
        const dialog = page.getByRole("alertdialog");
        await expect(dialog.getByTestId("dbt-delete-warning")).toContainText("every user's working copy, including uncommitted changes and commits that were not pushed. This cannot be undone.");
        const confirm = dialog.getByRole("button", { name: "Delete project" });
        await expect(confirm).toBeDisabled();
        await dialog.getByRole("textbox").fill("shop");
        await expect(confirm).toBeEnabled();
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        expect(overflow).toBeLessThanOrEqual(0);
        await expect(dialog).toBeInViewport({ ratio: 1 });
        await page.screenshot({ path: `${PVC}/delete-project-${theme}-${vp.name}.png` });
        await confirm.click();
        await expect.poll(() => server.projectDeleted).toBe(true);
      });
    }
  }

  test.describe("at 768px", () => {
    async function open768(page: Page, theme: "light" | "dark") {
      await page.setViewportSize({ width: 768, height: 1024 });
      await mockApi(page, new FakeDbtServer());
      await openStudio(page, theme);
      await openPath(page.getByRole("tree", { name: "Project files" }), ["models", "marts", "orders.sql"]);
      await expect(page.locator(".monaco-editor").first()).toBeVisible();
    }

    for (const theme of ["light", "dark"] as const) {
      test(`file names and the dbt command are not cut off, ${theme}`, async ({ page }) => {
        await open768(page, theme);
        const tree = page.getByRole("tree", { name: "Project files" });
        const cut = await tree.locator("button span.truncate").evaluateAll((els) =>
          els.filter((e) => e.scrollWidth > e.clientWidth).map((e) => e.textContent));
        expect(cut, "file names cut off").toEqual([]);
        const input = page.getByLabel("dbt command");
        await input.fill("dbt build --select orders+ --target dev");
        expect(await input.evaluate((e: HTMLInputElement) => e.scrollWidth - e.clientWidth), "command cut off (1px is the caret)").toBeLessThanOrEqual(1);
        // It gets a row of its own, wide enough for a real command, instead of squeezing beside Build.
        expect((await input.boundingBox())!.width, "command box width").toBeGreaterThanOrEqual(320);
        await page.screenshot({ path: `${SHOTS}/narrow-layout-${theme}-768.png` });
      });

      test(`the Formatted toast leaves the status bar clear, ${theme}`, async ({ page }) => {
        await open768(page, theme);
        await page.locator(".monaco-editor").first().click();
        await page.keyboard.type("x");
        await expect(page.getByLabel("Unsaved changes")).toBeVisible();
        await page.getByRole("button", { name: /^Format$/ }).click();
        const toast = page.locator("[data-sonner-toast]").filter({ hasText: "Formatted" });
        await expect(toast).toBeVisible();
        // Measured once sonner has finished sliding it in, not after a fixed time.
        await expect(toast).toHaveAttribute("data-mounted", "true");
        await toast.evaluate((el) => Promise.all(el.getAnimations().map((a) => a.finished)));
        const t = (await toast.boundingBox())!;
        const b = (await page.getByTestId("dbt-status-bar").boundingBox())!;
        expect(t.y + t.height, "toast bottom above the status bar").toBeLessThanOrEqual(b.y);
        await page.screenshot({ path: `${SHOTS}/toast-${theme}-768.png` });
      });
    }
  });
  // P3 5a/5b: Environments and Jobs tabs. Screenshots for the docs, light and dark, at both widths.
  for (const vp of [
    { name: "1440", width: 1440, height: 900 },
    { name: "768", width: 768, height: 1024 },
  ]) {
    for (const theme of ["light", "dark"] as const) {
      test(`environments and jobs tabs, ${theme} at ${vp.name}`, async ({ page }) => {
        const server = new FakeDbtServer({
          permissions: ["dbt:read", "dbt:environment:read", "dbt:environment:manage", "dbt:environment:set_run_as", "dbt:job:read", "dbt:job:manage"],
        });
        const stamp = "2026-12-01T00:00:00Z";
        server.environments.push(
          { id: "env1", project_id: PROJECT, name: "prod", kind: "deployment", deployment_type: "production", git_ref: null, target_catalog: "analytics", target_schema: "marts", dbt_version: "1.9.4", env_vars: { REGION: "eu" }, run_as: { principal: "svc_dbt_acme_prod" }, job_count: 0, state: null, created_by: "u1", created_at: stamp, updated_at: stamp },
          { id: "env2", project_id: PROJECT, name: "stage", kind: "deployment", deployment_type: "staging", git_ref: "release", target_catalog: "analytics", target_schema: "stage", dbt_version: "1.9.4", env_vars: {}, run_as: { principal: "svc_dbt_acme_stage" }, job_count: 0, state: { run_id: "r1", at: stamp }, created_by: "u1", created_at: stamp, updated_at: stamp },
        );
        server.jobs.push(
          { id: "job1", project_id: PROJECT, environment_id: "env1", name: "nightly", enabled: true, steps: ["build"], generate_docs: true, defer_to: null, timeout_s: 3600, schedule: { cron: "0 6 * * *", timezone: "UTC" }, api_trigger: false, on_overlap: "skip", notifications: {}, last_run: null, next_run_at: null, created_by: "u1", created_at: stamp, updated_at: stamp },
          { id: "job2", project_id: PROJECT, environment_id: "env2", name: "adhoc", enabled: false, steps: ["run", "test"], generate_docs: false, defer_to: null, timeout_s: 1800, schedule: null, api_trigger: true, on_overlap: "queue", notifications: {}, last_run: null, next_run_at: null, created_by: "u1", created_at: stamp, updated_at: stamp },
        );
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await mockApi(page, server);
        await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
        await page.goto(`/explore/${WS}/dbt/${PROJECT}?tab=environments`);
        await expect(page.getByText("analytics.marts").locator("visible=true")).toBeVisible();
        await page.screenshot({ path: `${PVC}/p3-environments-${theme}-${vp.name}.png` });
        await page.getByRole("button", { name: "Edit prod" }).click();
        await expect(page.getByRole("textbox", { name: "Run as" })).toBeVisible();
        await page.screenshot({ path: `${PVC}/p3-environment-form-${theme}-${vp.name}.png` });
        await page.keyboard.press("Escape");
        await page.getByRole("tab", { name: "Jobs" }).click();
        await expect(page.getByText("nightly")).toBeVisible();
        await page.screenshot({ path: `${PVC}/p3-jobs-${theme}-${vp.name}.png` });
        await page.getByRole("button", { name: "Edit nightly" }).click();
        await expect(page.getByText("Next runs:")).toBeVisible();
        await page.screenshot({ path: `${PVC}/p3-job-form-${theme}-${vp.name}.png` });
      });
    }
  }
  // #1007: create and delete a git credential from the project form. Screenshots for the docs.
  for (const vp of [
    { name: "1440", width: 1440, height: 900 },
    { name: "768", width: 768, height: 1024 },
  ]) {
    for (const theme of ["light", "dark"] as const) {
      test(`add and delete a git secret, ${theme} at ${vp.name}`, async ({ page }) => {
        const server = new FakeDbtServer();
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await mockApi(page, server, ["secret:read"]);
        await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
        await page.goto(`/explore/${WS}/dbt/${PROJECT}/settings`);
        await page.getByRole("button", { name: "Add git secret" }).click();
        const dlg = page.getByRole("dialog");
        await dlg.getByLabel("Name", { exact: true }).fill("gitlab-pat");
        await dlg.getByLabel("Username").fill("ci-bot");
        await dlg.getByLabel("Personal access token").fill("glpat-not-a-real-token");
        await page.screenshot({ path: `${SHOTS}/git-secret-add-${theme}-${vp.name}.png` });
        await dlg.getByRole("button", { name: "Create" }).click();
        await expect(page.getByRole("combobox", { name: "Git secret" })).toContainText("gitlab-pat");
        await expect(page.getByText("glpat-not-a-real-token")).toHaveCount(0);
        await page.screenshot({ path: `${SHOTS}/git-secret-added-${theme}-${vp.name}.png` });
        await page.getByRole("button", { name: "Delete gitlab-pat" }).click();
        await page.getByRole("alertdialog").getByRole("textbox").fill("gitlab-pat");
        await page.getByRole("alertdialog").getByRole("button", { name: "Delete" }).click();
        await expect(page.getByRole("combobox", { name: "Git secret" })).toContainText("None");
      });
    }
  }

  // P3 6a: Runs tab and run page. Screenshots for the docs (mock data, not a real backend).
  for (const vp of [
    { name: "1440", width: 1440, height: 900 },
    { name: "768", width: 768, height: 1024 },
  ]) {
    for (const theme of ["light", "dark"] as const) {
      test(`runs tab and run page, ${theme} at ${vp.name}`, async ({ page }) => {
        const server = new FakeDbtServer({
          permissions: ["dbt:read", "dbt:environment:read", "dbt:job:read", "dbt:job:run", "dbt:run:read"],
        });
        const stamp = "2026-12-01T00:00:00Z";
        server.environments.push(
          { id: "env1", project_id: PROJECT, name: "prod", kind: "deployment", deployment_type: "production", git_ref: null, target_catalog: "analytics", target_schema: "marts", dbt_version: "1.9.4", env_vars: {}, run_as: { principal: "svc_dbt_acme_prod" }, job_count: 1, state: null, created_by: "u1", created_at: stamp, updated_at: stamp },
        );
        server.jobs.push(
          { id: "job1", project_id: PROJECT, environment_id: "env1", name: "nightly", enabled: true, steps: ["build", "test"], generate_docs: true, defer_to: null, timeout_s: 3600, schedule: { cron: "0 6 * * *", timezone: "UTC" }, api_trigger: false, on_overlap: "skip", notifications: {}, last_run: null, next_run_at: null, created_by: "u1", created_at: stamp, updated_at: stamp },
        );
        const base = { job_id: "job1", environment_id: "env1", git_sha: "0123456789abcdef0123456789abcdef01234567", queued_at: "2026-12-06T07:00:00Z", error: null, overlap_skipped: false, artifacts: [] };
        server.runs.push(
          { ...base, id: "run00003", status: "running", triggered_by: { kind: "user", user: "alice@example.com" }, started_at: "2026-12-06T09:00:05Z", finished_at: null, steps: [{ index: 0, command: "dbt build", status: "running", invocation_id: null }, { index: 1, command: "dbt test", status: "pending", invocation_id: null }] },
          { ...base, id: "run00002", status: "error", triggered_by: { kind: "schedule", user: null }, started_at: "2026-12-06T07:00:05Z", finished_at: "2026-12-06T07:03:10Z", steps: [{ index: 0, command: "dbt build", status: "error", invocation_id: null }, { index: 1, command: "dbt test", status: "cancelled", invocation_id: null }], artifacts: [{ name: "run_results.json", size: 2048 }] },
          { ...base, id: "run00001", status: "success", triggered_by: { kind: "schedule", user: null }, started_at: "2026-12-05T07:00:05Z", finished_at: "2026-12-05T07:02:00Z", steps: [{ index: 0, command: "dbt build", status: "success", invocation_id: null }], artifacts: [{ name: "manifest.json", size: 481280 }] },
        );
        server.runLogs.set("run00002/0", ["Running with dbt=1.9.4", "1 of 3 OK created model marts.orders", "2 of 3 FAIL not_null_orders_id", "Done. PASS=1 WARN=0 ERROR=1"]);
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await mockApi(page, server);
        await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
        await page.goto(`/explore/${WS}/dbt/${PROJECT}?tab=runs`);
        await expect(page.getByRole("row")).toHaveCount(4);
        await page.screenshot({ path: `${PVC}/p3-runs-${theme}-${vp.name}.png` });
        await page.getByRole("link", { name: "Open run run00002" }).click();
        await expect(page.getByText("FAIL not_null_orders_id")).toBeVisible();
        await page.screenshot({ path: `${PVC}/p3-run-${theme}-${vp.name}.png` });
      });
    }
  }

  // P3 FE 7: the Defer to menu in the Studio toolbar. Screenshots for the docs (mock data, not a real backend).
  for (const vp of [
    { name: "1440", width: 1440, height: 900 },
    { name: "768", width: 768, height: 1024 },
  ]) {
    for (const theme of ["light", "dark"] as const) {
      test(`defer to production in the toolbar, ${theme} at ${vp.name}`, async ({ page }) => {
        const server = new FakeDbtServer({ permissions: ["dbt:read", "dbt:manage", "dbt:develop", "dbt:environment:read"] });
        const stamp = "2026-12-01T00:00:00Z";
        server.environments.push(
          { id: "env1", project_id: PROJECT, name: "prod", kind: "deployment", deployment_type: "production", git_ref: null, target_catalog: "analytics", target_schema: "marts", dbt_version: "1.9.4", env_vars: {}, run_as: null, job_count: 1, state: { run_id: "run00001abcdef", at: stamp }, created_by: "u1", created_at: stamp, updated_at: stamp },
        );
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await mockApi(page, server);
        await openStudio(page, theme);
        const defer = page.getByRole("button", { name: "Defer to" });
        await expect(defer).toBeEnabled({ timeout: 20_000 });
        await expect(defer).toContainText("Defer to: none");
        await defer.click();
        await expect(page.getByRole("menuitemradio", { name: "prod (production)" })).toBeVisible();
        await page.screenshot({ path: `${PVC}/p3-defer-menu-${theme}-${vp.name}.png` });
        await page.getByRole("menuitemradio", { name: "prod (production)" }).click();
        await expect(defer).toContainText("Defer to: prod");
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        expect(overflow).toBeLessThanOrEqual(0);
        await page.screenshot({ path: `${PVC}/p3-defer-on-${theme}-${vp.name}.png` });
      });
    }
  }

  // UX gaps: run history, docs and results viewers, push failure, sub-path new file, build dirs, failed session.
  const UXG = process.env.UXGAPS_SHOTS ?? SHOTS;
  mkdirSync(UXG, { recursive: true });
  const aRun = (id: string, over: Record<string, unknown> = {}) => ({
    id, job_id: "job1", environment_id: "env1", status: "success",
    git_sha: "0123456789abcdef0123456789abcdef01234567",
    triggered_by: { kind: "user", user: "u1" },
    queued_at: "2026-12-06T07:00:00Z", started_at: "2026-12-06T07:00:05Z", finished_at: "2026-12-06T07:03:10Z",
    error: null, overlap_skipped: false,
    steps: [{ index: 0, command: "dbt build", status: "success", invocation_id: null }],
    artifacts: [{ name: "manifest.json", size: 900 }, { name: "catalog.json", size: 400 }, { name: "run_results.json", size: 2048 }],
    ...over,
  });
  const DEPLOY_PERMS = { permissions: ["dbt:read", "dbt:manage", "dbt:environment:read", "dbt:environment:write", "dbt:job:read", "dbt:job:manage", "dbt:job:write", "dbt:job:run", "dbt:run:read"] };
  const seedDeploy = (server: FakeDbtServer) => {
    const stamp = "2026-12-01T00:00:00Z";
    server.environments.push(
      { id: "env1", project_id: PROJECT, name: "prod", kind: "deployment", deployment_type: "production", git_ref: null, target_catalog: "analytics", target_schema: "marts", dbt_version: "1.9.4", env_vars: {}, run_as: { principal: "svc_dbt_acme_prod" }, job_count: 1, state: null, created_by: "u1", created_at: stamp, updated_at: stamp },
    );
    server.jobs.push(
      { id: "job1", project_id: PROJECT, environment_id: "env1", name: "nightly", enabled: true, steps: ["build", "test"], generate_docs: true, defer_to: null, timeout_s: 3600, schedule: { cron: "0 6 * * *", timezone: "UTC" }, api_trigger: false, on_overlap: "skip", notifications: {}, last_run: null, next_run_at: null, created_by: "u1", created_at: stamp, updated_at: stamp },
    );
    server.runs.push(aRun("run00001"), aRun("run00002", { status: "failed", error: "1 test failed", triggered_by: { kind: "schedule", user: null } }));
    server.artifactBodies = {
      "manifest.json": {
        nodes: { "model.shop.orders": { resource_type: "model", name: "orders", package_name: "shop", description: "One row per order", original_file_path: "models/orders.sql", schema: "analytics", config: { materialized: "table" }, tags: [], depends_on: { nodes: [] }, columns: { id: { description: "Order id" } } } },
        sources: {},
      },
      "catalog.json": { nodes: { "model.shop.orders": { columns: { id: { type: "BIGINT", index: 1 } } } }, sources: {} },
      "run_results.json": { elapsed_time: 4.2, results: [
        { unique_id: "model.shop.orders", status: "success", execution_time: 1.5, message: "OK" },
        { unique_id: "test.shop.not_null_orders_id", status: "fail", execution_time: 0.2, message: "Got 3 results" },
      ] },
    };
  };
  for (const vp of [
    { name: "1440", width: 1440, height: 900, theme: "light" as const },
    { name: "768", width: 768, height: 1024, theme: "dark" as const },
  ]) {
    const tag = `${vp.theme}-${vp.name}`;
    const setup = async (page: Page, server: FakeDbtServer) => {
      await page.setViewportSize({ width: vp.width, height: vp.height });
      await mockApi(page, server);
      await page.addInitScript((t) => localStorage.setItem("egret-theme", t), vp.theme);
    };

    test(`run history, docs and results screens, ${tag}`, async ({ page }) => {
      const server = new FakeDbtServer(DEPLOY_PERMS);
      seedDeploy(server);
      await setup(page, server);
      await page.goto(`/explore/${WS}/dbt/${PROJECT}?tab=runs`);
      await expect(page.getByText("run00001").first()).toBeVisible();
      await page.screenshot({ path: `${UXG}/run-history-${tag}.png` });
      await page.goto(`/explore/${WS}/dbt/${PROJECT}/runs/run00001/results`);
      await expect(page.getByText("Got 3 results")).toBeVisible();
      await page.screenshot({ path: `${UXG}/run-results-${tag}.png` });
      await page.goto(`/explore/${WS}/dbt/${PROJECT}/runs/run00001/docs`);
      await expect(page.getByRole("heading", { name: "orders" })).toBeVisible();
      await page.screenshot({ path: `${UXG}/run-docs-${tag}.png` });
    });

    test(`job form with email notifications, ${tag}`, async ({ page }) => {
      const server = new FakeDbtServer(DEPLOY_PERMS);
      seedDeploy(server);
      await setup(page, server);
      await page.goto(`/explore/${WS}/dbt/${PROJECT}?tab=jobs`);
      await page.getByRole("button", { name: "Edit nightly" }).click();
      await page.getByLabel("When a run fails").fill("ana@example.com");
      await page.screenshot({ path: `${UXG}/job-notifications-${tag}.png` });
    });

    test(`commit and sync when the push fails, ${tag}`, async ({ page }) => {
      const server = new FakeDbtServer({ branch: "feat/x", pushError: "fatal: could not read Username for 'https://github.com': terminal prompts disabled" });
      await setup(page, server);
      await page.goto(`/explore/${WS}/dbt/${PROJECT}/studio`);
      await expect(page.getByTestId("dbt-studio")).toBeVisible();
      await page.getByRole("tree", { name: "Project files" }).getByText("README.md", { exact: true }).click();
      await expect(page.locator(".monaco-editor").first().getByText("A sample dbt project.")).toBeVisible();
      await page.locator(".monaco-editor").first().click();
      await page.keyboard.type("x");
      await expect(page.getByLabel("Unsaved changes")).toBeVisible();
      await page.keyboard.press("ControlOrMeta+s");
      await expect(page.getByLabel("Unsaved changes")).toHaveCount(0);
      await page.getByRole("region", { name: "Git" }).getByRole("button", { name: "Commit and sync" }).click();
      await page.getByLabel("Commit message").fill("update readme");
      await page.getByRole("dialog").getByRole("button", { name: "Commit and sync" }).click();
      await expect(page.getByRole("link", { name: /attach a git credential/i })).toBeVisible();
      await expect(page.getByText(/Commits 0 changed/)).toHaveCount(0);
      await page.screenshot({ path: `${UXG}/push-failed-${tag}.png` });
    });

    test(`new file at a sub-path and hidden target/logs, ${tag}`, async ({ page }) => {
      const server = new FakeDbtServer({ extraFiles: { "target/manifest.json": "{}", "logs/dbt.log": "x" } });
      await setup(page, server);
      await page.goto(`/explore/${WS}/dbt/${PROJECT}/studio`);
      const tree = page.getByRole("tree", { name: "Project files" });
      await expect(tree.getByText("models", { exact: true })).toBeVisible();
      await expect(tree.getByText("target", { exact: true })).toHaveCount(0);
      await page.getByRole("button", { name: "New file" }).click();
      await page.getByLabel("Name").fill("models/staging/x.sql");
      await expect(page.getByRole("dialog").getByRole("button", { name: "Create" })).toBeEnabled();
      await page.screenshot({ path: `${UXG}/new-file-subpath-${tag}.png` });
      await page.getByRole("dialog").getByRole("button", { name: "Create" }).click();
      await page.getByRole("button", { name: "Show target and logs" }).click();
      await expect(tree.getByText("target", { exact: true })).toBeVisible();
      await page.screenshot({ path: `${UXG}/build-dirs-shown-${tag}.png` });
    });

    test(`a failed session shows the backend error, ${tag}`, async ({ page }) => {
      // Every read of the session says `failed`: the browser reads it more than once.
      const server = new FakeDbtServer({ sessionStates: Array(100).fill("failed"), sessionError: "clone failed:\nfatal: repository 'https://example.com/x.git/' not found" });
      await setup(page, server);
      await page.goto(`/explore/${WS}/dbt/${PROJECT}/studio`);
      await expect(page.getByTestId("dbt-session-failed-detail")).toContainText("not found", { timeout: 20_000 });
      await page.screenshot({ path: `${UXG}/session-failed-detail-${tag}.png` });
    });
  }
});
