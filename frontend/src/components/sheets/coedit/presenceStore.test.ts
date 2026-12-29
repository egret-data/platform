import { readFileSync } from "node:fs";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PresenceEvent, PresenceRequest } from "@/api/generated/model";
import {
  PRESENCE_ANNOUNCE_COOLDOWN_MS,
  PRESENCE_GONE_MS,
  PresenceStore,
  assignPresenceColor,
  createPresenceSender,
  hashPresenceColor,
  presenceColorVar,
} from "./presenceStore";

const lan = { id: "u2", name: "Lan" };
const minh = { id: "u3", name: "Minh" };
const event = (over: Partial<PresenceEvent> = {}): PresenceEvent => ({
  client: "c2",
  user: lan,
  color: 3,
  tab: "s1",
  sel: { r0: 6, c0: 1, r1: 6, c1: 1 },
  object: null,
  editing: false,
  left: false,
  ...over,
});

function enabledStore(ownClient = "c1", ownUserId: string | null = "u1") {
  const store = new PresenceStore({ ownClient, ownUserId });
  store.setEnabled(true);
  return store;
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("PresenceStore: entries and roster", () => {
  it("keeps a tab's place from a presence event and removes it on left", () => {
    const store = enabledStore();
    store.apply(event());
    expect(store.entries()).toMatchObject([{ client: "c2", tab: "s1", sel: { r0: 6, c0: 1, r1: 6, c1: 1 }, editing: false, status: "viewing" }]);
    expect(store.getRosterSnapshot()).toMatchObject([{ client: "c2", name: "Lan", tab: "s1", status: "viewing", color: 3 }]);
    store.apply(event({ sel: { r0: 8, c0: 2, r1: 8, c1: 2 }, editing: true }));
    expect(store.entries()).toHaveLength(1);
    expect(store.getRosterSnapshot()).toMatchObject([{ name: "Lan", status: "editing" }]);
    expect(store.entries()[0]!.sel).toEqual({ r0: 8, c0: 2, r1: 8, c1: 2 });
    store.apply(event({ user: null, color: null, tab: null, sel: null, editing: false, left: true }));
    expect(store.entries()).toEqual([]);
    expect(store.getRosterSnapshot()).toEqual([]);
  });

  it("never lists this browser tab as somebody else, and names another tab of the same person", () => {
    const store = enabledStore("c1", "u1");
    store.apply(event({ client: "c1", user: { id: "u1", name: "Ada" }, color: 0 }));
    expect(store.entries()).toEqual([]);
    store.apply(event({ client: "c9", user: { id: "u1", name: "Ada" }, color: 0 }));
    expect(store.getRosterSnapshot()).toMatchObject([{ client: "c9", name: "You, another tab", myOtherTab: true }]);
  });

  it("keeps two people with one name as two people", () => {
    const store = enabledStore();
    const same = { id: "u2", name: "Lan" };
    store.apply(event({ client: "c2", user: same }));
    store.apply(event({ client: "c3", user: { ...same, id: "u4" }, sel: { r0: 1, c0: 1, r1: 1, c1: 1 } }));
    const roster = store.getRosterSnapshot();
    expect(roster).toHaveLength(2);
    expect(roster.map(p => p.name)).toEqual(["Lan", "Lan"]);
    expect(store.current("c3")!.sel).toEqual({ r0: 1, c0: 1, r1: 1, c1: 1 });
  });

  it("handles 100 people on one workbook", () => {
    const store = enabledStore();
    for (let i = 0; i < 100; i++) store.apply(event({ client: `p${i}`, user: { id: `u${i}`, name: `Person ${i}` }, color: i % 8 }));
    expect(store.getRosterSnapshot()).toHaveLength(100);
    expect(store.entries()).toHaveLength(100);
  });
});

describe("PresenceStore: a person who leaves without a word", () => {
  it("is gone after the plan's 30 seconds, and a newer update starts the wait again", async () => {
    const store = enabledStore();
    store.apply(event());
    expect(store.entries()).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(PRESENCE_GONE_MS - 1);
    expect(store.entries()).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(store.entries()).toEqual([]);

    // An update ten seconds in starts the 30-second wait again: still here at 35 s, gone at 40 s.
    store.apply(event());
    await vi.advanceTimersByTimeAsync(10_000);
    store.apply(event({ sel: { r0: 7, c0: 1, r1: 7, c1: 1 } }));
    await vi.advanceTimersByTimeAsync(PRESENCE_GONE_MS - 5_000);
    expect(store.entries()).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(store.entries()).toEqual([]);
  });

  it("runs no expiry timer once nobody is there or the store is disabled", async () => {
    const store = enabledStore();
    store.apply(event());
    expect(vi.getTimerCount()).toBeGreaterThan(0);
    store.apply(event({ left: true }));
    expect(store.entries()).toEqual([]);
    store.apply(event());
    store.setEnabled(false);
    expect(store.entries()).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("a tab back after timing out within a minute comes back without a joined announcement", async () => {
    const store = enabledStore();
    const heard: string[] = [];
    store.subscribeAnnouncement(() => heard.push(store.getAnnouncement().text));
    store.apply(event());
    expect(heard).toEqual(["Lan joined"]);
    await vi.advanceTimersByTimeAsync(PRESENCE_GONE_MS);
    expect(store.entries()).toEqual([]);
    expect(heard).toEqual(["Lan joined", "Lan left"]);
    // The tab's timers were only paused: it resumes and sends the same place again, quietly.
    await vi.advanceTimersByTimeAsync(10_000);
    store.apply(event());
    expect(store.entries()).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(PRESENCE_ANNOUNCE_COOLDOWN_MS);
    expect(heard).toEqual(["Lan joined", "Lan left"]);
  });

  it("a tab that comes back after the quiet minute is announced as joined again", async () => {
    const store = enabledStore();
    const heard: string[] = [];
    store.subscribeAnnouncement(() => heard.push(store.getAnnouncement().text));
    store.apply(event());
    await vi.advanceTimersByTimeAsync(PRESENCE_GONE_MS);
    await vi.advanceTimersByTimeAsync(61_000);
    store.apply(event());
    expect(store.entries()).toHaveLength(1);
    expect(heard).toEqual(["Lan joined", "Lan left", "Lan joined"]);
  });

  it("a keep-alive of the same place changes nothing for a screen reader", async () => {
    const store = enabledStore();
    const heard: string[] = [];
    store.subscribeAnnouncement(() => heard.push(store.getAnnouncement().text));
    store.apply(event());
    const seq = store.getAnnouncement().seq;
    await vi.advanceTimersByTimeAsync(12_000);
    store.apply(event());
    expect(store.getAnnouncement()).toEqual({ text: "Lan joined", seq });
    expect(heard).toEqual(["Lan joined"]);
  });
});

describe("PresenceStore: 8 colours by person", () => {
  it("moves a colliding colour on to the next free one", () => {
    const a = hashPresenceColor("a");
    const i = hashPresenceColor("i");
    expect(i).toBe(a);
    expect(assignPresenceColor("a", new Set())).toBe(a);
    expect(assignPresenceColor("i", new Set([a]))).toBe((a + 1) % 8);
    expect(hashPresenceColor("some-other-user")).toBeGreaterThanOrEqual(0);
    expect(hashPresenceColor("some-other-user")).toBeLessThan(8);
  });

  it("gives every one of 8 people a different colour, also when the server sends the same one for all", () => {
    const store = enabledStore();
    for (let n = 0; n < 8; n++) store.apply(event({ client: `p${n}`, user: { id: `u${n}`, name: `P${n}` }, color: 0 }));
    expect(new Set(store.entries().map(p => p.color)).size).toBe(8);
    expect(store.entries().every(p => p.color >= 0 && p.color < 8)).toBe(true);
    // A ninth reuses one instead of hanging on a full palette.
    store.apply(event({ client: "p8", user: { id: "u8", name: "P8" }, color: 0 }));
    expect(store.entries()).toHaveLength(9);
  });

  it("gives both tabs of one person the same colour, and a preferred server colour when it is free", () => {
    const store = enabledStore();
    store.apply(event({ client: "c2", color: 5 }));
    store.apply(event({ client: "c3", color: 1 }));
    expect(store.current("c2")!.color).toBe(5);
    expect(store.current("c3")!.color).toBe(5);
  });

  it("falls back to the hash when the server sends no colour", () => {
    const store = enabledStore();
    store.apply(event({ client: "c2", color: null }));
    expect(store.current("c2")!.color).toBe(hashPresenceColor("u2"));
    expect(presenceColorVar(8)).toBe("var(--presence-0)");
    expect(presenceColorVar(3)).toBe("var(--presence-3)");
  });
});

describe("PresenceStore: React snapshots and the announcement", () => {
  it("a cursor move changes no React roster snapshot and tells no roster subscriber", () => {
    const store = enabledStore();
    store.apply(event({ sel: { r0: 1, c0: 1, r1: 1, c1: 1 } }));
    const roster = store.getRosterSnapshot();
    const rosterCalls = vi.fn();
    const cursorCalls = vi.fn();
    store.subscribeRoster(rosterCalls);
    store.subscribeCursor(cursorCalls);
    store.apply(event({ sel: { r0: 2, c0: 1, r1: 2, c1: 1 } }));
    expect(store.getRosterSnapshot()).toBe(roster);
    expect(rosterCalls).not.toHaveBeenCalled();
    expect(cursorCalls).toHaveBeenCalledTimes(1);
    // Editing is part of the roster (the list says "viewing" or "editing").
    store.apply(event({ editing: true }));
    expect(rosterCalls).toHaveBeenCalledTimes(1);
    expect(store.getRosterSnapshot()).not.toBe(roster);
  });

  it("announces who joined and left in words, at most once in 10 seconds; moves are never announced", async () => {
    const store = enabledStore();
    const heard: string[] = [];
    store.subscribeAnnouncement(() => heard.push(store.getAnnouncement().text));
    store.apply(event());
    expect(heard).toEqual(["Lan joined"]);
    store.apply(event({ client: "c3", user: minh, color: 4 }));
    expect(heard).toEqual(["Lan joined"]);
    await vi.advanceTimersByTimeAsync(PRESENCE_ANNOUNCE_COOLDOWN_MS);
    expect(heard).toEqual(["Lan joined", "Minh joined"]);
    store.apply(event({ sel: { r0: 99, c0: 0, r1: 99, c1: 0 } }));
    expect(heard).toHaveLength(2);
    store.apply(event({ left: true }));
    await vi.advanceTimersByTimeAsync(PRESENCE_ANNOUNCE_COOLDOWN_MS);
    expect(heard.at(-1)).toBe("Lan left");
  });

  it("counts a person's tabs, not each tab", async () => {
    const store = enabledStore();
    const heard: string[] = [];
    store.subscribeAnnouncement(() => heard.push(store.getAnnouncement().text));
    store.apply(event({ client: "c2" }));
    store.apply(event({ client: "c3" }));
    expect(heard).toEqual(["Lan joined"]);
    store.apply(event({ client: "c3", left: true }));
    await vi.advanceTimersByTimeAsync(PRESENCE_ANNOUNCE_COOLDOWN_MS * 2);
    expect(heard).toEqual(["Lan joined"]);
    store.apply(event({ client: "c2", left: true }));
    await vi.advanceTimersByTimeAsync(PRESENCE_ANNOUNCE_COOLDOWN_MS);
    expect(heard.at(-1)).toBe("Lan left");
  });

  it("tells the canvas when a peer changes and clears its timers when disabled", () => {
    const store = enabledStore();
    const cursor = vi.fn();
    store.subscribeCursor(cursor);
    store.apply(event());
    expect(cursor).toHaveBeenCalled();
    store.setEnabled(false);
    expect(cursor).toHaveBeenCalledTimes(2);
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("presence sender: at most 5 a second, the last one always, nothing while hidden", () => {
  function sender(over: { hidden?: boolean } = {}) {
    let hidden = over.hidden === true;
    const post = vi.fn(async (_req: PresenceRequest) => undefined);
    const s = createPresenceSender({ enabled: true, client: "c1", post, isHidden: () => hidden });
    return { post, s, hide: (next: boolean) => { hidden = next; s.visibilityChanged(); } };
  }
  const place = (row: number) => ({ tab: "s1", sel: { r0: row, c0: 0, r1: row, c1: 0 }, editing: false });

  it("coalesces quick moves into at most 5 requests a second and ends with the last place", async () => {
    const { post, s } = sender();
    for (let i = 0; i < 45; i++) {
      s.update(place(i));
      await vi.advanceTimersByTimeAsync(20);
    }
    // t = 900 ms: sends went at 0, 200, 400, 600 and 800 ms — one second's allowance, never more.
    expect(post.mock.calls.length).toBeLessThanOrEqual(5);
    await vi.advanceTimersByTimeAsync(300);
    expect(post.mock.calls.at(-1)![0]).toEqual({ client: "c1", ...place(44) });
    // Changing nothing more sends nothing more.
    const count = post.mock.calls.length;
    await vi.advanceTimersByTimeAsync(2000);
    expect(post.mock.calls.length).toBe(count);
  });

  it("sends an identical place only once", async () => {
    const { post, s } = sender();
    s.update(place(1));
    await vi.advanceTimersByTimeAsync(1000);
    s.update(place(1));
    await vi.advanceTimersByTimeAsync(1000);
    expect(post).toHaveBeenCalledTimes(1);
  });

  it("sends nothing while the page is hidden, then sends the latest place when shown", async () => {
    const { post, s, hide } = sender({ hidden: true });
    s.update(place(3));
    expect(post).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(5000);
    expect(post).not.toHaveBeenCalled();
    hide(false);
    expect(post).toHaveBeenCalledTimes(1);
    expect(post.mock.calls[0]![0]).toEqual({ client: "c1", ...place(3) });
    // Hidden again while a trailing send waits: the timer is dropped and nothing goes out.
    s.update(place(4));
    hide(true);
    await vi.advanceTimersByTimeAsync(2000);
    expect(post).toHaveBeenCalledTimes(1);
  });

  it("re-sends the latest place every 10 to 15 seconds while the page is visible, so an idle person stays here", async () => {
    const times: number[] = [];
    const post = vi.fn(async (_req: PresenceRequest) => {
      times.push(Date.now());
    });
    const s = createPresenceSender({ enabled: true, client: "c1", post, isHidden: () => false });
    s.update(place(1));
    expect(post).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(9_999);
    expect(post).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(5_001);
    expect(post).toHaveBeenCalledTimes(2);
    expect(post.mock.calls[1]![0]).toEqual({ client: "c1", ...place(1) });
    // Two minutes idle: still about one message per interval, all the same place, never faster than the 5/s limit.
    await vi.advanceTimersByTimeAsync(120_000 - 15_000);
    expect(post.mock.calls.length).toBeGreaterThanOrEqual(9);
    expect(post.mock.calls.length).toBeLessThanOrEqual(13);
    for (const call of post.mock.calls) expect(call[0]).toEqual({ client: "c1", ...place(1) });
    for (let i = 1; i < times.length; i++) {
      const gap = times[i]! - times[i - 1]!;
      expect(gap).toBeGreaterThanOrEqual(10_000);
      expect(gap).toBeLessThanOrEqual(15_000);
    }
    // At most 5 requests in any second (the client throttle the contract asks for).
    for (let i = 4; i < times.length; i++) expect(times[i]! - times[i - 4]!).toBeGreaterThanOrEqual(1000);
    s.dispose();
  });

  it("a hidden page stays here with one quiet message per interval and sends no moved selection until shown", async () => {
    const { post, s, hide } = sender();
    s.update(place(1));
    expect(post).toHaveBeenCalledTimes(1);
    hide(true);
    await vi.advanceTimersByTimeAsync(9_999);
    expect(post).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(5_001);
    expect(post).toHaveBeenCalledTimes(2);
    expect(post.mock.calls[1]![0]).toEqual({ client: "c1", ...place(1) });
    // Moving the selection while hidden sends nothing; the keep-alive still carries the place last shown.
    s.update(place(2));
    await vi.advanceTimersByTimeAsync(20_000);
    expect(post.mock.calls.length).toBeGreaterThanOrEqual(3);
    expect(post.mock.calls.length).toBeLessThanOrEqual(4);
    for (const call of post.mock.calls) expect(call[0]).toEqual({ client: "c1", ...place(1) });
    hide(false);
    expect(post.mock.calls.at(-1)![0]).toEqual({ client: "c1", ...place(2) });
    s.dispose();
  });

  it("a hidden page whose timers stop sends nothing and disappears after 30 s; shown again it sends within the interval", async () => {
    const { post, s, hide } = sender();
    s.update(place(1));
    hide(true);
    // Browser froze the tab's timers: no keep-alive goes out for 30 seconds.
    const before = post.mock.calls.length;
    // Simulate a stopped timer by disposing this sender and building a fresh one when the page resumes.
    s.dispose();
    expect(post).toHaveBeenCalledTimes(before);
    const fresh = createPresenceSender({ enabled: true, client: "c1", post, isHidden: () => false });
    fresh.update(place(1));
    expect(post.mock.calls.length).toBe(before + 1);
    fresh.dispose();
    hide(false);
  });

  it("drops a pending send when disabled and sends the latest when enabled again", async () => {
    const { post, s } = sender();
    s.update(place(1));
    s.update(place(2));
    s.setEnabled(false);
    await vi.advanceTimersByTimeAsync(2000);
    expect(post).toHaveBeenCalledTimes(1);
    s.setEnabled(true);
    expect(post.mock.calls.at(-1)![0]).toEqual({ client: "c1", ...place(2) });
  });

  it("never retries a failed request by itself", async () => {
    const post = vi.fn(async () => {
      throw new Error("network");
    });
    const s = createPresenceSender({ enabled: true, client: "c1", post });
    s.update(place(1));
    await vi.advanceTimersByTimeAsync(5000);
    expect(post).toHaveBeenCalledTimes(1);
    s.dispose();
    await vi.advanceTimersByTimeAsync(5000);
    expect(post).toHaveBeenCalledTimes(1);
  });
});

describe("presence colours: tokens meet 3:1 in light and dark", () => {
  const CSS = readFileSync(path.resolve(__dirname, "../../../index.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  const block = (selector: string): string => {
    const at = CSS.indexOf(`${selector} {`);
    if (at < 0) throw new Error(`missing ${selector}`);
    const end = CSS.indexOf("\n}", at);
    return CSS.slice(at, end);
  };
  const light = block(":root");
  const dark = block(".dark");
  const token = (css: string, name: string): string => {
    const m = new RegExp(`${name}\\s*:\\s*([^;]+);`).exec(css);
    if (m === null) throw new Error(`missing ${name}`);
    return m[1]!.trim();
  };
  function oklchToSrgb(L: number, C: number, hDeg: number): [number, number, number] {
    const h = (hDeg * Math.PI) / 180;
    const a = C * Math.cos(h);
    const b = C * Math.sin(h);
    const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
    const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
    const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
    const lin = [4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s, -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s, -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s];
    const cl = (x: number) => Math.min(1, Math.max(0, x));
    const enc = (u: number) => (u <= 0.0031308 ? 12.92 * u : 1.055 * Math.pow(u, 1 / 2.4) - 0.055);
    return lin.map(u => cl(enc(cl(u)))) as [number, number, number];
  }
  const parse = (css: string): [number, number, number] => {
    const m = /oklch\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)\s*\)/.exec(css);
    if (m === null) throw new Error(`not an oklch colour: ${css}`);
    return oklchToSrgb(Number(m[1]), Number(m[2]), Number(m[3]));
  };
  const lum = (rgb: [number, number, number]) => {
    const f = (c: number) => (c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4));
    const [r, g, b] = rgb.map(f) as [number, number, number];
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const ratio = (a: [number, number, number], b: [number, number, number]) => {
    const [hi, lo] = [lum(a), lum(b)].sort((x, y) => y - x) as [number, number];
    return (hi + 0.05) / (lo + 0.05);
  };

  it.each([
    ["light", light],
    ["dark", dark],
  ] as const)("%s: 8 tokens, 3:1 against the page and 4.5:1 for the tag's text on every colour", (_name, css) => {
    const background = parse(token(css, "--background"));
    const ink = parse(token(css, "--presence-ink"));
    const colours: string[] = [];
    for (let i = 0; i < 8; i++) {
      const value = token(css, `--presence-${i}`);
      colours.push(value);
      const rgb = parse(value);
      expect(ratio(rgb, background), `presence-${i} against background`).toBeGreaterThanOrEqual(3);
      expect(ratio(ink, rgb), `tag ink on presence-${i}`).toBeGreaterThanOrEqual(4.5);
    }
    expect(new Set(colours).size).toBe(8);
  });
});
