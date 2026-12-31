import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { assertNoAxeViolations } from "./axe";

/**
 * The pull request page in a real browser against the IN-MEMORY MOCK of the API: layout at 390 px and in the dark,
 * keyboard, old tab links and comments. It proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-pull-request-shots";
const PERMS = ["dbt:read", "dbt:cr:read", "dbt:cr:create", "dbt:review", "dbt:merge"];

async function open(
  page: Page,
  path: string,
  { theme = "light", width = 1440, tweak }: { theme?: string; width?: number; tweak?: (s: FakeDbtServer) => void } = {},
) {
  const server = new FakeDbtServer({ permissions: PERMS });
  server.seedChangeRequests();
  server.seedReviewGate();
  server.crCommits.set(13, [
    { sha: "a".repeat(40), message_first_line: "feat: revenue by region", author_name: "Minh Pham", author_login: "minh", committed_at: "2026-12-07T09:00:00Z" },
  ]);
  server.addCrEvent(13, {
    id: "cm-long",
    kind: "comment",
    actor: { id: "u2", display_name: "Minh Pham" },
    comment: { body_md: `A long line without a break: ${"analytics.marts.revenue_by_region_".repeat(5)}`, edited_at: null, deleted: false, can_edit: false, can_delete: false },
  });
  tweak?.(server);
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
  await page.setViewportSize({ width, height: 844 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${path}`);
  return server;
}

const noSideScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);
const tab = (page: Page, name: string) => page.getByRole("tab", { name });

test.describe("pull request page on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(90_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const [theme, width] of [["light", 1440], ["dark", 1440], ["light", 390], ["dark", 390]] as const) {
    test(`Conversation, Commits and Files changed fit, ${theme} ${width}`, async ({ page }) => {
      await open(page, "changes/p1/13", { theme, width });
      const check = async (name: string) => {
        expect(await noSideScroll(page), `${name} scrolls sideways`).toBe(true);
        await page.waitForTimeout(300);
        await assertNoAxeViolations(page, `${name} ${theme} ${width}`, "main");
        await page.screenshot({ path: `${SHOTS}/${name}-${theme}-${width}.png`, fullPage: true });
      };
      await expect(page.getByTestId("cr-timeline")).toContainText("A long line");
      await expect(page.getByTestId("gate-bar")).toBeVisible();
      await check("conversation");
      await tab(page, "Commits").click();
      await expect(page.getByRole("list", { name: "Commits" })).toContainText("feat: revenue by region");
      await check("commits");
      await tab(page, "Files changed").click();
      await page.getByRole("button", { name: "Review changes" }).click();
      await expect(page.getByTestId("review-form")).toBeVisible();
      await check("files-changed");
    });
  }

  for (const [theme, width] of [["light", 1440], ["dark", 1440], ["light", 360], ["dark", 360]] as const) {
    test(`the head says where a merged change is running, ${theme} ${width}`, async ({ page }) => {
      const long = "feature/book-refunds-on-the-day-of-the-order-instead-of-the-day-they-are-paid";
      for (const [name, over, text] of [
        ["production", { delivery: "production" }, "Live in production"],
        ["staging", { delivery: "staging" }, "In staging"],
        ["reverted", { delivery: "reverted", reverted_by: 55 }, "Reverted by #55"],
      ] as const) {
        await page.unrouteAll();
        await open(page, "changes/p1/10", {
          theme,
          width,
          tweak: (s) => Object.assign(s.changeRequests.find((c) => c.number === 10)!, over, { head_branch: long }),
        });
        const line = page.getByTestId("cr-delivery");
        await expect(line).toHaveText(text);
        expect(await noSideScroll(page), `${name} scrolls sideways`).toBe(true);
        await page.waitForTimeout(300);
        await assertNoAxeViolations(page, `head ${name} ${theme} ${width}`, "main");
        await page.locator("main header").screenshot({ path: `${SHOTS}/head-${name}-${theme}-${width}.png` });
      }
      await expect(page.getByTestId("cr-delivery").getByRole("link", { name: "#55" })).toHaveAttribute(
        "href",
        "/pipelines/acme/changes/p1/55",
      );
    });
  }

  test("the merge line takes the keyboard to the merge box, and a comment is sent without the mouse", async ({ page }) => {
    const server = await open(page, "changes/p1/13", { width: 390 });
    const line = page.getByTestId("merge-line");
    await line.focus();
    await page.keyboard.press("Enter");
    await expect(page.locator("#merge-box")).toBeFocused();
    await expect(page.getByTestId("gate-bar")).toBeInViewport();

    await page.getByRole("textbox", { name: "Comment" }).fill("Looks right to me.");
    await page.keyboard.press("Control+Enter");
    await expect(page.getByTestId("cr-timeline")).toContainText("Looks right to me.");
    expect(server.calls.filter((r) => r.method === "POST" && r.path.endsWith("/comments"))).toHaveLength(1);
  });

  for (const [query, name] of [["?tab=overview", "Conversation"], ["?tab=reviews", "Conversation"], ["?tab=files", "Files changed"], ["?tab=checks", "Checks"], ["?tab=impact", "Impact"]] as const) {
    test(`the old link ${query} opens ${name}`, async ({ page }) => {
      await open(page, `changes/p1/13${query}`);
      await expect(tab(page, name)).toHaveAttribute("aria-selected", "true");
    });
  }
});
