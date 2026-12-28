import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeObjectsServer, sheetDoc } from "@/components/sheets/grid/__tests__/fakeObjectsServer";
import { pass, renderWorkbook, stubLayout, unstubLayout, user } from "./objectsHarness";

/** Undo pressed while the first change is still on its way to the server. */
vi.mock("@/hooks/useWorkspaceFeatures", () => ({ useWorkspacePermission: () => () => true, useWorkspaceFeatures: () => ["sheets"] }));

let server: FakeObjectsServer;
let answer: (() => void)[];
beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.clear();
  localStorage.clear();
  stubLayout();
  server = new FakeObjectsServer(sheetDoc());
  answer = [];
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

const canvas = () => document.querySelector<HTMLElement>("[data-name='sheet-tab-grid'] canvas")!;
const sent = () => server.sheetOps.flatMap(o => (o.body as { ops: { input?: string }[] }).ops.map(op => op.input));

describe("workbook screen: Undo before the server has answered", () => {
  it.each(["Ctrl+Z", "the button"])("%s takes the first change back once it is saved", async way => {
    const u = user();
    renderWorkbook(server);
    await waitFor(() => expect(canvas()).not.toBeNull());
    await pass(100);
    const undo = screen.getByRole("button", { name: "Undo" });
    expect(undo).toHaveAttribute("aria-disabled", "true");
    server.delay = (_method, path) => (path.endsWith("/cells") ? new Promise<void>(resolve => answer.push(resolve)) : null);
    act(() => canvas().focus());
    fireEvent.keyDown(canvas(), { key: "x", code: "KeyX" });
    fireEvent.keyDown(await screen.findByRole("textbox", { name: "Formula" }), { key: "Enter", code: "Enter" });
    await waitFor(() => expect(answer).toHaveLength(1));
    if (way === "Ctrl+Z") fireEvent.keyDown(canvas(), { key: "z", code: "KeyZ", ctrlKey: true });
    else await u.click(undo);
    server.delay = null;
    await act(async () => answer[0]!());
    await waitFor(() => expect(sent()).toEqual(["x", ""]));
  });
});
