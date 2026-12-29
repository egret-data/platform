import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PresenceEvent } from "@/api/generated/model";
import { PresenceStore } from "./presenceStore";
import { PresenceAvatars, presenceInitials } from "./PresenceAvatars";

const TABS = [
  { key: "s1", name: "Sales" },
  { key: "s2", name: "Plan" },
];

const event = (over: Partial<PresenceEvent> = {}): PresenceEvent => ({
  client: "c2",
  user: { id: "u2", name: "Lan" },
  color: 3,
  tab: "s1",
  sel: { r0: 1, c0: 1, r1: 1, c1: 1 },
  object: null,
  editing: false,
  left: false,
  ...over,
});

function makeStore(ownUserId: string | null = "u1"): PresenceStore {
  const store = new PresenceStore({ ownClient: "c1", ownUserId });
  store.setEnabled(true);
  return store;
}

const stores: PresenceStore[] = [];
function trackedStore(ownUserId: string | null = "u1"): PresenceStore {
  const store = makeStore(ownUserId);
  stores.push(store);
  return store;
}

function mount(store: PresenceStore | null, onGoTo = vi.fn(), activeTab = "s1") {
  const roster = store === null ? [] : store.getRosterSnapshot();
  const view = render(<PresenceAvatars store={store} roster={roster} tabs={TABS} activeTab={activeTab} onGoTo={onGoTo} />);
  return { ...view, onGoTo, roster };
}

beforeEach(() => {
  vi.useRealTimers();
});
afterEach(() => {
  for (const store of stores.splice(0)) store.dispose();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("PresenceAvatars: who else is here", () => {
  it("shows nothing at all when the store is off (null)", () => {
    const { container } = mount(null);
    expect(container.firstChild).toBeNull();
  });

  it("has a quiet live region before anyone joins, and no avatar button", () => {
    const store = trackedStore();
    const { container } = mount(store);
    const live = container.querySelector('[data-name="presence-announce"]');
    expect(live).not.toBeNull();
    expect(live!.getAttribute("role")).toBe("status");
    expect(live!.getAttribute("aria-live")).toBe("polite");
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("shows up to 5 avatars and +3 for 8 people, with initials and a title, as one tab stop", () => {
    const store = trackedStore();
    const names = ["Lan", "Minh", "An", "Binh", "Chi", "Dung", "Ech", "Frog"];
    names.forEach((name, i) => store.apply(event({ client: `p${i}`, user: { id: `v${i}`, name }, color: i % 8 })));
    const { container } = mount(store);
    const trigger = screen.getByRole("button", { name: "8 people here" });
    expect(trigger).toHaveAttribute("aria-haspopup", "dialog");
    const avatars = [...container.querySelectorAll<HTMLElement>("[data-presence-avatar]")];
    expect(avatars).toHaveLength(5);
    expect(avatars.map(a => a.textContent)).toEqual(["L", "M", "A", "B", "C"]);
    expect(avatars[0]!.getAttribute("title")).toBe("Lan (viewing)");
    expect(avatars[0]!.getAttribute("aria-hidden")).toBe("true");
    expect(avatars[0]!.style.backgroundColor).toBe("var(--presence-0)");
    expect(avatars[0]!.style.color).toBe("var(--presence-ink)");
    expect(screen.getByText("+3")).toHaveClass("max-sm:hidden");
    // One tab stop: the trigger button; the avatars are not controls.
    expect(screen.getAllByRole("button")).toHaveLength(1);
    expect(container.querySelectorAll("[tabindex]")).toHaveLength(0);
  });

  it("lists names, sheet and viewing/editing; clicking a person goes to their cell from the live store", async () => {
    const store = trackedStore();
    store.apply(event({ client: "c2", sel: { r0: 1, c0: 1, r1: 1, c1: 1 } }));
    store.apply(event({ client: "c3", user: { id: "u3", name: "Minh" }, color: 4, tab: "s2", sel: null, editing: true }));
    const snapshot = store.getRosterSnapshot();
    // Lan moves after the roster snapshot was taken: the list renders no news for a cursor move, but the click must go
    // to where Lan is now.
    store.apply(event({ client: "c2", sel: { r0: 9, c0: 2, r1: 9, c1: 2 } }));
    expect(store.getRosterSnapshot()).toBe(snapshot);
    const u = userEvent.setup();
    const { onGoTo } = mount(store);
    await u.click(screen.getByRole("button", { name: "2 people here" }));
    const list = await screen.findByRole("list", { name: "People here" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("Lan");
    expect(rows[0]).toHaveTextContent("Sales");
    expect(rows[0]).toHaveTextContent("viewing");
    expect(rows[1]).toHaveTextContent("Minh");
    expect(rows[1]).toHaveTextContent("Plan");
    expect(rows[1]).toHaveTextContent("editing");
    await u.click(within(list).getByRole("button", { name: /Lan/ }));
    expect(onGoTo).toHaveBeenCalledWith(expect.objectContaining({ client: "c2", sel: { r0: 9, c0: 2, r1: 9, c1: 2 } }));
    expect(screen.queryByRole("list", { name: "People here" })).toBeNull();
  });

  it("shows two people with one name as two rows, each going to their own place", async () => {
    const store = trackedStore();
    store.apply(event({ client: "c2", sel: { r0: 1, c0: 1, r1: 1, c1: 1 } }));
    store.apply(event({ client: "c3", user: { id: "u4", name: "Lan" }, color: 5, sel: { r0: 4, c0: 0, r1: 4, c1: 0 } }));
    const u = userEvent.setup();
    const { onGoTo } = mount(store);
    await u.click(screen.getByRole("button", { name: "2 people here" }));
    const list = await screen.findByRole("list", { name: "People here" });
    const rows = within(list).getAllByRole("button", { name: /Lan/ });
    expect(rows).toHaveLength(2);
    await u.click(rows[0]!);
    await u.click(screen.getByRole("button", { name: "2 people here" }));
    await u.click((await screen.findByRole("list", { name: "People here" })).querySelectorAll("button")[1]!);
    expect(onGoTo.mock.calls.map(c => c[0].client)).toEqual(["c2", "c3"]);
  });

  it("handles 100 people: 5 avatars, +95, and all 100 in the list", async () => {
    const store = trackedStore();
    for (let i = 0; i < 100; i++) store.apply(event({ client: `p${i}`, user: { id: `u${i}`, name: `Person ${i}` }, color: i % 8 }));
    const u = userEvent.setup();
    const { container } = mount(store);
    expect(container.querySelectorAll("[data-presence-avatar]")).toHaveLength(5);
    expect(screen.getByText("+95")).toBeInTheDocument();
    await u.click(screen.getByRole("button", { name: "100 people here" }));
    const list = await screen.findByRole("list", { name: "People here" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(100);
  });

  it("names this person's other tab 'You, another tab'", async () => {
    const store = trackedStore("u1");
    store.apply(event({ client: "c9", user: { id: "u1", name: "Ada" }, color: 0 }));
    const u = userEvent.setup();
    const { container } = mount(store);
    const avatar = container.querySelector<HTMLElement>("[data-presence-avatar]")!;
    expect(avatar.textContent).toBe("Y");
    expect(avatar.getAttribute("title")).toBe("You, another tab (viewing)");
    await u.click(screen.getByRole("button", { name: "1 person here" }));
    const list = await screen.findByRole("list", { name: "People here" });
    expect(within(list).getByText("You, another tab")).toBeInTheDocument();
  });

  it("renders a name as text, never as HTML", async () => {
    const store = trackedStore();
    const hostile = '<img src=x onerror="window.__xss=1">';
    store.apply(event({ user: { id: "u2", name: hostile } }));
    const u = userEvent.setup();
    const { container } = mount(store);
    await u.click(screen.getByRole("button", { name: "1 person here" }));
    const list = await screen.findByRole("list", { name: "People here" });
    expect(within(list).getByText(hostile)).toBeInTheDocument();
    expect(container.querySelector("img")).toBeNull();
    expect((window as { __xss?: number }).__xss).toBeUndefined();
  });

  it("initials come from the name, and 'Your, another tab' shows Y", () => {
    expect(presenceInitials("Lan")).toBe("L");
    expect(presenceInitials("Lan Minh")).toBe("LM");
    expect(presenceInitials("  ")).toBe("?");
  });
});

describe("PresenceAvatars: what a screen reader hears", () => {
  it("announces joins and leaves at most once in 10 seconds; cursor moves are silent", async () => {
    vi.useFakeTimers();
    const store = trackedStore();
    const { container } = mount(store);
    const live = () => container.querySelector('[data-name="presence-announce"]')!;
    act(() => {
      store.apply(event({ client: "c2" }));
    });
    expect(live().textContent).toBe("Lan joined");
    act(() => {
      store.apply(event({ client: "c3", user: { id: "u3", name: "Minh" }, color: 4 }));
    });
    expect(live().textContent).toBe("Lan joined");
    expect(container.querySelector('[data-name="presence-announce"]')!.getAttribute("aria-live")).toBe("polite");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    expect(live().textContent).toBe("Minh joined");
    act(() => {
      store.apply(event({ client: "c2", sel: { r0: 50, c0: 0, r1: 50, c1: 0 } }));
    });
    expect(live().textContent).toBe("Minh joined");
    act(() => {
      store.apply(event({ client: "c2", left: true }));
    });
    expect(live().textContent).toBe("Minh joined");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    expect(live().textContent).toBe("Lan left");
  });
});
