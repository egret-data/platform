import { randomBytes } from "node:crypto";
import { test, expect, type Browser, type Page } from "@playwright/test";
import { Api, ADMIN, WS, loginAs, type Json } from "./sheetsS2Real";

/**
 * The S5 edit lease against a REAL server, two browsers and two users. Opt-in: EGRET_E2E_SHEETS_S5_REAL=1, Vite
 * proxying `/api` to a server whose database is migrated and has an admin (`egret init`, password in EGRET_ADMIN_PASSWORD).
 * The repo's Vite config proxies to localhost:8080; for a server on another port run Vite with a config that merges the repo one and
 * overrides `server.proxy["/api"].target` (kept out of git).
 * Sheet tabs only, so no engine or data table is needed. Each test makes its own workbook through the API and
 * moves it to the trash afterwards; the second user is made here with a random password and deleted at the end.
 *
 * What the server serves at the B2 commit and so what this proves: `GET …/edit`, start, renew, release, the lease expiring by itself (60 s, so one test takes about a minute), and the lease
 * answer (`409 edit_locked` / `edit_lost`, `details.state`) of the guarded writes PUT and cells. Not served until B3
 * (take over, move here, requests, answer) and B4 (the stream): those answer `501`. The `test.fixme` blocks at the end
 * name what waits for them; nothing about them is faked here.
 * Screenshots go to EGRET_E2E_SHOTS (never into the repo).
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S5_REAL === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const EDIT = `/api/v1/ws/${WS}/sheets`;

test.describe.configure({ mode: "serial" });
test.describe("Sheets S5 edit lease (real server, two users)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_S5_REAL=1");
  test.setTimeout(120_000);

  let ada: Api;
  let lan: Api;
  let lanLogin: { email: string; password: string };
  const made: string[] = [];
  const cleanup: (() => Promise<unknown>)[] = [];

  test.beforeAll(async () => {
    ada = await Api.login("ada", ADMIN);
    const email = `s5-lan-${randomBytes(4).toString("hex")}@egret.local`;
    const password = `Ln-${randomBytes(12).toString("hex")}`;
    const created = await ada.call("POST", "/api/control-plane/users", { email, name: "Lan", password });
    expect(created.status, JSON.stringify(created.body)).toBeLessThan(300);
    const userId = created.body.id as string;
    cleanup.push(() => ada.call("DELETE", `/api/control-plane/users/${userId}`));
    const member = await ada.call("POST", `/api/ws/${WS}/members`, { principal_type: "user", principal_id: userId, role: "ws_editor" });
    expect(member.status, JSON.stringify(member.body)).toBeLessThan(300);
    lanLogin = { email, password };
    lan = await Api.login("lan", lanLogin);
  });
  test.afterAll(async () => {
    for (const id of made) await ada.trash(id).catch(() => {});
    for (const fn of cleanup) await fn().catch(() => {});
    await lan?.dispose();
    await ada?.dispose();
  });

  async function make(name: string) {
    const id = await ada.createWorkbook(name, { schema: 1, active_tab: "t1", tabs: [{ key: "t1", name: "Budget", kind: "sheet" }] });
    made.push(id);
    const o = await ada.open(id, "t1");
    expect(o.status, JSON.stringify(o.body)).toBe(200);
    return { id, session: o.body.session as string };
  }
  const editState = async (api: Api, id: string): Promise<Json> => (await api.call("GET", `${EDIT}/${id}/edit?client=${crypto.randomUUID()}`)).body;

  /** A signed-in browser of its own (own cookie jar), on the workbook, with the lease headers of its writes recorded. */
  async function browserOn(browser: Browser, user: { email: string; password: string }, id: string, theme: "light" | "dark" = "light") {
    const context = await browser.newContext({ viewport: { width: 1280, height: 720 } });
    await context.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
    const page = await context.newPage();
    const writes: { method: string; url: string; headers: Record<string, string> }[] = [];
    page.on("request", (r) => {
      if (r.method() !== "GET" && r.url().includes(`/sheets/${id}`)) writes.push({ method: r.method(), url: new URL(r.url()).pathname, headers: r.headers() });
    });
    await loginAs(page, user);
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await expect(page.getByRole("textbox", { name: "Workbook name" })).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible({ timeout: 30_000 });
    return { context, page, writes };
  }
  const typeInName = async (page: Page, text: string) => {
    const name = page.getByRole("textbox", { name: "Workbook name" });
    await name.click();
    await name.press("End");
    await name.pressSequentially(text);
    return name;
  };
  const shot = async (page: Page, file: string) => {
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/s5-real-${file}.png` });
  };
  const bar = (page: Page) => page.locator('[data-name="edit-bar"]');

  test("start editing: the first edit gets control and its save carries the lease and a write id", async ({ browser }) => {
    const { id } = await make("s5 start");
    const a = await browserOn(browser, ADMIN, id);
    try {
      await typeInName(a.page, " v2");
      await expect(bar(a.page)).toContainText("You are editing", { timeout: 20_000 });
      await expect(bar(a.page).getByRole("button", { name: "Done editing" })).toBeVisible();
      await expect.poll(async () => (await ada.call("GET", `${EDIT}/${id}`)).body.name, { timeout: 20_000 }).toMatch(/ v2$/);
      const put = a.writes.find((w) => w.method === "PUT");
      expect(put, JSON.stringify(a.writes)).toBeDefined();
      expect(put!.headers["x-egret-sheet-lease"]).toMatch(/^[0-9a-f-]{36}$/);
      expect(put!.headers["x-egret-sheet-write"]).toMatch(/^[0-9a-f-]{36}$/);
      const s = await editState(ada, id);
      expect(s.status).toBe("held");
      expect(s.holder.you).toBe(true);
      expect(s.holder.user.name).not.toBe("");
    } finally {
      await a.context.close();
    }
  });

  for (const theme of ["light", "dark"] as const) {
    test(`the second user is refused while the first holds control, and what they typed stays (${theme})`, async ({ browser }) => {
      const { id } = await make(`s5 second ${theme}`);
      const a = await browserOn(browser, ADMIN, id, theme);
      const b = await browserOn(browser, lanLogin, id, theme);
      try {
        await typeInName(a.page, " by A");
        await expect(bar(a.page)).toContainText("You are editing", { timeout: 20_000 });
        const name = await typeInName(b.page, " by B");
        await expect(bar(b.page)).toContainText("is editing", { timeout: 20_000 });
        await expect(b.page.getByRole("status").filter({ hasText: "Someone else is editing, so this change was not saved." })).toBeVisible({ timeout: 20_000 });
        expect(b.writes.filter((w) => w.method === "PUT")).toHaveLength(0);
        await expect(name).toHaveValue(/ by B$/);
        expect((await ada.call("GET", `${EDIT}/${id}`)).body.name).toMatch(/ by A$/);
        await shot(b.page, `refused-${theme}`);
        await shot(a.page, `holder-${theme}`);
      } finally {
        await a.context.close();
        await b.context.close();
      }
    });
  }

  test("a PUT and a cells write without the lease are refused with edit_locked and the holder's state; a wrong lease is edit_lost", async ({ browser }) => {
    const { id } = await make("s5 refuse");
    // A session belongs to the user who opened it: the second user opens their own.
    const session = (await lan.open(id, "t1")).body.session as string;
    const a = await browserOn(browser, ADMIN, id);
    try {
      await typeInName(a.page, " held");
      await expect(bar(a.page)).toContainText("You are editing", { timeout: 20_000 });
      const w = await lan.call("GET", `${EDIT}/${id}`);
      const etag = w.etag!;
      const put = await lan.call("PUT", `${EDIT}/${id}`, { name: "by script", doc: w.body.doc }, { "If-Match": etag });
      expect(put.status, JSON.stringify(put.body)).toBe(409);
      expect(put.body.code).toBe("edit_locked");
      expect(put.body.details.state.status).toBe("held");
      expect(put.body.details.state.holder.you).toBe(false);
      expect(JSON.stringify(put.body)).not.toContain("lease_id");
      const cells = await lan.call("POST", `${EDIT}/${id}/tabs/t1/cells`, { session, ops: [{ op: "set", r: 0, c: 0, input: "x" }] }, { "If-Match": etag });
      expect(cells.status, JSON.stringify(cells.body)).toBe(409);
      expect(cells.body.code).toBe("edit_locked");
      const wrong = await lan.call("PUT", `${EDIT}/${id}`, { name: "by script", doc: w.body.doc }, { "If-Match": etag, "X-Egret-Sheet-Lease": crypto.randomUUID() });
      expect(wrong.status, JSON.stringify(wrong.body)).toBe(409);
      expect(wrong.body.code).toBe("edit_lost");
      // The refusals changed nothing.
      expect((await ada.call("GET", `${EDIT}/${id}`)).body.name).not.toBe("by script");
      // A malformed header is a 400, not a lease answer.
      const bad = await lan.call("PUT", `${EDIT}/${id}`, { name: "x", doc: w.body.doc }, { "If-Match": etag, "X-Egret-Sheet-Lease": "nope" });
      expect(bad.status, JSON.stringify(bad.body)).toBe(400);
    } finally {
      await a.context.close();
    }
  });

  test("Done editing releases control: the other user can then edit and becomes the holder", async ({ browser }) => {
    const { id } = await make("s5 done");
    const a = await browserOn(browser, ADMIN, id);
    const b = await browserOn(browser, lanLogin, id);
    try {
      await typeInName(a.page, " a");
      await expect(bar(a.page)).toContainText("You are editing", { timeout: 20_000 });
      await bar(a.page).getByRole("button", { name: "Done editing" }).click();
      await expect(bar(a.page).getByRole("button", { name: "Done editing" })).toHaveCount(0);
      await expect.poll(async () => (await editState(ada, id)).status, { timeout: 20_000 }).toBe("free");
      // The second user's page was opened before the first one saved: it reads the workbook again, as a person would.
      await b.page.reload();
      await typeInName(b.page, " b");
      await expect(bar(b.page)).toContainText("You are editing", { timeout: 20_000 });
      await expect.poll(async () => (await ada.call("GET", `${EDIT}/${id}`)).body.name, { timeout: 20_000 }).toMatch(/ a b$/);
      const s = await editState(ada, id);
      expect(s.status).toBe("held");
      expect(s.holder.you).toBe(false);
      expect(s.holder.user.name).toBe("Lan");
    } finally {
      await a.context.close();
      await b.context.close();
    }
  });

  test("leaving the page releases control", async ({ browser }) => {
    const { id } = await make("s5 leave");
    const a = await browserOn(browser, ADMIN, id);
    try {
      await typeInName(a.page, " x");
      await expect(bar(a.page)).toContainText("You are editing", { timeout: 20_000 });
      expect((await editState(lan, id)).status).toBe("held");
      await a.page.close({ runBeforeUnload: true });
      await expect.poll(async () => (await editState(lan, id)).status, { timeout: 20_000 }).toBe("free");
    } finally {
      await a.context.close();
    }
  });

  test("a lease that runs out is released, the other user takes it, and the first tab's late save is not sent as an edit", async ({ browser }) => {
    test.setTimeout(240_000);
    const { id } = await make("s5 expire");
    const a = await browserOn(browser, ADMIN, id);
    const b = await browserOn(browser, lanLogin, id);
    try {
      await typeInName(a.page, " a");
      await expect(bar(a.page)).toContainText("You are editing", { timeout: 20_000 });
      await expect.poll(async () => (await ada.call("GET", `${EDIT}/${id}`)).body.name, { timeout: 20_000 }).toMatch(/ a$/);
      // The first tab goes offline, so its renewals stop; the server's lease (60 s) runs out by itself.
      await a.context.setOffline(true);
      await expect.poll(async () => (await editState(lan, id)).status, { timeout: 110_000, intervals: [3000] }).toBe("free");
      await b.page.reload();
      await typeInName(b.page, " b");
      await expect(bar(b.page)).toContainText("You are editing", { timeout: 20_000 });
      await expect.poll(async () => (await ada.call("GET", `${EDIT}/${id}`)).body.name, { timeout: 20_000 }).toMatch(/ a b$/);
      // The first tab comes back: it learns control is gone, says so, and keeps what it has instead of overwriting.
      const before = a.writes.filter((w) => w.method === "PUT").length;
      await a.context.setOffline(false);
      await expect(a.page.getByText(/no longer have control|is editing/).first()).toBeVisible({ timeout: 40_000 });
      await shot(a.page, "lost-light");
      await typeInName(a.page, " late");
      await expect(a.page.getByText("Someone else is editing, so this change was not saved.").or(a.page.getByText(/no longer have control/)).first()).toBeVisible({ timeout: 20_000 });
      expect((await ada.call("GET", `${EDIT}/${id}`)).body.name).toMatch(/ a b$/);
      expect((await editState(ada, id)).holder.user.name).toBe("Lan");
      // No write was repeated: each PUT of the first tab has its own write id.
      const puts = a.writes.filter((w) => w.method === "PUT").slice(before);
      const ids = puts.map((w) => w.headers["x-egret-sheet-write"]);
      expect(new Set(ids).size, JSON.stringify(ids)).toBe(ids.length);
    } finally {
      await a.context.close().catch(() => {});
      await b.context.close();
    }
  });

  test("a viewer is never offered edit controls and cannot start editing", async ({ browser }) => {
    const { id } = await make("s5 viewer");
    const email = `s5-view-${randomBytes(4).toString("hex")}@egret.local`;
    const password = `Vw-${randomBytes(12).toString("hex")}`;
    const created = await ada.call("POST", "/api/control-plane/users", { email, name: "Vera", password });
    expect(created.status, JSON.stringify(created.body)).toBeLessThan(300);
    cleanup.push(() => ada.call("DELETE", `/api/control-plane/users/${created.body.id}`));
    const member = await ada.call("POST", `/api/ws/${WS}/members`, { principal_type: "user", principal_id: created.body.id, role: "ws_viewer" });
    expect(member.status, JSON.stringify(member.body)).toBeLessThan(300);
    const v = await browserOn(browser, { email, password }, id);
    try {
      await expect(bar(v.page).getByRole("button", { name: /Done editing|Take over|Request/ })).toHaveCount(0);
      const name = v.page.getByRole("textbox", { name: "Workbook name" });
      await expect(name).toBeDisabled().catch(async () => expect(name).toHaveAttribute("readonly", ""));
      await shot(v.page, "viewer-light");
      const viewer = await Api.login("vera", { email, password });
      try {
        const start = await viewer.call("POST", `${EDIT}/${id}/edit/start`, { client: crypto.randomUUID() });
        expect([401, 403], JSON.stringify(start.body)).toContain(start.status);
      } finally {
        await viewer.dispose();
      }
      expect((await editState(ada, id)).status).toBe("free");
      // Opening a tab is a POST that reads; nothing else may be sent.
      expect(v.writes.filter((w) => w.method !== "GET" && !w.url.endsWith("/open")).map((w) => `${w.method} ${w.url}`)).toEqual([]);
    } finally {
      await v.context.close();
    }
  });

  test("release is 204 also when nothing is held, and renew of a lease that is gone is 409 edit_lost", async () => {
    const { id } = await make("s5 release");
    const client = crypto.randomUUID();
    const lease_id = crypto.randomUUID();
    const rel = await ada.call("POST", `${EDIT}/${id}/edit/release`, { client, lease_id });
    expect(rel.status, JSON.stringify(rel.body)).toBe(204);
    const renew = await ada.call("POST", `${EDIT}/${id}/edit/renew`, { client, lease_id });
    expect(renew.status, JSON.stringify(renew.body)).toBe(409);
    expect(renew.body.code).toBe("edit_lost");
  });

  test("what the server does not serve yet answers 501 (and the page does not break)", async () => {
    const { id } = await make("s5 notbuilt");
    const client = crypto.randomUUID();
    const take = await lan.call("POST", `${EDIT}/${id}/edit/requests`, { client });
    const owner = await ada.call("POST", `${EDIT}/${id}/edit/take-over`, { client });
    // This test flips when B3 lands: then the two answers are real and the fixme blocks below become tests.
    expect([take.status, owner.status]).toEqual([501, 501]);
  });

  // Waiting for B3 (take over, move here, requests, answer) and B4 (stream). Nothing is faked here: they run on the real server once it serves them.
  test.fixme("B3: the second user asks to edit, the holder gives control, the grace and reservation windows", () => {});
  test.fixme("B3: the owner takes over; the old holder's save inside the grace is accepted and after it is edit_lost", () => {});
  test.fixme("B3: move here: the same user's other tab takes the lease", () => {});
  test.fixme("B4: the second user sees who is editing without typing (stream hello/state), and a refresh event moves their cells", () => {});
  test.fixme("B4: the holder's saved cells appear in the reader's grid via the rev event", () => {});

});
