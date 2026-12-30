import { describe, expect, it } from "vitest";
import { chooseActive, planRefresh, type Shown } from "../liveRefresh";
import type { LiveEvent } from "../types";
import { editState, revEvent } from "./fixtures";

const sheet: Shown = { rev: 10, layout_rev: 2, doc_rev: 4, tabKind: "sheet", refresh_point_at: null };
const data: Shown = { ...sheet, tabKind: "data" };

describe("planRefresh (spec §6.2 table)", () => {
  it("a newer rev with the same layout and document reads the cells of a sheet tab, and nothing for a data tab", () => {
    expect(planRefresh(revEvent({ rev: 11 }), sheet)).toBe("cells");
    expect(planRefresh(revEvent({ rev: 11 }), data)).toBe("none");
    expect(planRefresh(revEvent({ rev: 11 }), { ...sheet, tabKind: "other" })).toBe("none");
  });

  it("a layout_rev or doc_rev above what is shown reopens the tab, whatever the kind of tab", () => {
    expect(planRefresh(revEvent({ rev: 12, layout_rev: 3 }), sheet)).toBe("reopen");
    expect(planRefresh(revEvent({ rev: 12, doc_rev: 5 }), sheet)).toBe("reopen");
    expect(planRefresh(revEvent({ rev: 12, doc_rev: 5 }), data)).toBe("reopen");
    expect(planRefresh(revEvent({ rev: 12, layout_rev: 3 }), { ...sheet, tabKind: "other" })).toBe("reopen");
  });

  it("an equal or older rev does nothing, even with a higher layout_rev (a late event of a state already shown)", () => {
    expect(planRefresh(revEvent({ rev: 10 }), sheet)).toBe("none");
    expect(planRefresh(revEvent({ rev: 9 }), sheet)).toBe("none");
    expect(planRefresh(revEvent({ rev: 10, layout_rev: 9, doc_rev: 9 }), sheet)).toBe("none");
  });

  it("a lower layout_rev or doc_rev than shown does not reopen", () => {
    expect(planRefresh(revEvent({ rev: 12, layout_rev: 1, doc_rev: 1 }), sheet)).toBe("cells");
  });

  it("hello and state carry the same numbers and are planned the same way: a reconnect catches up", () => {
    const hello = (over: Parameters<typeof editState>[0]): LiveEvent => ({ event: "hello", data: editState(over) });
    const state = (over: Parameters<typeof editState>[0]): LiveEvent => ({ event: "state", data: editState(over) });
    expect(planRefresh(hello({ rev: 10 }), sheet)).toBe("none");
    expect(planRefresh(hello({ rev: 14 }), sheet)).toBe("cells");
    expect(planRefresh(hello({ rev: 14, doc_rev: 9 }), sheet)).toBe("reopen");
    expect(planRefresh(state({ rev: 10, status: "held" }), sheet)).toBe("none");
    expect(planRefresh(state({ rev: 11, layout_rev: 5 }), sheet)).toBe("reopen");
  });

  it("refresh reopens a data tab when the refresh point is later than the one shown, reads an open sheet tab again quietly, and leaves a chart tab alone", () => {
    const at = (t: string | null): LiveEvent => ({ event: "refresh", data: { refresh_point_at: t } });
    expect(planRefresh(at("2026-12-25T10:00:00Z"), data)).toBe("reopen");
    expect(planRefresh(at("2026-12-25T10:00:00Z"), sheet)).toBe("refresh");
    expect(planRefresh(at("2026-12-25T10:00:00Z"), { ...sheet, tabKind: "other" })).toBe("none");
    expect(planRefresh(at("2026-12-25T10:00:00Z"), { ...data, refresh_point_at: "2026-12-25T10:00:00Z" })).toBe("none");
    expect(planRefresh(at("2026-12-25T09:00:00Z"), { ...data, refresh_point_at: "2026-12-25T10:00:00Z" })).toBe("none");
    expect(planRefresh(at("2026-12-25T09:00:00Z"), { ...sheet, refresh_point_at: "2026-12-25T10:00:00Z" })).toBe("none");
    expect(planRefresh(at(null), data)).toBe("none");
  });

  it("comments, trashed, revoked and bye never read cells", () => {
    for (const event of ["comments", "trashed", "revoked"] as const) expect(planRefresh({ event, data: {} }, sheet)).toBe("none");
    expect(planRefresh({ event: "bye", data: { retry_ms: 1000 } }, sheet)).toBe("none");
  });
});

describe("chooseActive (the open tab was deleted by another editor)", () => {
  it("takes the next surviving tab, else the one before, else the first", () => {
    expect(chooseActive(["a", "b", "c"], "b", ["a", "c"])).toBe("c");
    expect(chooseActive(["a", "b", "c"], "c", ["a", "b"])).toBe("b");
    expect(chooseActive(["a", "b", "c"], "b", ["a", "x"])).toBe("a");
    expect(chooseActive(["a", "b", "c"], "b", ["x"])).toBe("x");
    expect(chooseActive(["a", "b"], "b", ["a", "c"])).toBe("a");
  });
  it("leaves the open tab alone when it is still there or nothing is left", () => {
    expect(chooseActive(["a", "b"], "b", ["a", "b", "c"])).toBeNull();
    expect(chooseActive(["a"], "a", [])).toBeNull();
  });
});
