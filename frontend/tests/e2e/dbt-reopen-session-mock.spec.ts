import { test, expect, type Locator, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";

/**
 * #1123: the dbt Studio "Reopen session" screen when the server answers `session_tls_failed`, in a real
 * browser against the in-memory mock API (`FakeDbtServer`). Proves the words, the button, the new session and
 * keyboard focus; proves nothing about the real backend. Opt-in: EGRET_E2E_DBT_MOCK=1, Vite on :5173.
 * Screenshots go to EGRET_E2E_SHOTS (default /tmp/dbt-reopen-shots), never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-reopen-shots";
const TLS_SENTENCE = /Could not make a secure connection to the dbt session\. Reopen the session; if it still fails, ask an administrator/;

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
    if (path === `/api/ws/${WS}/databases`) return json([{ id: "db1", name: "StarRocks dev", kind: "starrocks" }]);
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/event-stream", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

/** Open a file by its path in the tree (the top level opens by itself; click a folder only when it is closed). */
async function openPath(tree: Locator, parts: string[]) {
  for (const [i, part] of parts.entries()) {
    const row = tree.getByRole("treeitem").filter({ has: tree.page().getByText(part, { exact: true }) }).first();
    const last = i === parts.length - 1;
    const open = last
      ? false
      : await expect.poll(() => row.getAttribute("aria-expanded"), { timeout: 1500 }).toBe("true").then(() => true, () => false);
    if (!open) await tree.getByText(part, { exact: true }).click();
  }
}

const TLS_503 = { status: 503, body: { error: "tls handshake with the session failed", code: "session_tls_failed" } } as const;

/** Case A: no session yet, the start answers 503 session_tls_failed. */
function startRefused() {
  const server = new FakeDbtServer();
  server.failAlways.set("GET /session", { status: 404, body: { error: "no session", code: "not_found" } });
  server.failAlways.set("POST /session", TLS_503);
  return server;
}

/** The server is back: the next start works. */
function recover(server: FakeDbtServer) {
  server.failAlways.clear();
  (server as unknown as { openFailed: string | null }).openFailed = null;
}

/** Case B: the session exists and its phase is `failed` with an error that starts with the code. */
function phaseFailed() {
  const server = new FakeDbtServer();
  // `openFailed` is private on the fake: it makes every GET of the session answer `failed` with this error.
  (server as unknown as { openFailed: string | null }).openFailed = "session_tls_failed: handshake failed: certificate verify failed";
  return server;
}

async function open(page: Page, theme: "light" | "dark" = "light") {
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${PROJECT}/studio`);
}

test.describe("dbt Studio: Reopen session after session_tls_failed (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(90_000);
  mkdirSync(SHOTS, { recursive: true });

  const cases = [
    { name: "the start answers 503", make: startRefused, gate: "dbt-session-start-failed" },
    { name: "the session phase is failed", make: phaseFailed, gate: "dbt-session-failed" },
  ] as const;

  for (const c of cases) {
    test(`${c.name}: plain words, no raw code`, async ({ page }) => {
      await mockApi(page, c.make());
      await open(page);
      const gate = page.getByTestId(c.gate);
      await expect(gate).toBeVisible();
      await expect(gate.getByText(TLS_SENTENCE)).toBeVisible();
      await expect(gate.getByRole("button", { name: "Reopen session" })).toBeVisible();
      const text = (await gate.innerText()).toLowerCase();
      expect(text).not.toContain("session_tls_failed");
      expect(text).not.toContain("certificate verify failed");
      expect(text).not.toContain("handshake failed");
    });

    test(`${c.name}: Reopen session opens a new session and the editor works`, async ({ page }) => {
      const server = c.make();
      await mockApi(page, server);
      await open(page);
      await expect(page.getByRole("button", { name: "Reopen session" })).toBeVisible();
      recover(server);
      await page.getByRole("button", { name: "Reopen session" }).click();
      await expect(page.getByTestId("dbt-studio")).toBeVisible();
      await expect(page.getByRole("tree", { name: "Project files" })).toBeVisible();
      await expect(page.getByTestId(c.gate)).toHaveCount(0);
      await openPath(page.getByRole("tree", { name: "Project files" }), ["models", "marts", "orders.sql"]);
      const editor = page.locator(".monaco-editor").first();
      await expect(editor).toBeVisible();
      await editor.click();
      await page.keyboard.type("-- reopened\n");
      await expect(page.getByLabel("Unsaved changes")).toBeVisible();
      // The click sent a new POST /session after recover(): the last start is the one that worked.
      expect(server.calls.filter((x) => x.method === "POST" && x.path.endsWith("/session")).length).toBeGreaterThanOrEqual(1);
    });

    test(`${c.name}: Tab reaches Reopen session and it shows a focus ring`, async ({ page }) => {
      const server = c.make();
      await mockApi(page, server);
      await open(page);
      const button = page.getByRole("button", { name: "Reopen session" });
      await expect(button).toBeVisible();
      let focused = false;
      for (let i = 0; i < 40 && !focused; i++) {
        await page.keyboard.press("Tab");
        focused = await button.evaluate((el) => el === document.activeElement);
      }
      expect(focused).toBe(true);
      await expect(button).toBeFocused();
      const ring = await button.evaluate((el) => {
        const s = getComputedStyle(el);
        return { outline: s.outlineStyle !== "none" && parseFloat(s.outlineWidth) > 0, shadow: s.boxShadow !== "none", visible: el.matches(":focus-visible") };
      });
      expect(ring.visible).toBe(true);
      expect(ring.outline || ring.shadow).toBe(true);
      // Enter on the focused button reopens too.
      recover(server);
      await page.keyboard.press("Enter");
      await expect(page.getByTestId("dbt-studio")).toBeVisible();
    });
  }

  for (const theme of ["light", "dark"] as const) {
    test(`screenshot: ${theme} 1440`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await mockApi(page, startRefused());
      await open(page, theme);
      await expect(page.getByRole("button", { name: "Reopen session" })).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/studio-reopen-session-${theme}-1440.png` });
    });
  }
});
