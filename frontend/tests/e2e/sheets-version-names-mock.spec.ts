import { expect, test, type Page } from "@playwright/test";
import type { VersionSummary } from "../../src/api/generated/model";
import { FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * Version history shows author names, not ids: one, two and many names, a deleted person, a long
 * name, and nothing pushed sideways at 360 px. Opt-in: EGRET_E2E_SHEETS_VERSION_NAMES_MOCK=1
 * with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_VERSION_NAMES_MOCK === "1";

const LONG_A = "Alexandria Bartholomew-Cunningham the Third Assistant Manager";
const LONG_B = "Maximilian Featherstonehaugh-Worthington Operations Officer";
const LONG_C = "Bartholomew Alexanderson";

async function mockApi(page: Page, server: FakeSheetsServer) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([
        {
          id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z",
          features: ["sheets"], permissions: ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"],
        },
      ]);
    }
    if (path === `/api/ws/${WS}/members`) return json({ detail: "forbidden" }, 403);
    if (path === `/api/v1/ws/${WS}/sheets` && req.method() === "GET") {
      return json({ items: [] });
    }
    const reply = server.handle(req.method(), `${path}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({
      status: reply.status,
      contentType: "application/json",
      headers: reply.headers,
      body: reply.body === undefined ? undefined : JSON.stringify(reply.body),
    });
  });
}

function serverWithVersions(): FakeSheetsServer {
  const server = new FakeSheetsServer();
  const versions: VersionSummary[] = [
    {
      version: 5,
      author: "u-lan",
      authors: [
        { id: "u-lan", display_name: "Lan" },
        { id: "u-minh", display_name: "Minh" },
        { id: "u-an", display_name: "An" },
        { id: "u-binh", display_name: "Binh" },
      ],
      created_at: "2026-12-22T08:00:00Z",
      label: null,
    },
    {
      version: 4,
      author: "u-lan",
      authors: [
        { id: "u-lan", display_name: "Lan" },
        { id: "u-minh", display_name: "Minh" },
      ],
      created_at: "2026-12-21T08:00:00Z",
      label: null,
    },
    {
      version: 3,
      author: "u-lan",
      authors: [{ id: "u-lan", display_name: "Lan" }],
      created_at: "2026-12-20T08:00:00Z",
      label: null,
    },
    {
      version: 2,
      author: "u-gone",
      authors: [{ id: "u-gone", display_name: "Deleted user" }],
      created_at: "2026-12-19T08:00:00Z",
      label: null,
    },
    {
      version: 1,
      author: "u-long",
      authors: [
        { id: "u-long", display_name: LONG_A },
        { id: "u-long2", display_name: LONG_B },
        { id: "u-long3", display_name: LONG_C },
      ],
      created_at: "2026-12-18T08:00:00Z",
      label: null,
    },
  ];
  server.versions = versions;
  return server;
}

test.describe("Version history author names, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_VERSION_NAMES_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);

  test("names one, two, four and deleted authors at 360 px and keeps long names in the panel", async ({ browser }) => {
    const server = serverWithVersions();
    const context = await browser.newContext({ viewport: { width: 360, height: 800 } });
    const page = await context.newPage();
    await mockApi(page, server);
    await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
    await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible();

    await page.getByRole("menuitem", { name: "File" }).click();
    await page.getByRole("menuitem", { name: "Version history" }).click();
    const panel = page.getByRole("complementary", { name: "Version history" });
    await expect(panel).toBeVisible();

    await expect(panel.getByText("Lan, Minh and 2 others")).toBeVisible();
    await expect(panel.getByText("Lan and Minh")).toBeVisible();
    await expect(panel.getByText("Lan", { exact: true })).toBeVisible();
    await expect(panel.getByText("Deleted user")).toBeVisible();

    // Every name is in the tooltip and for screen readers; the visible label stays short.
    const four = panel.getByTitle("Lan, Minh, An, Binh");
    await expect(four).toBeVisible();
    await expect(four.locator(".sr-only")).toHaveText("Lan, Minh, An, Binh");

    const long = panel.getByTitle(`${LONG_A}, ${LONG_B}, ${LONG_C}`);
    await expect(long).toBeVisible();
    await expect(long.locator(".sr-only")).toHaveText(`${LONG_A}, ${LONG_B}, ${LONG_C}`);
    await expect(panel.getByText(`${LONG_A}, ${LONG_B} and 1 other`)).toBeVisible();

    // Nothing scrolls sideways: neither the document, the panel, nor any author line in it.
    const layout = await page.evaluate(() => {
      const el = document.querySelector('[data-name="side-panel"]') as HTMLElement | null;
      const lines = Array.from(document.querySelectorAll('[data-name="version-history"] li p')) as HTMLElement[];
      return {
        docOverflow: document.scrollingElement!.scrollWidth - window.innerWidth,
        panelOverflow: el ? el.scrollWidth - el.clientWidth : 0,
        panelBoxWidth: el ? el.getBoundingClientRect().width : 0,
        lineOverflows: lines.map((p) => p.scrollWidth - p.clientWidth),
      };
    });
    expect(layout.docOverflow, "the document does not scroll sideways").toBeLessThanOrEqual(1);
    expect(layout.panelOverflow, "the version panel does not scroll sideways").toBeLessThanOrEqual(1);
    expect(layout.panelBoxWidth).toBeLessThanOrEqual(360);
    expect(Math.max(...layout.lineOverflows), "no author line overflows its row").toBeLessThanOrEqual(1);
    await context.close();
  });
});
