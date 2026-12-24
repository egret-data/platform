import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { useSidePanel } from "../panels";

describe("useSidePanel follow", () => {
  it("opens the editor of the tab, and leaving a tab closes only a pivot or chart editor", () => {
    const { result } = renderHook(() => useSidePanel());
    act(() => result.current.follow({ kind: "pivot", tabKey: "p1" }));
    expect(result.current.panel).toEqual({ kind: "pivot", tabKey: "p1" });
    act(() => result.current.follow(null));
    expect(result.current.panel).toBeNull();
    act(() => result.current.open({ kind: "history" }));
    act(() => result.current.follow(null));
    expect(result.current.panel?.kind).toBe("history");
  });

  it("moving between two pivot tabs swaps the editor; the same tab keeps its instance", () => {
    const { result } = renderHook(() => useSidePanel());
    act(() => result.current.follow({ kind: "pivot", tabKey: "p1" }));
    const first = result.current.panel;
    act(() => result.current.follow({ kind: "pivot", tabKey: "p1" }));
    expect(result.current.panel).toBe(first);
    act(() => result.current.follow({ kind: "pivot", tabKey: "p2" }));
    expect(result.current.panel?.tabKey).toBe("p2");
  });
});
