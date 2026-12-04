import { describe, expect, it } from "vitest";
import { EMPTY_OPEN_FILES, isDirty, openFilesReducer as r, type OpenFilesAction, type OpenFilesState } from "../openFiles";
import { bufferKey, clearBuffer, clearDbtStorage, listBufferedPaths, pruneBuffers, readBuffer, writeBuffer } from "../buffers";
import { mergeLogLines, parseSseChunk } from "../sse";

const run = (...actions: OpenFilesAction[]): OpenFilesState => actions.reduce(r, EMPTY_OPEN_FILES);
const load = (path: string, content = "select 1", sha = "s1"): OpenFilesAction => ({ type: "loaded", path, content, sha, binary: false });

describe("open files", () => {
  it("opens a path once and re-activates it", () => {
    const s = run({ type: "open", path: "a.sql" }, { type: "open", path: "b.sql" }, { type: "open", path: "a.sql" });
    expect(s.tabs.map((t) => t.path)).toEqual(["a.sql", "b.sql"]);
    expect(s.active).toBe("a.sql");
  });
  it("is dirty only when the text differs from what the server has", () => {
    let s = run({ type: "open", path: "a.sql" }, load("a.sql"));
    expect(isDirty(s.tabs[0])).toBe(false);
    s = r(s, { type: "edit", path: "a.sql", text: "select 2" });
    expect(isDirty(s.tabs[0])).toBe(true);
    s = r(s, { type: "edit", path: "a.sql", text: "select 1" });
    expect(isDirty(s.tabs[0])).toBe(false);
  });
  it("takes the new sha on save so the next save is based on it", () => {
    let s = run({ type: "open", path: "a.sql" }, load("a.sql"), { type: "edit", path: "a.sql", text: "x" });
    s = r(s, { type: "saved", path: "a.sql", text: "x", sha: "s2" });
    expect(s.tabs[0]).toMatchObject({ saved: "x", baseSha: "s2" });
    expect(isDirty(s.tabs[0])).toBe(false);
  });
  it("keeps typing that happened while the save was in flight", () => {
    let s = run({ type: "open", path: "a.sql" }, load("a.sql"), { type: "edit", path: "a.sql", text: "x" });
    s = r(s, { type: "edit", path: "a.sql", text: "xy" });
    s = r(s, { type: "saved", path: "a.sql", text: "x", sha: "s2" });
    expect(s.tabs[0].text).toBe("xy");
    expect(isDirty(s.tabs[0])).toBe(true);
  });
  it("restores stored edits with the sha they were made from, so a stale one meets a 409", () => {
    const s = run({ type: "open", path: "a.sql" }, { type: "loaded", path: "a.sql", content: "new on server", sha: "s9", binary: false, restored: { text: "my edit", base: "s1" } });
    expect(s.tabs[0]).toMatchObject({ text: "my edit", saved: "new on server", baseSha: "s1" });
    expect(isDirty(s.tabs[0])).toBe(true);
  });
  it("discard drops the edits and takes the server's text and sha", () => {
    let s = run({ type: "open", path: "a.sql" }, load("a.sql"), { type: "edit", path: "a.sql", text: "mine" });
    s = r(s, { type: "discard", path: "a.sql", content: "theirs", sha: "s5" });
    expect(s.tabs[0]).toMatchObject({ text: "theirs", baseSha: "s5" });
  });
  it("never marks a binary file dirty and ignores edits to it", () => {
    let s = run({ type: "open", path: "i.png" }, { type: "loaded", path: "i.png", content: "AAA", sha: "s", binary: true });
    s = r(s, { type: "edit", path: "i.png", text: "BBB" });
    expect(isDirty(s.tabs[0])).toBe(false);
    expect(s.tabs[0].text).toBe("AAA");
  });
  it("closing the active tab opens its right neighbour, else its left", () => {
    const base = run({ type: "open", path: "a" }, { type: "open", path: "b" }, { type: "open", path: "c" });
    expect(r(r(base, { type: "activate", path: "b" }), { type: "close", path: "b" }).active).toBe("c");
    expect(r(base, { type: "close", path: "c" }).active).toBe("b");
    expect(r(base, { type: "close", path: "a" }).active).toBe("c");
    expect(r(run({ type: "open", path: "a" }), { type: "close", path: "a" }).active).toBeNull();
  });
  it("closing a background tab keeps the active one", () => {
    const base = run({ type: "open", path: "a" }, { type: "open", path: "b" });
    expect(r(base, { type: "close", path: "a" }).active).toBe("b");
  });
  it("renames a file's tab, and every tab under a renamed folder", () => {
    const s = run({ type: "open", path: "models/a.sql" }, { type: "open", path: "models/sub/b.sql" }, { type: "open", path: "models2/c.sql" });
    const out = r(s, { type: "renamed", from: "models", to: "marts" });
    expect(out.tabs.map((t) => t.path)).toEqual(["marts/a.sql", "marts/sub/b.sql", "models2/c.sql"]);
    expect(out.active).toBe("models2/c.sql");
  });
  it("closes the tabs of a deleted folder and only those", () => {
    const s = run({ type: "open", path: "models/a.sql" }, { type: "open", path: "models2/c.sql" });
    expect(r(s, { type: "removed", path: "models" }).tabs.map((t) => t.path)).toEqual(["models2/c.sql"]);
  });
});

describe("stored buffers", () => {
  it("round-trips, lists by project and branch, and clears", () => {
    localStorage.clear();
    const k1 = bufferKey("u1", "ws", "p1", "main", "models/a.sql");
    writeBuffer(k1, { text: "select 1", base: "abc" });
    writeBuffer(bufferKey("u1", "ws", "p1", "dev", "other.sql"), { text: "x", base: null });
    writeBuffer(bufferKey("u2", "ws", "p1", "main", "theirs.sql"), { text: "y", base: null });
    expect(readBuffer(k1)).toMatchObject({ text: "select 1", base: "abc" });
    expect(listBufferedPaths("u1", "ws", "p1", "main")).toEqual(["models/a.sql"]);
    clearBuffer(k1);
    expect(readBuffer(k1)).toBeNull();
  });
  it("reads a corrupt entry as nothing", () => {
    localStorage.setItem("egret:dbt:buffer:u:ws:p:b:x", "{oops");
    expect(readBuffer("egret:dbt:buffer:u:ws:p:b:x")).toBeNull();
  });
  it("keeps one user's buffers apart from another's", () => {
    localStorage.clear();
    writeBuffer(bufferKey("u1", "ws", "p", "main", "a.sql"), { text: "mine", base: null });
    expect(readBuffer(bufferKey("u2", "ws", "p", "main", "a.sql"))).toBeNull();
  });
  it("clearDbtStorage drops every dbt key and nothing else", () => {
    localStorage.clear();
    writeBuffer(bufferKey("u1", "ws", "p", "main", "a.sql"), { text: "x", base: null });
    localStorage.setItem("egret:dbt:command-history:u1", '["dbt run"]');
    localStorage.setItem("egret-theme", "dark");
    clearDbtStorage();
    expect(localStorage.length).toBe(1);
    expect(localStorage.getItem("egret-theme")).toBe("dark");
  });
  it("pruneBuffers drops only buffers older than the limit", () => {
    localStorage.clear();
    const old = bufferKey("u1", "ws", "p", "main", "old.sql");
    const fresh = bufferKey("u1", "ws", "p", "main", "fresh.sql");
    writeBuffer(old, { text: "x", base: null });
    writeBuffer(fresh, { text: "y", base: null });
    pruneBuffers(1000, Date.now() + 5000); // both look 5s old...
    expect(readBuffer(old)).toBeNull();
    writeBuffer(fresh, { text: "y", base: null });
    pruneBuffers(1000, Date.now());
    expect(readBuffer(fresh)).not.toBeNull();
  });
});

describe("SSE log parsing", () => {
  const ev = (seq: number, message: string) => `data: ${JSON.stringify({ seq, ts: "t", level: "info", message })}\n\n`;
  it("parses whole events and carries a split one into the next chunk", () => {
    const whole = ev(1, "a") + ev(2, "b");
    const cut = whole.length - 5;
    const first = parseSseChunk(whole.slice(0, cut));
    expect(first.lines.map((l) => l.seq)).toEqual([1]);
    const second = parseSseChunk(first.rest + whole.slice(cut));
    expect(second.lines.map((l) => l.seq)).toEqual([2]);
    expect(second.rest).toBe("");
  });
  it("skips keep-alive comments and malformed data", () => {
    expect(parseSseChunk(`: ping\n\n` + `data: {nope\n\n` + ev(3, "ok")).lines.map((l) => l.seq)).toEqual([3]);
  });
  it("handles CRLF framing", () => {
    expect(parseSseChunk(ev(1, "a").replace(/\n/g, "\r\n")).lines).toHaveLength(1);
  });
  it("merges by seq without doubling a line repeated after a reconnect", () => {
    const l = (seq: number) => ({ seq, ts: "", level: "info", message: String(seq) });
    expect(mergeLogLines([l(1), l(2)], [l(2), l(3)]).map((x) => x.seq)).toEqual([1, 2, 3]);
    expect(mergeLogLines([l(3)], [l(1)]).map((x) => x.seq)).toEqual([1, 3]);
  });
});
