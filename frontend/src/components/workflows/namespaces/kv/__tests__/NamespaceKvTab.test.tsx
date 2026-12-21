import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import NamespaceKvTab from "@/components/workflows/namespaces/NamespaceKvTab";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import type { KvEntryDto } from "@/api/generated/model";
import { headerUtf8, KV_WS, kvDetail, kvEntry, serveKv, type KvRequest, type KvWorld } from "./fakeKvServer";

vi.mock("@/components/monaco/MonacoEditor", () => import("@/routes/workflows/__tests__/monacoStub"));
const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), info: vi.fn() }));
vi.mock("sonner", () => ({ toast }));

/**
 * The KV tab (W7d spec §4.4) over W9c's routes, rendered with the props the
 * namespace frame passes. DATETIME is entered in the viewer's zone, pinned
 * here to one with an offset.
 */
const savedTz = process.env.TZ;
// Pin the viewer's zone at MODULE LOAD, before `const NOW` (below) and the app's calendar read it:
// the KV date picker computes "today" in this zone, so the test's expected month (PICKED_YMD, from
// `NOW`) must be computed in the same zone. Setting it in `beforeAll` is too late — `NOW` is evaluated
// at import, so on a UTC runner in the last hours of a month it read the previous month while the
// picker (UTC+7) had already rolled over. `afterAll` restores it.
process.env.TZ = "Asia/Ho_Chi_Minh";
beforeAll(async () => {
  // The picker loads its month grid lazily; load it once so no test pays for it.
  await import("@/components/ui/calendar");
}, 30_000);
afterAll(() => {
  process.env.TZ = savedTz;
});

const NS = "company.team.etl";

/** Not in key order, nor in any column's order. */
const KEYS: KvEntryDto[] = [
  kvEntry("zeta", { type: "STRING", description: "Last one", updated: "2026-10-02T00:00:00Z" }),
  kvEntry("alpha", { type: "NUMBER", description: "Big number", updated: "2026-10-03T00:00:00Z", expiresAt: "2099-11-01T00:00:00Z" }),
  kvEntry("mid", { type: "JSON", description: null, updated: "2026-10-01T00:00:00Z", expiresAt: "2099-10-20T00:00:00Z" }),
];

const VALUES = {
  alpha: kvDetail("NUMBER", "12345678901234567890.10", { description: "Big number", expiresAt: "2099-11-01T00:00:00Z" }),
  zeta: kvDetail("STRING", '"hello"', { description: "Last one" }),
  mid: kvDetail("JSON", '{"n": 98765432109876543210, "ok": true}'),
};

function Where() {
  const l = useLocation();
  return <output data-testid="where">{`${l.pathname}${l.search}`}</output>;
}

const at = (search = "") => `${legacyWorkflowsBase(KV_WS)}/namespaces/${NS}/kv${search}`;

let requests: KvRequest[] = [];

function renderTab({ search = "", canManage = true, world = {} }: { search?: string; canManage?: boolean; world?: Partial<KvWorld> } = {}) {
  // The test's own `world` object is served, so a test can change it (a gate, a value) mid-run.
  const served = Object.assign(world, {
    namespace: NS,
    keys: world.keys ?? KEYS.map((k) => ({ ...k })),
    values: world.values ?? VALUES,
  }) as KvWorld;
  requests = serveKv(served);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } } });
  render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[at(search)]}>
          <Routes>
            <Route
              path={`${legacyWorkflowsBase(":workspace")}/namespaces/:namespace/:tab`}
              element={
                <>
                  <NamespaceKvTab
                    ws={KV_WS}
                    namespace={NS}
                    canManage={canManage}
                    detail={{ namespace: NS, flows: 0, files: 0, kv_keys: KEYS.length, own: true, can_manage: canManage }}
                  />
                  <Where />
                </>
              }
            />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
  return client;
}

const where = () => screen.getByTestId("where").textContent;
const keyColumn = () =>
  within(screen.getByTestId("kv-table"))
    .getAllByRole("row")
    .slice(1)
    .map((r) => r.getAttribute("data-key"));
const puts = () => requests.filter((r) => r.method === "PUT");
const deletes = () => requests.filter((r) => r.method === "DELETE");

async function openRowMenu(key: string) {
  const user = userEvent.setup();
  await user.click(await screen.findByRole("button", { name: `Actions for ${key}` }));
  return user;
}

beforeEach(() => {
  toast.success.mockReset();
  toast.error.mockReset();
  toast.info.mockReset();
});
afterEach(() => {
  vi.unstubAllGlobals();
});

describe("the table", () => {
  it("has the five columns, sorted by key at first", async () => {
    renderTab();
    const table = await screen.findByTestId("kv-table");
    const headers = within(table).getAllByRole("columnheader").map((h) => h.textContent?.trim());
    expect(headers).toEqual(expect.arrayContaining(["Key", "Type", "Description", "Last modified", "Expiration"]));
    expect(keyColumn()).toEqual(["alpha", "mid", "zeta"]);
    expect(within(table).getByRole("columnheader", { name: /^Key/ })).toHaveAttribute("aria-sort", "ascending");
    const zeta = within(table).getByRole("row", { name: /zeta/ });
    expect(zeta).toHaveTextContent("STRING");
    expect(zeta).toHaveTextContent("Last one");
    expect(zeta).toHaveTextContent("Never");
    expect(screen.getByText("3 keys")).toBeInTheDocument();
  });

  it("sorts by every column, both ways, and keeps the sort in the URL", async () => {
    const user = userEvent.setup();
    renderTab();
    await screen.findByTestId("kv-table");

    await user.click(screen.getByRole("button", { name: "Last modified" }));
    expect(keyColumn()).toEqual(["mid", "zeta", "alpha"]);
    expect(where()).toContain("sort=updated");
    await user.click(screen.getByRole("button", { name: "Last modified" }));
    expect(keyColumn()).toEqual(["alpha", "zeta", "mid"]);
    expect(where()).toContain("dir=desc");

    // Never expires sorts after every date.
    await user.click(screen.getByRole("button", { name: "Expiration" }));
    expect(keyColumn()).toEqual(["mid", "alpha", "zeta"]);
    await user.click(screen.getByRole("button", { name: "Type" }));
    expect(keyColumn()).toEqual(["mid", "alpha", "zeta"]);
    // No description sorts after every description.
    await user.click(screen.getByRole("button", { name: "Description" }));
    expect(keyColumn()).toEqual(["alpha", "zeta", "mid"]);
    await user.click(screen.getByRole("button", { name: "Key" }));
    expect(keyColumn()).toEqual(["alpha", "mid", "zeta"]);
  });

  it("restores a sort from the URL", async () => {
    renderTab({ search: "?sort=updated&dir=desc" });
    await screen.findByTestId("kv-table");
    expect(keyColumn()).toEqual(["alpha", "zeta", "mid"]);
    expect(screen.getByRole("columnheader", { name: /^Last modified/ })).toHaveAttribute("aria-sort", "descending");
  });

  it("filters by key, kept in the URL", async () => {
    const user = userEvent.setup();
    renderTab();
    await screen.findByTestId("kv-table");
    await user.type(screen.getByLabelText("Filter keys"), "ET");
    expect(keyColumn()).toEqual(["zeta"]);
    expect(where()).toContain("key=ET");
  });

  it("says when the filter matches nothing, and clears it", async () => {
    const user = userEvent.setup();
    renderTab({ search: "?key=nothing" });
    expect(await screen.findByText(/No keys match/)).toBeInTheDocument();
    expect(screen.getByLabelText("Filter keys")).toHaveValue("nothing");
    await user.click(screen.getByRole("button", { name: "Clear filter" }));
    expect(keyColumn()).toEqual(["alpha", "mid", "zeta"]);
    expect(where()).not.toContain("key=");
  });

  it("shows an empty namespace as empty, with the way to add a key", async () => {
    renderTab({ world: { keys: [] } });
    expect(await screen.findByText("No KV keys yet")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Add a key" }).length).toBeGreaterThan(0);
  });
});

describe("row actions", () => {
  it("views the value with every digit, and its details", async () => {
    renderTab();
    const user = await openRowMenu("alpha");
    await user.click(screen.getByRole("menuitem", { name: "View value" }));
    const sheet = await screen.findByRole("dialog", { name: "alpha" });
    expect(await within(sheet).findByLabelText("Value")).toHaveTextContent("12345678901234567890.10");
    expect(sheet).toHaveTextContent("NUMBER");
    expect(sheet).toHaveTextContent("Big number");
    expect(sheet).toHaveTextContent("Revision 3");
    expect(requests.some((r) => r.method === "GET" && r.path.endsWith("/kv/alpha"))).toBe(true);
  });

  it("reads a key named inheritance at a path the inheritance listing does not take", async () => {
    renderTab({
      world: { keys: [kvEntry("inheritance")], values: { inheritance: kvDetail("STRING", '"mine"') } },
    });
    const user = await openRowMenu("inheritance");
    await user.click(screen.getByRole("menuitem", { name: "View value" }));
    const sheet = await screen.findByRole("dialog", { name: "inheritance" });
    expect(await within(sheet).findByLabelText("Value")).toHaveTextContent("mine");
    expect(requests.some((r) => r.method === "GET" && r.path.endsWith("/kv/inheritanc%65"))).toBe(true);
  });

  it("edits a key: the value read back, the key locked, the description and TTL kept", async () => {
    // An hour left, from now: the edit re-sends what is left as the TTL.
    const inAnHour = new Date(Date.now() + 3_600_000).toISOString();
    renderTab({
      world: {
        keys: KEYS.map((k) => (k.key === "alpha" ? { ...k, expiresAt: inAnHour } : { ...k })),
        values: { ...VALUES, alpha: kvDetail("NUMBER", "12345678901234567890.10", { description: "Big number", expiresAt: inAnHour }) },
      },
    });
    const user = await openRowMenu("alpha");
    await user.click(screen.getByRole("menuitem", { name: "Edit" }));
    const sheet = await screen.findByRole("dialog", { name: "Edit alpha" });
    expect(within(sheet).getByLabelText("Key")).toHaveValue("alpha");
    expect(within(sheet).getByLabelText("Key")).toHaveAttribute("readonly");
    expect(await within(sheet).findByLabelText("Value")).toHaveValue("12345678901234567890.10");
    expect(within(sheet).getByLabelText("Description")).toHaveValue("Big number");
    expect(within(sheet).getByRole("combobox", { name: "Expiration" })).toHaveTextContent("Keep the current expiration");

    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    const put = puts()[0];
    expect(put.path).toBe(`/api/ws/${KV_WS}/workflows/namespaces/${NS}/kv/alpha`);
    expect(put.body).toBe("12345678901234567890.10");
    expect(headerUtf8(put.headers.get("description"))).toBe("Big number");
    // What is left of the hour, in whole seconds: the test's own run time is the gap.
    const ttl = /^PT(\d+)S$/.exec(put.headers.get("ttl") ?? "");
    expect(ttl).not.toBeNull();
    expect(Number(ttl![1])).toBeGreaterThan(3_500);
    expect(Number(ttl![1])).toBeLessThanOrEqual(3_600);
    // No overwrite question: this is the key being edited, and an edit overwrites.
    expect(put.headers.get("if-none-match")).toBeNull();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it("refuses to keep an expiration that passed while the drawer was open, instead of making the key permanent", async () => {
    const inAnHour = new Date(Date.now() + 3_600_000).toISOString();
    renderTab({
      world: {
        keys: KEYS.map((k) => (k.key === "alpha" ? { ...k, expiresAt: inAnHour } : { ...k })),
        values: { ...VALUES, alpha: kvDetail("NUMBER", "1", { description: "Big number", expiresAt: inAnHour }) },
      },
    });
    const user = await openRowMenu("alpha");
    await user.click(screen.getByRole("menuitem", { name: "Edit" }));
    const sheet = await screen.findByRole("dialog", { name: "Edit alpha" });
    expect(await within(sheet).findByLabelText("Value")).toHaveValue("1");
    expect(within(sheet).getByRole("combobox", { name: "Expiration" })).toHaveTextContent("Keep the current expiration");

    // The clock passes the key's expiry while the drawer is open.
    const now = vi.spyOn(Date, "now").mockReturnValue(Date.parse(inAnHour) + 1_000);
    try {
      await user.click(within(sheet).getByRole("button", { name: "Save" }));
      const error = await within(sheet).findByText("This key expired while you were editing; choose an expiration.");
      expect(error).toHaveAttribute("id", "kv-ttl-keep-error");
      expect(within(sheet).getByRole("combobox", { name: "Expiration" })).toHaveAccessibleDescription(/expired while you were editing/);
      expect(puts()).toHaveLength(0);

      // Choosing an expiration clears the refusal and saves with it.
      await user.click(within(sheet).getByRole("combobox", { name: "Expiration" }));
      await user.click(await screen.findByRole("option", { name: "1 hour" }));
      expect(within(sheet).queryByText(/expired while you were editing/)).not.toBeInTheDocument();
      await user.click(within(sheet).getByRole("button", { name: "Save" }));
      await waitFor(() => expect(puts()).toHaveLength(1));
      expect(puts()[0].headers.get("ttl")).toBe("PT1H");
    } finally {
      now.mockRestore();
    }
  });

  it("sends a stored DATETIME's sub-millisecond digits back verbatim when only the description changed", async () => {
    renderTab({
      world: {
        keys: [...KEYS.map((k) => ({ ...k })), kvEntry("when", { type: "DATETIME", description: "a moment", updated: "2026-10-04T00:00:00Z" })],
        values: { ...VALUES, when: kvDetail("DATETIME", '"2026-10-14T02:30:00.123456Z"', { description: "a moment" }) },
      },
    });
    const user = await openRowMenu("when");
    await user.click(screen.getByRole("menuitem", { name: "Edit" }));
    const sheet = await screen.findByRole("dialog", { name: "Edit when" });
    // The form shows milliseconds at most (the picker keeps to the millisecond), in the viewer's zone.
    expect(await within(sheet).findByLabelText("Value")).toHaveTextContent("2026-10-14 09:30:00.123");
    await user.type(within(sheet).getByLabelText("Description"), " later");
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    expect(puts()[0].body).toBe("2026-10-14T02:30:00.123456Z");
    expect(headerUtf8(puts()[0].headers.get("description"))).toBe("a moment later");
  });

  it("fills the edit form from a read made when it opens, not from the view's cached one", async () => {
    const values = { ...VALUES };
    renderTab({ world: { values } });
    let user = await openRowMenu("zeta");
    await user.click(screen.getByRole("menuitem", { name: "View value" }));
    const view = await screen.findByRole("dialog", { name: "zeta" });
    expect(await within(view).findByLabelText("Value")).toHaveTextContent("hello");
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

    // Someone else rewrites the key meanwhile.
    values.zeta = kvDetail("STRING", '"changed elsewhere"', { description: "Last one" });
    user = await openRowMenu("zeta");
    await user.click(screen.getByRole("menuitem", { name: "Edit" }));
    const sheet = await screen.findByRole("dialog", { name: "Edit zeta" });
    expect(await within(sheet).findByLabelText("Value")).toHaveValue("changed elsewhere");
  });

  it("keeps what was typed when the value is fetched again while editing", async () => {
    const values = { ...VALUES };
    const world: Partial<KvWorld> = { values };
    const client = renderTab({ world });
    const user = await openRowMenu("zeta");
    await user.click(screen.getByRole("menuitem", { name: "Edit" }));
    const sheet = await screen.findByRole("dialog", { name: "Edit zeta" });
    const field = await within(sheet).findByLabelText("Value");
    await user.clear(field);
    await user.type(field, "typed here");

    // A background refetch (a reconnect, another write's refresh) brings a newer
    // value, slowly enough that its fetching state paints.
    values.zeta = kvDetail("STRING", '"newer on the server"');
    let release = () => {};
    world.valueGate = new Promise<void>((r) => (release = r));
    const reads = () => requests.filter((r) => r.method === "GET" && r.path.endsWith("/kv/zeta")).length;
    const before = reads();
    const refetch = client.invalidateQueries({ queryKey: ["workflows"], refetchType: "all" });
    await waitFor(() => expect(reads()).toBeGreaterThan(before));
    // While it is in flight, the form stays, as typed.
    expect(within(sheet).getByLabelText("Value")).toHaveValue("typed here");
    release();
    world.valueGate = null;
    await refetch;
    expect(within(sheet).getByLabelText("Value")).toHaveValue("typed here");
    expect(within(sheet).getByRole("button", { name: "Save" })).toBeInTheDocument();
  });

  it("saves without the form turning into a skeleton or an error while the list refreshes", async () => {
    const values: Record<string, string> = { ...VALUES };
    const world: Partial<KvWorld> = { values };
    renderTab({ world });
    const user = await openRowMenu("zeta");
    await user.click(screen.getByRole("menuitem", { name: "Edit" }));
    const sheet = await screen.findByRole("dialog", { name: "Edit zeta" });
    await within(sheet).findByLabelText("Value");

    // Everything painted from here on: a skeleton or an error would show up in it.
    const seen: string[] = [];
    let skeleton = false;
    const observer = new MutationObserver(() => {
      seen.push(document.body.textContent ?? "");
      if (sheet.querySelector('[data-slot="skeleton"]')) skeleton = true;
    });
    observer.observe(document.body, { childList: true, subtree: true, characterData: true });
    // The refresh after Save re-reads the value: slowly, and failing.
    delete values.zeta;
    let release = () => {};
    world.valueGate = new Promise<void>((r) => (release = r));
    const reads = () => requests.filter((r) => r.method === "GET" && r.path.endsWith("/kv/zeta")).length;
    const before = reads();
    try {
      await user.click(within(sheet).getByRole("button", { name: "Save" }));
      await waitFor(() => expect(reads()).toBeGreaterThan(before));
      expect(within(sheet).getByRole("button", { name: "Save" })).toBeInTheDocument();
      release();
      await waitFor(() => expect(screen.queryByRole("dialog", { name: "Edit zeta" })).not.toBeInTheDocument());
    } finally {
      release();
      observer.disconnect();
    }
    expect(puts()).toHaveLength(1);
    expect(seen.some((t) => t.includes("could not be read"))).toBe(false);
    expect(skeleton).toBe(false);
    expect(toast.success).toHaveBeenCalledWith("Saved the key “zeta”.");
  });

  it("edits a JSON value without rounding its numbers", async () => {
    renderTab();
    const user = await openRowMenu("mid");
    await user.click(screen.getByRole("menuitem", { name: "Edit" }));
    const sheet = await screen.findByRole("dialog", { name: "Edit mid" });
    const editor = await within(sheet).findByLabelText("Value");
    expect((editor as HTMLTextAreaElement).value).toContain("98765432109876543210");
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    expect(puts()[0].body).toContain("98765432109876543210");
    expect(JSON.parse(puts()[0].body!.replace("98765432109876543210", "1"))).toEqual({ n: 1, ok: true });
    expect(puts()[0].headers.get("ttl")).toBeNull();
  });

  it("copies the expression a flow reads the key with", async () => {
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    renderTab();
    const user = await openRowMenu("zeta");
    // user-event installs its own clipboard on setup; put the spy back.
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    await user.click(screen.getByRole("menuitem", { name: "Copy expression" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("{{ kv('zeta') }}"));
    expect(toast.success).toHaveBeenCalledWith("Copied {{ kv('zeta') }}.");
  });

  it("deletes one key after asking, and refreshes the list", async () => {
    renderTab();
    const user = await openRowMenu("zeta");
    await user.click(screen.getByRole("menuitem", { name: "Delete" }));
    const confirm = await screen.findByRole("alertdialog", { name: "Delete “zeta”?" });
    expect(deletes()).toHaveLength(0);
    await user.click(within(confirm).getByRole("button", { name: "Delete key" }));
    await waitFor(() => expect(deletes()).toHaveLength(1));
    expect(deletes()[0].path).toBe(`/api/ws/${KV_WS}/workflows/namespaces/${NS}/kv/zeta`);
    await waitFor(() => expect(keyColumn()).toEqual(["alpha", "mid"]));
    expect(toast.success).toHaveBeenCalledWith("Deleted the key “zeta”.");
  });

  it("cancels a delete without sending it", async () => {
    renderTab();
    const user = await openRowMenu("zeta");
    await user.click(screen.getByRole("menuitem", { name: "Delete" }));
    await user.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Cancel" }));
    expect(deletes()).toHaveLength(0);
  });
});

describe("bulk delete", () => {
  it("deletes the selected keys in one request", async () => {
    const user = userEvent.setup();
    renderTab();
    await screen.findByTestId("kv-table");
    expect(screen.getByRole("button", { name: "Delete selected" })).toBeDisabled();
    await user.click(screen.getByRole("checkbox", { name: "Select zeta" }));
    await user.click(screen.getByRole("checkbox", { name: "Select alpha" }));
    await user.click(screen.getByRole("button", { name: "Delete selected (2)" }));
    const confirm = await screen.findByRole("alertdialog", { name: "Delete 2 keys?" });
    expect(confirm).toHaveTextContent("alpha");
    expect(confirm).toHaveTextContent("zeta");
    await user.click(within(confirm).getByRole("button", { name: "Delete 2 keys" }));
    await waitFor(() => expect(deletes()).toHaveLength(1));
    expect(deletes()[0].path).toBe(`/api/ws/${KV_WS}/workflows/namespaces/${NS}/kv`);
    expect(JSON.parse(deletes()[0].body!)).toEqual({ keys: ["alpha", "zeta"] });
    await waitFor(() => expect(keyColumn()).toEqual(["mid"]));
    expect(toast.success).toHaveBeenCalledWith("Deleted 2 keys.");
  });

  it("acts only on the selected keys the filter still shows", async () => {
    const user = userEvent.setup();
    renderTab();
    await screen.findByTestId("kv-table");
    await user.click(screen.getByRole("checkbox", { name: "Select all" }));
    await user.type(screen.getByLabelText("Filter keys"), "mid");
    await user.click(screen.getByRole("button", { name: "Delete selected (1)" }));
    await user.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Delete 1 key" }));
    await waitFor(() => expect(deletes()).toHaveLength(1));
    expect(JSON.parse(deletes()[0].body!)).toEqual({ keys: ["mid"] });
  });
});

/** Open "Add a key", fill the key, pick the type and fill the value with `fill`. */
async function addKey(key: string, type: string, fill: (user: ReturnType<typeof userEvent.setup>, sheet: HTMLElement) => Promise<void>) {
  const user = userEvent.setup();
  await screen.findByTestId("kv-table");
  await user.click(screen.getAllByRole("button", { name: "Add a key" })[0]);
  const sheet = await screen.findByRole("dialog", { name: "Add a key" });
  await user.type(within(sheet).getByLabelText("Key"), key);
  if (type !== "STRING") {
    await user.click(within(sheet).getByRole("combobox", { name: "Type" }));
    await user.click(await screen.findByRole("option", { name: type }));
  }
  await fill(user, sheet);
  return { user, sheet };
}

const typeValue = (text: string) => async (user: ReturnType<typeof userEvent.setup>, sheet: HTMLElement) => {
  const field = within(sheet).getByLabelText("Value");
  await user.clear(field);
  if (text) await user.type(field, text.replace(/[{[]/g, (c) => c + c));
};

/** The 14th of this month, in the viewer's zone: the calendar opens on it with no value. */
const PAD = (n: number) => String(n).padStart(2, "0");
const NOW = new Date();
const PICKED_YMD = `${NOW.getFullYear()}-${PAD(NOW.getMonth() + 1)}-14`;

/** Picks the 14th in the app's calendar (KI-276), then types a time when one is given. */
const pickDay = (time?: string) => async (user: ReturnType<typeof userEvent.setup>, sheet: HTMLElement) => {
  await user.click(within(sheet).getByRole("button", { name: "Value" }));
  const grid = await screen.findByRole("grid");
  await user.click(within(grid).getByRole("button", { name: /\b14th\b/ }));
  if (time) {
    const field = screen.getByLabelText("Time");
    await user.clear(field);
    await user.type(field, `${time}{Enter}`);
  }
};

describe("the create drawer, for each type", () => {
  it.each([
    ["STRING", typeValue('say "hi"'), '"say \\"hi\\""'],
    ["NUMBER", typeValue("12345678901234567890.50"), "12345678901234567890.50"],
    [
      "BOOLEAN",
      async (user: ReturnType<typeof userEvent.setup>, sheet: HTMLElement) => {
        await user.click(within(sheet).getByRole("combobox", { name: "Value" }));
        await user.click(await screen.findByRole("option", { name: "false" }));
      },
      "false",
    ],
    ["DATETIME", pickDay("09:30"), `${PICKED_YMD}T02:30:00.000Z`],
    ["DATE", pickDay(), PICKED_YMD],
    ["DURATION", typeValue("PT1H30M"), '"PT1H30M"'],
    ["NUMBER", typeValue("6.02e23"), "6.02d23"],
    ["JSON", typeValue('{"a": [1, 2.50, 1.2345678901234567890e5]}'), '{"a":[1,2.50,1.2345678901234567890d5]}'],
  ])("sends a valid %s as its exact body, text/plain, with no TTL", async (type, fill, body) => {
    renderTab();
    const { user, sheet } = await addKey("fresh", type, fill);
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    const put = puts()[0];
    expect(put.path).toBe(`/api/ws/${KV_WS}/workflows/namespaces/${NS}/kv/fresh`);
    expect(put.body).toBe(body);
    expect(put.headers.get("content-type")).toBe("text/plain");
    expect(put.headers.get("ttl")).toBeNull();
    expect(put.headers.get("description")).toBeNull();
    // A create: the server refuses it rather than overwrite a key created meanwhile.
    expect(put.headers.get("if-none-match")).toBe("*");
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Add a key" })).not.toBeInTheDocument());
    expect(toast.success).toHaveBeenCalledWith("Saved the key “fresh”.");
  });

  it.each([
    ["STRING", typeValue("PT1H"), /reads as a duration.*Choose the DURATION type/],
    ["NUMBER", typeValue("1,5"), /Enter a number/],
    ["BOOLEAN", async () => {}, /Choose true or false/],
    ["DATETIME", async () => {}, /Enter a date and a time/],
    ["DATE", async () => {}, /Enter a date/],
    ["DURATION", typeValue("PT1.5S"), /Enter a duration/],
    ["JSON", typeValue("42"), /object.*or an array/],
  ])("refuses an invalid %s beside the field, and sends nothing", async (type, fill, message) => {
    renderTab();
    const { user, sheet } = await addKey("fresh", type, fill);
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    const error = await within(sheet).findByText(message);
    expect(error).toHaveAttribute("id", "kv-value-error");
    expect(puts()).toHaveLength(0);
  });

  it("ties a JSON value's error to Monaco's own input, and announces it", async () => {
    renderTab();
    const { user, sheet } = await addKey("fresh", "JSON", typeValue("42"));
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    const error = await within(sheet).findByText(/object.*or an array/);
    expect(within(sheet).getByLabelText("Value")).toHaveAccessibleDescription(expect.stringContaining(error.textContent!));
    expect(error.closest("[aria-live]")).toHaveAttribute("aria-live", "polite");
  });

  it("refuses a key that breaks the key rule", async () => {
    renderTab();
    const { user, sheet } = await addKey("_bad key", "STRING", typeValue("x"));
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    expect(await within(sheet).findByText(/starts with a letter or a digit/)).toHaveAttribute("id", "kv-key-error");
    expect(puts()).toHaveLength(0);
  });

  it("sends a description in any language as its UTF-8 bytes", async () => {
    renderTab();
    const { user, sheet } = await addKey("fresh", "STRING", typeValue("x"));
    await user.type(within(sheet).getByLabelText("Description"), "Mã dùng chung");
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    expect(headerUtf8(puts()[0].headers.get("description"))).toBe("Mã dùng chung");
  });
});

describe("TTL and overwriting", () => {
  it("sends a chosen TTL", async () => {
    renderTab();
    const { user, sheet } = await addKey("fresh", "STRING", typeValue("x"));
    await user.click(within(sheet).getByRole("combobox", { name: "Expiration" }));
    await user.click(await screen.findByRole("option", { name: "1 hour" }));
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    expect(puts()[0].headers.get("ttl")).toBe("PT1H");
  });

  it("sends a custom TTL, and refuses a negative one", async () => {
    renderTab();
    const { user, sheet } = await addKey("fresh", "STRING", typeValue("x"));
    await user.click(within(sheet).getByRole("combobox", { name: "Expiration" }));
    await user.click(await screen.findByRole("option", { name: "Custom TTL" }));
    await user.type(within(sheet).getByLabelText("TTL"), "-PT1H");
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    expect(await within(sheet).findByText(/cannot be negative/)).toHaveAttribute("id", "kv-ttl-error");
    expect(puts()).toHaveLength(0);
    await user.clear(within(sheet).getByLabelText("TTL"));
    await user.type(within(sheet).getByLabelText("TTL"), "P2DT6H");
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    expect(puts()[0].headers.get("ttl")).toBe("P2DT6H");
  });

  it("asks before overwriting a key that exists, and sends nothing on Cancel", async () => {
    renderTab();
    const { user, sheet } = await addKey("zeta", "STRING", typeValue("new"));
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    const ask = await screen.findByRole("alertdialog", { name: "Overwrite “zeta”?" });
    expect(puts()).toHaveLength(0);
    await user.click(within(ask).getByRole("button", { name: "Cancel" }));
    expect(puts()).toHaveLength(0);
    // The form is still there, as typed.
    expect(within(sheet).getByLabelText("Value")).toHaveValue("new");

    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    await user.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Overwrite" }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    expect(puts()[0].body).toBe('"new"');
    // Overwriting was confirmed: the write is not create-only.
    expect(puts()[0].headers.get("if-none-match")).toBeNull();
  });

  it("asks before overwriting a key created after the list was read; Overwrite resends without If-None-Match", async () => {
    renderTab({ world: { createdMeanwhile: ["fresh"] } });
    const { user, sheet } = await addKey("fresh", "STRING", typeValue("mine"));
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    const ask = await screen.findByRole("alertdialog", { name: "A key named “fresh” was created meanwhile — overwrite?" });
    expect(puts()).toHaveLength(1);
    expect(puts()[0].headers.get("if-none-match")).toBe("*");
    // Not an error: the key is not saved yet, and the question says why.
    expect(within(sheet).queryByRole("alert")).not.toBeInTheDocument();
    expect(toast.success).not.toHaveBeenCalled();

    await user.click(within(ask).getByRole("button", { name: "Overwrite" }));
    await waitFor(() => expect(puts()).toHaveLength(2));
    expect(puts()[1].body).toBe('"mine"');
    expect(puts()[1].headers.get("if-none-match")).toBeNull();
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Add a key" })).not.toBeInTheDocument());
    expect(toast.success).toHaveBeenCalledWith("Saved the key “fresh”.");
  });

  it("keeps the form and sends nothing more when the created-meanwhile question is cancelled", async () => {
    renderTab({ world: { createdMeanwhile: ["fresh"] } });
    const { user, sheet } = await addKey("fresh", "STRING", typeValue("mine"));
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    const ask = await screen.findByRole("alertdialog", { name: /was created meanwhile/ });
    await user.click(within(ask).getByRole("button", { name: "Cancel" }));
    expect(puts()).toHaveLength(1);
    expect(screen.getByRole("dialog", { name: "Add a key" })).toBeInTheDocument();
    expect(within(sheet).getByLabelText("Value")).toHaveValue("mine");
  });
});

describe("inherited keys", () => {
  it("lists the parents' keys, the nearest parent winning, and marks the ones this namespace overrides", async () => {
    const user = userEvent.setup();
    renderTab({
      world: {
        // As the server sends them: deepest namespace first.
        inherited: [
          { ...kvEntry("shared", { type: "NUMBER" }), namespace: "company.team" },
          { ...kvEntry("zeta", { type: "STRING", description: "From the top" }), namespace: "company" },
        ],
      },
    });
    await screen.findByTestId("kv-table");
    await user.click(screen.getByRole("button", { name: "Inherited keys" }));
    const sheet = await screen.findByRole("dialog", { name: "Inherited KV" });
    const rows = await within(sheet).findAllByRole("row");
    expect(rows.slice(1).map((r) => r.getAttribute("data-key"))).toEqual(["shared", "zeta"]);
    const zeta = within(sheet).getByRole("row", { name: /zeta/ });
    expect(zeta).toHaveTextContent("Overridden by this namespace");
    expect(within(zeta).getByRole("link", { name: "company" })).toHaveAttribute(
      "href",
      `${legacyWorkflowsBase(KV_WS)}/namespaces/company/kv`,
    );
    expect(within(sheet).getByRole("row", { name: /shared/ })).not.toHaveTextContent("Overridden");
  });
});

describe("the inherited drawer's nearest-parent rule", () => {
  it("keeps the deepest namespace's copy of a key the parents both hold", async () => {
    const user = userEvent.setup();
    renderTab({
      world: {
        inherited: [
          { ...kvEntry("token", { type: "STRING", description: "team" }), namespace: "company.team" },
          { ...kvEntry("token", { type: "STRING", description: "top" }), namespace: "company" },
        ],
      },
    });
    await screen.findByTestId("kv-table");
    await user.click(screen.getByRole("button", { name: "Inherited keys" }));
    const sheet = await screen.findByRole("dialog", { name: "Inherited KV" });
    const rows = (await within(sheet).findAllByRole("row")).slice(1);
    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveTextContent("company.team");
    expect(rows[0]).toHaveTextContent("team");
    expect(rows[0]).not.toHaveTextContent("top");
  });
});

describe("a read-only viewer", () => {
  it("sees every key and value, with each write disabled and its reason shown", async () => {
    renderTab({ canManage: false });
    await screen.findByTestId("kv-table");
    const reason = "Legacy workflows are read-only. Build new jobs as pipelines.";
    const add = screen.getByRole("button", { name: "Add a key" });
    expect(add).toBeDisabled();
    expect(add).toHaveAccessibleDescription(reason);
    expect(screen.getByRole("button", { name: /^Delete selected/ })).toHaveAccessibleDescription(reason);
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();

    const user = await openRowMenu("alpha");
    expect(screen.getByRole("menuitem", { name: /^Edit/ })).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("menuitem", { name: /^Edit/ })).toHaveTextContent(reason);
    expect(screen.getByRole("menuitem", { name: /^Delete/ })).toHaveAttribute("aria-disabled", "true");
    await user.click(screen.getByRole("menuitem", { name: "View value" }));
    const sheet = await screen.findByRole("dialog", { name: "alpha" });
    expect(await within(sheet).findByLabelText("Value")).toHaveTextContent("12345678901234567890.10");
    expect(within(sheet).getByRole("button", { name: "Edit" })).toBeDisabled();
  });
});

describe("errors", () => {
  it("shows a refused namespace's message (an empty segment) and what to do", async () => {
    renderTab({
      world: {
        listReply: { status: 400, body: { error: "invalid input: namespace 'a..b' has an empty segment" } },
      },
    });
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("invalid input: namespace 'a..b' has an empty segment");
    expect(alert).toHaveTextContent(/cannot hold KV keys/);
    expect(screen.queryByTestId("kv-table")).not.toBeInTheDocument();
  });

  it("never composes a 500 body into the message", async () => {
    renderTab({ world: { listReply: { status: 500, body: { error: '{"error":"pq: boom"}' } } } });
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(`The KV keys could not be loaded: ${SERVER_ERROR_TEXT}`);
    expect(alert).not.toHaveTextContent("pq: boom");
  });

  it("replaces a raw 503 body with the shared sentence", async () => {
    renderTab({ world: { listReply: { status: 503, body: { error: "<html>503 Service Unavailable</html>" } } } });
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(`The KV keys could not be loaded: ${SERVER_ERROR_TEXT} The store is unavailable; try again in a moment.`);
    expect(alert).not.toHaveTextContent("html");
  });

  it("offers a retry when the store is unavailable", async () => {
    const user = userEvent.setup();
    renderTab({ world: { listReply: { status: 503, body: { error: "internal storage is not configured" } } } });
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("The KV keys could not be loaded: internal storage is not configured.");
    expect(alert).toHaveTextContent(/try again/i);
    await user.click(within(alert).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(requests.filter((r) => r.method === "GET").length).toBe(2));
  });

  it("shows a refused write's message in the drawer and keeps what was typed", async () => {
    renderTab({ world: { putReply: { status: 403, body: { error: "forbidden" } } } });
    const { user, sheet } = await addKey("fresh", "STRING", typeValue("kept"));
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    const alert = await within(sheet).findByRole("alert");
    expect(alert).toHaveTextContent("The key was not saved: forbidden.");
    expect(alert).toHaveTextContent("needs the workflow:manage permission");
    expect(within(sheet).getByLabelText("Value")).toHaveValue("kept");
    expect(within(sheet).getByLabelText("Key")).toHaveValue("fresh");
  });

  it("says when the server could not be reached", async () => {
    renderTab({ world: { putReply: new TypeError("Failed to fetch") } });
    const { user, sheet } = await addKey("fresh", "STRING", typeValue("x"));
    await user.click(within(sheet).getByRole("button", { name: "Save" }));
    expect(await within(sheet).findByRole("alert")).toHaveTextContent(
      "The key was not saved: the server could not be reached. Check your connection and try again.",
    );
  });

  it("shows a value that can no longer be read", async () => {
    renderTab({ world: { values: {} } });
    const user = await openRowMenu("zeta");
    await user.click(screen.getByRole("menuitem", { name: "View value" }));
    const sheet = await screen.findByRole("dialog", { name: "zeta" });
    expect(await within(sheet).findByRole("alert")).toHaveTextContent(
      "The value could not be read: No value found for key 'zeta' in namespace 'company.team.etl'. It may have been deleted or have expired; refresh the list.",
    );
  });
});

describe("a read-only viewer has no enabled write control", () => {
  it("keeps the add and delete controls disabled", async () => {
    renderTab({ canManage: false });
    await screen.findByTestId("kv-table");
    for (const name of [/^Add a key/, /^Delete selected/]) {
      for (const b of screen.getAllByRole("button", { name })) expect(b).toBeDisabled();
    }
  });
});
