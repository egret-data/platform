import { test, expect, type Page } from "@playwright/test";

/**
 * The Sheets list's folders, bookmarks and bulk select in a real browser, against an in-memory mock of the API:
 * create a folder, move one workbook, move several, bookmark and unbookmark, delete a folder, plus the 390 px
 * layout, dark theme, keyboard collapse and a refused move. Opt-in: EGRET_E2E_SHEETS_FOLDERS_MOCK=1 with Vite on
 * EGRET_E2E_BASE_URL. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_FOLDERS_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const WS = "acme";
const LIST = `/explore/${WS}/sheets`;
const PERMS = ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"];

type Folder = { id: string; name: string };
type Book = {
  id: string;
  name: string;
  folder_id: string | null;
  bookmarked: boolean;
  created_by: string;
  created_by_name: string | null;
  created_at: string;
  updated_at: string;
  version: number;
  deleted_at?: string | null;
};

type State = { folders: Folder[]; books: Book[]; trash: Book[]; denyMove?: string };

const make = (id: string, name: string, folder_id: string | null, bookmarked: boolean, created_by = "u1"): Book => ({
  id,
  name,
  folder_id,
  bookmarked,
  created_by,
  created_by_name: created_by === "u1" ? "Alice Nguyen" : "Minh Pham",
  created_at: "2026-12-01T09:00:00Z",
  updated_at: "2026-12-22T01:30:00Z",
  version: 3,
  deleted_at: null,
});

function seed(): State {
  return {
    folders: [
      { id: "f-fin", name: "Finance" },
      { id: "f-ops", name: "Ops" },
    ],
    books: [
      make("w1", "Revenue 2026", "f-fin", true),
      make("w2", "Order lines Q4", null, false),
      make("w3", "Customer churn by region", "f-ops", false, "u2"),
    ],
    trash: [make("w9", "Old export", null, false)],
  };
}

async function mockApi(page: Page, state: State) {
  let nextFolder = 1;
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const method = req.method();
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    const noContent = () => route.fulfill({ status: 204, body: "" });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([
        { id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: PERMS },
      ]);
    }
    if (path.includes("/mentions")) return json({ error: "not implemented", code: "not_implemented" }, 501);
    if (path === `/api/ws/${WS}/members`) return json({ error: "forbidden" }, 403);

    // Generic folders for sheets.
    if (path === `/api/ws/${WS}/folders/sheets` && method === "GET") return json(state.folders);
    if (path === `/api/ws/${WS}/folders/sheets` && method === "POST") {
      const body = req.postDataJSON() as { name: string };
      const f = { id: `f${nextFolder++}`, name: body.name.trim() };
      state.folders.push(f);
      return json(f);
    }
    const folder = /^\/api\/ws\/[^/]+\/folders\/sheets\/([^/]+)$/.exec(path);
    if (folder && method === "PATCH") {
      const body = req.postDataJSON() as { name: string };
      const f = state.folders.find((x) => x.id === folder[1])!;
      f.name = body.name.trim();
      return json(f);
    }
    if (folder && method === "DELETE") {
      state.folders = state.folders.filter((x) => x.id !== folder[1]);
      state.books = state.books.map((b) => (b.folder_id === folder[1] ? { ...b, folder_id: null } : b));
      return json({ ok: true });
    }

    if (path === `/api/v1/ws/${WS}/sheets` && method === "GET") {
      return json({ items: url.searchParams.get("trash") === "true" ? state.trash : state.books });
    }
    if (path === `/api/v1/ws/${WS}/sheets` && method === "POST") {
      const body = req.postDataJSON() as { name: string; folder_id?: string | null };
      const b = make("wb-new", body.name, body.folder_id ?? null, false);
      state.books.push(b);
      return json(b, 201);
    }
    const move = /^\/api\/v1\/ws\/[^/]+\/sheets\/([^/]+)\/folder$/.exec(path);
    if (move && method === "PATCH") {
      if (state.denyMove === move[1]) return json({ error: "forbidden", code: "forbidden" }, 403);
      const body = req.postDataJSON() as { folder_id: string | null };
      state.books = state.books.map((b) => (b.id === move[1] ? { ...b, folder_id: body.folder_id } : b));
      return json({ ok: true });
    }
    const bookmark = /^\/api\/v1\/ws\/[^/]+\/sheets\/([^/]+)\/bookmark$/.exec(path);
    if (bookmark && (method === "POST" || method === "DELETE")) {
      state.books = state.books.map((b) => (b.id === bookmark[1] ? { ...b, bookmarked: method === "POST" } : b));
      return json({ ok: true });
    }
    const trash = /^\/api\/v1\/ws\/[^/]+\/sheets\/([^/]+)\/trash$/.exec(path);
    if (trash && method === "POST") {
      const b = state.books.find((x) => x.id === trash[1]);
      if (b) {
        state.books = state.books.filter((x) => x.id !== trash[1]);
        state.trash.push({ ...b, deleted_at: "2026-12-28T00:00:00Z" });
      }
      return noContent();
    }
    const restore = /^\/api\/v1\/ws\/[^/]+\/sheets\/([^/]+)\/restore$/.exec(path);
    if (restore && method === "POST") {
      const b = state.trash.find((x) => x.id === restore[1]);
      if (b) {
        state.trash = state.trash.filter((x) => x.id !== restore[1]);
        state.books.push({ ...b, deleted_at: null });
      }
      return noContent();
    }
    const dup = /^\/api\/v1\/ws\/[^/]+\/sheets\/([^/]+)\/duplicate$/.exec(path);
    if (dup && method === "POST") {
      const src = state.books.find((x) => x.id === dup[1])!;
      const body = req.postDataJSON() as { name: string };
      const copy = { ...src, id: "wb-copy", name: body.name };
      state.books.push(copy);
      return json(copy, 201);
    }
    return json([]);
  });
}

const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
};

/** The tbody under the heading `name` (folder header and the rows under it). */
const section = (page: Page, name: string) =>
  page.locator("tbody").filter({ has: page.getByRole("button", { name: `Toggle ${name}`, exact: true }) });

async function openList(page: Page, state = seed(), theme: "light" | "dark" = "light") {
  await page.setViewportSize({ width: 1180, height: 1000 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await mockApi(page, state);
  await page.goto(LIST);
  await expect(page.getByText("Revenue 2026")).toBeVisible();
  return state;
}

test.describe("Sheets list folders, bookmarks and bulk select (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_FOLDERS_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);

  test("creates a folder from the toolbar and shows its empty section", async ({ page }) => {
    const state = await openList(page);
    await page.getByRole("button", { name: "New folder" }).click();
    await page.getByPlaceholder("Folder name").fill("Planning");
    await page.getByRole("button", { name: "Create" }).click();
    const heading = page.getByRole("button", { name: "Toggle Planning", exact: true });
    await expect(heading).toBeVisible();
    await expect(heading).toContainText("(0)");
    await expect(section(page, "Planning")).toBeVisible();
    expect(state.folders.map((f) => f.name)).toContain("Planning");
    await shot(page, "sheets-folders-created-light");
  });

  test("moves one workbook into a folder from the row menu", async ({ page }) => {
    const state = await openList(page);
    await page.getByRole("button", { name: "Actions for Order lines Q4" }).click();
    const moved = page.waitForRequest((r) => r.method() === "PATCH" && new URL(r.url()).pathname.endsWith("/sheets/w2/folder"));
    await page.getByRole("menuitem", { name: 'Move to "Finance"' }).click();
    expect((await moved).postDataJSON()).toEqual({ folder_id: "f-fin" });
    await expect(section(page, "Finance").getByText("Order lines Q4")).toBeVisible();
    await expect(section(page, "Uncategorized").getByText("Order lines Q4")).toHaveCount(0);
    expect(state.books.find((b) => b.id === "w2")?.folder_id).toBe("f-fin");
  });

  test("moves several workbooks into a folder with bulk select", async ({ page }) => {
    const state = await openList(page);
    const moved = page.waitForRequest((r) => r.method() === "PATCH" && new URL(r.url()).pathname.endsWith("/folder"));
    await page.getByRole("button", { name: "Bulk select" }).click();
    await page.getByLabel("Select Order lines Q4").check();
    await page.getByLabel("Select Customer churn by region").check();
    await page.getByRole("button", { name: /Move 2 to folder/ }).click();
    await page.getByRole("menuitem", { name: "Finance", exact: true }).click();
    await moved;
    await expect(section(page, "Finance").getByText("Order lines Q4")).toBeVisible();
    await expect(section(page, "Finance").getByText("Customer churn by region")).toBeVisible();
    await expect(section(page, "Ops").getByText("Customer churn by region")).toHaveCount(0);
    expect(state.books.find((b) => b.id === "w2")?.folder_id).toBe("f-fin");
    expect(state.books.find((b) => b.id === "w3")?.folder_id).toBe("f-fin");
    await shot(page, "sheets-folders-bulk-moved-light");
  });

  test("bookmarks a workbook, filters by Bookmarks, and unbookmarks it", async ({ page }) => {
    const state = await openList(page);
    const starred = page.waitForRequest((r) => r.method() === "POST" && new URL(r.url()).pathname.endsWith("/sheets/w2/bookmark"));
    await page.getByRole("button", { name: "bookmark Order lines Q4" }).click();
    await starred;
    await expect(page.getByRole("button", { name: "unbookmark Order lines Q4" })).toBeVisible();
    expect(state.books.find((b) => b.id === "w2")?.bookmarked).toBe(true);

    await page.getByRole("button", { name: "Bookmarks" }).click();
    await expect(page.getByText("Revenue 2026")).toBeVisible();
    await expect(page.getByText("Order lines Q4")).toBeVisible();
    await expect(page.getByText("Customer churn by region")).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Toggle Ops", exact: true })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Toggle Finance", exact: true })).toBeVisible();

    const unstarred = page.waitForRequest((r) => r.method() === "DELETE" && new URL(r.url()).pathname.endsWith("/sheets/w2/bookmark"));
    await page.getByRole("button", { name: "unbookmark Order lines Q4" }).click();
    await unstarred;
    await expect(page.getByText("Revenue 2026")).toBeVisible();
    await expect(page.getByText("Order lines Q4")).toHaveCount(0);
  });

  test("asks before deleting a folder and leaves its workbooks Uncategorized", async ({ page }) => {
    const state = await openList(page);
    await page.getByRole("button", { name: "Folder Finance actions" }).click();
    await page.getByRole("menuitem", { name: "Delete" }).click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText('Delete the folder "Finance"?');
    await expect(dialog).toContainText("The workbook in it moves to Uncategorized; none is deleted.");
    await dialog.getByRole("button", { name: "Delete folder" }).click();
    await expect(page.getByRole("button", { name: "Toggle Finance", exact: true })).toHaveCount(0);
    await expect(section(page, "Uncategorized").getByText("Revenue 2026")).toBeVisible();
    expect(state.folders.map((f) => f.id)).not.toContain("f-fin");
    expect(state.books.find((b) => b.id === "w1")?.folder_id).toBeNull();
  });

  test("a refused move says why in the list and leaves the row where it was", async ({ page }) => {
    const state = await openList(page);
    state.denyMove = "w2";
    await page.getByRole("button", { name: "Actions for Order lines Q4" }).click();
    await page.getByRole("menuitem", { name: 'Move to "Ops"' }).click();
    await expect(page.getByText("You don’t have permission to do that. Ask a workspace admin for access.")).toBeVisible();
    await expect(section(page, "Uncategorized").getByText("Order lines Q4")).toBeVisible();
    await expect(section(page, "Ops").getByText("Order lines Q4")).toHaveCount(0);
  });

  test("keyboard collapses a folder and Select all skips its rows", async ({ page }) => {
    await openList(page);
    const toggle = page.getByRole("button", { name: "Toggle Finance", exact: true });
    await toggle.focus();
    await page.keyboard.press("Enter");
    await expect(page.getByText("Revenue 2026")).toHaveCount(0);
    await page.getByRole("button", { name: "Bulk select" }).click();
    await page.getByLabel("Select all").check();
    await expect(page.getByRole("button", { name: "Move 2 to Trash" })).toBeVisible();
    await expect(page.getByLabel("Select Revenue 2026")).toHaveCount(0);
  });

  test("fits at 390 px in the dark theme with nothing scrolling sideways", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.addInitScript(() => localStorage.setItem("egret-theme", "dark"));
    await mockApi(page, seed());
    await page.goto(LIST);
    await expect(page.getByText("Revenue 2026")).toBeVisible();
    await expect(page.getByRole("button", { name: "New folder" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Toggle Finance", exact: true })).toBeVisible();
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    expect(overflow).toBeLessThanOrEqual(1);
    await shot(page, "sheets-folders-390-dark");
  });
});
