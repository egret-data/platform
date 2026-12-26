import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { installKeymapScreen, openPlan, perms, renderScreen, server } from "./keymapHarness";

vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? perms.current.has(p) : p.some(x => perms.current.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

installKeymapScreen();

const PARTIAL = { code: "point_partial", message: "Part of this data is newer than the last refresh." };
const STALE = { code: "stale_refs", message: "2 settings refer to columns that are no longer in sales.orders." };
/** The next opens answer with these notes. */
const openWith = (...replies: { code: string; message: string }[][]) => {
  const real = server.handle.bind(server);
  let n = 0;
  server.handle = (method, url, body, headers) => {
    const reply = real(method, url, body, headers);
    if (method !== "POST" || !url.endsWith("/open") || reply.status !== 200) return reply;
    return { ...reply, body: { ...(reply.body as object), warnings: replies[Math.min(n++, replies.length - 1)] } };
  };
};
/** A sheet tab "Plan" after the data tab, which stays the one shown first. */
const addPlan = () => server.workbook.doc.tabs!.push({ key: "t3", name: "Plan", kind: "sheet", content: "c-plan" });
const settle = () => act(async () => void (await new Promise(r => setTimeout(r, 80))));
/** Sorts the data tab by its first column from the header menu, and waits for the new session's open. */
const sortFirstColumn = async (item = /Sort A/) => {
  const grid = document.querySelector<HTMLElement>("canvas[data-testid='data-grid-canvas']")!;
  const before = server.opens;
  act(() => grid.focus());
  fireEvent.keyDown(grid, { key: "ArrowDown", code: "ArrowDown" });
  fireEvent.keyDown(grid, { key: "F10", code: "F10", shiftKey: true });
  fireEvent.click(await screen.findByRole("menuitem", { name: item }));
  await waitFor(() => expect(server.opens).toBeGreaterThan(before));
  await settle();
};
const dataTabShown = () => waitFor(() => expect(document.querySelector("canvas[data-testid='data-grid-canvas']")).not.toBeNull());
const strip = () => document.querySelector<HTMLElement>('[data-name="open-notices"]')!;

describe("notices about the data a tab opened with", () => {
  it("a data tab shows the server's sentences above the grid, the same one once, in a live region that was there before", async () => {
    let release = () => {};
    server.delay = (_m, path) => (path.endsWith("/open") ? new Promise<void>(r => (release = r)) : null);
    openWith([PARTIAL, STALE, { ...PARTIAL }]);
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(strip()).not.toBeNull());
    // A screen reader reads what is added to a live region that is already on the page.
    const region = strip();
    expect(region).toHaveAttribute("aria-live", "polite");
    expect(region).toBeEmptyDOMElement();
    await waitFor(() => expect(server.requests.some(r => r.path.endsWith("/open"))).toBe(true));
    act(() => release());
    await waitFor(() => expect(within(region).getAllByRole("listitem").map(li => li.textContent)).toEqual([PARTIAL.message, STALE.message]));
    expect(strip()).toBe(region);
  });

  it("Dismiss hides them for this open; opening the tab again shows them again", async () => {
    openWith([PARTIAL]);
    await openPlan();
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
    // A real click takes the focus to the button first; it does not fall off the page with it.
    await userEvent.click(within(strip()).getByRole("button", { name: "Dismiss" }));
    expect(strip()).toBeEmptyDOMElement();
    await waitFor(() => expect(document.querySelector('[data-name="sheet-tab-grid"]')!.contains(document.activeElement)).toBe(true));
    fireEvent.click(screen.getByRole("tab", { name: /Before/ }));
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
  });

  it("nothing to say: nothing shown; and one tab's notices never show on the next", async () => {
    openWith([PARTIAL], []);
    await openPlan();
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
    fireEvent.click(screen.getByRole("tab", { name: /Before/ }));
    expect(strip()).toBeEmptyDOMElement();
    await waitFor(() => expect(server.openedTabs.at(-1)).toBe("t8"));
    await act(async () => void (await new Promise(r => setTimeout(r, 30))));
    expect(strip()).toBeEmptyDOMElement();
  });

  it("a data tab whose session expired and was opened again quietly shows what the new open says", async () => {
    openWith([], [STALE]);
    server.onWindow = call => (call === 1 ? { status: 410, body: { error: "gone", code: "session_expired" } } : null);
    renderScreen();
    await waitFor(() => expect(server.opens).toBe(2));
    await waitFor(() => expect(strip()).toHaveTextContent(STALE.message));
  });

  it("a slow open of the tab left behind does not wipe the notice of the tab on screen", async () => {
    addPlan();
    let release = () => {};
    server.delay = (_m, path) => (path.endsWith("/open") && !path.includes("/tabs/t3/") ? new Promise<void>(r => (release = r)) : null);
    // Asked first, answered last: the data tab has nothing to say, the sheet tab does.
    openWith([], [PARTIAL]);
    renderScreen();
    fireEvent.click(await screen.findByRole("tab", { name: /Plan/ }));
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
    expect(server.openedTabs.at(-1)).toBe("t3");
    act(() => release());
    await settle();
    expect(strip()).toHaveTextContent(PARTIAL.message);
  });

  it("a late first open of the tab on screen, asked before a tab switch and back, does not replace what the current open says", async () => {
    addPlan();
    let release = () => {};
    let dataOpens = 0;
    server.delay = (_m, path) => (path.endsWith("/open") && !path.includes("/tabs/t3/") && dataOpens++ === 0 ? new Promise<void>(r => (release = r)) : null);
    // The first open of the data tab answers last, with nothing to say; the later one (after Plan and back) has a notice.
    openWith([], [], [PARTIAL]);
    renderScreen();
    fireEvent.click(await screen.findByRole("tab", { name: /Plan/ }));
    await waitFor(() => expect(server.openedTabs.at(-1)).toBe("t3"));
    fireEvent.click(screen.getAllByRole("tab").find(t => !/Plan/.test(t.textContent ?? ""))!);
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
    act(() => release());
    await settle();
    expect(strip()).toHaveTextContent(PARTIAL.message);
  });

  it("a tab that fails to open again shows no notice of its earlier open, even when the tab between never answered", async () => {
    addPlan();
    server.delay = (_m, path) => (path.endsWith("/tabs/t3/open") ? new Promise<void>(() => {}) : null);
    openWith([PARTIAL]);
    renderScreen();
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
    server.onOpen = () => ({ status: 500, body: { error: "boom", code: "internal" } });
    fireEvent.click(screen.getByRole("tab", { name: /Plan/ }));
    fireEvent.click(screen.getAllByRole("tab").find(t => !/Plan/.test(t.textContent ?? ""))!);
    await screen.findByRole("alert");
    expect(strip()).toBeEmptyDOMElement();
  });

  it("a dismissed notice stays hidden through a sort, and is back when the tab is opened again", async () => {
    addPlan();
    openWith([PARTIAL]);
    renderScreen();
    await dataTabShown();
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
    await userEvent.click(within(strip()).getByRole("button", { name: "Dismiss" }));
    await sortFirstColumn();
    expect(strip()).toBeEmptyDOMElement();
    fireEvent.click(screen.getByRole("tab", { name: /Plan/ }));
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
    fireEvent.click(screen.getAllByRole("tab").find(t => !/Plan/.test(t.textContent ?? ""))!);
    expect(strip()).toBeEmptyDOMElement();
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
  });

  it("Data → Refresh opens the tab again: a dismissed notice is back", async () => {
    openWith([PARTIAL]);
    renderScreen();
    await dataTabShown();
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
    await userEvent.click(within(strip()).getByRole("button", { name: "Dismiss" }));
    expect(strip()).toBeEmptyDOMElement();
    const before = server.opens;
    await userEvent.click(screen.getByRole("menuitem", { name: "Data" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Refresh" }));
    await waitFor(() => expect(server.opens).toBeGreaterThan(before));
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
  });

  it("Data → Refresh does not show the old notice again while the new open is on its way", async () => {
    openWith([PARTIAL], []);
    renderScreen();
    await dataTabShown();
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
    await userEvent.click(within(strip()).getByRole("button", { name: "Dismiss" }));
    const before = server.opens;
    await userEvent.click(screen.getByRole("menuitem", { name: "Data" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Refresh" }));
    expect(strip()).toBeEmptyDOMElement();
    await waitFor(() => expect(server.opens).toBeGreaterThan(before));
    expect(strip()).toBeEmptyDOMElement();
  });

  it("Dismiss on a data tab hands the focus to its grid", async () => {
    openWith([PARTIAL]);
    renderScreen();
    await dataTabShown();
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
    await userEvent.click(within(strip()).getByRole("button", { name: "Dismiss" }));
    await waitFor(() => expect(document.activeElement).toBe(document.querySelector("canvas[data-testid='data-grid-canvas']")));
  });

  it("after Dismiss, a notice with another code still shows, alone; dismissing it hides both", async () => {
    openWith([PARTIAL], [PARTIAL, STALE]);
    renderScreen();
    await dataTabShown();
    await waitFor(() => expect(strip()).toHaveTextContent(PARTIAL.message));
    await userEvent.click(within(strip()).getByRole("button", { name: "Dismiss" }));
    await sortFirstColumn();
    expect(within(strip()).getAllByRole("listitem").map(li => li.textContent)).toEqual([STALE.message]);
    await userEvent.click(within(strip()).getByRole("button", { name: "Dismiss" }));
    await sortFirstColumn(/Sort Z/);
    expect(strip()).toBeEmptyDOMElement();
  });
});
