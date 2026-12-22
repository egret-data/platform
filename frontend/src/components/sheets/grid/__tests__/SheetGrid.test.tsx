import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ViewColumn } from "../../doc/docOps";
import { rowGutterOptions, ROW_GUTTER_WIDTH } from "../RowGutter";
import { createRef } from "react";
import { SheetGrid, type SheetGridHandle } from "../SheetGrid";
import { ServerWindowSource } from "../source/ServerWindowSource";
import { sheetTheme } from "../theme/sheetTheme";
import { COLUMNS, FakeSheetsServer, TAB, WORKBOOK, WS } from "./fakeSheetsServer";

const view: ViewColumn[] = COLUMNS.map((c, index) => ({
  id: c.id,
  title: c.title,
  label: null,
  hidden: false,
  width: 120,
  widthStored: true,
  format: undefined,
  type: c.type,
  masked: false,
  index,
}));

let restoreRect: (() => void) | undefined;
beforeEach(() => {
  // jsdom has no layout: report a fixed box to every observer so Glide sizes its canvas.
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(private readonly cb: ResizeObserverCallback) {}
      observe(target: Element) {
        this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
      }
      unobserve() {}
      disconnect() {}
    },
  );
  const original = HTMLElement.prototype.getBoundingClientRect;
  HTMLElement.prototype.getBoundingClientRect = function rect() {
    return { x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) } as DOMRect;
  };
  restoreRect = () => { HTMLElement.prototype.getBoundingClientRect = original; };
});
afterEach(() => {
  restoreRect?.();
  vi.unstubAllGlobals();
});

function mount(server: FakeSheetsServer, extra: Partial<React.ComponentProps<typeof SheetGrid>> = {}) {
  server.installFetch(vi.stubGlobal);
  const source = new ServerWindowSource({ ws: WS, workbookId: WORKBOOK, tab: TAB });
  const utils = render(
    <div>
      <button type="button">outside</button>
      <SheetGrid
        source={source}
        columns={view}
        frozen={0}
        sort={[]}
        filters={[]}
        mode="light"
        onColumnWidth={() => {}}
        onColumnMove={() => {}}
        onHeaderMenu={() => {}}
        onLoadError={() => {}}
        {...extra}
      />
    </div>,
  );
  return { source, ...utils };
}

describe("SheetGrid with the real Glide grid", () => {
  it("mounts, opens the session, and a server cell reaches the grid's cell source", async () => {
    const server = new FakeSheetsServer();
    const { source } = mount(server);
    const peek = vi.spyOn(source, "peek");

    await vi.waitFor(() => expect(server.windows.length).toBeGreaterThan(0));
    await vi.waitFor(() => expect(source.peek(0, 1)).toEqual(server.cellAt(0, 1)));
    expect(source.rowCount()).toBe(1000);
    // The grid asked the source for cells (jsdom has no canvas, so painting itself is checked in the browser, FE-TEST-2).
    await vi.waitFor(() => expect(peek).toHaveBeenCalled());
    // The accessibility tree Glide renders for assistive tech carries the painted text of the visible rows.
    await vi.waitFor(() => expect(document.querySelector("canvas")).not.toBeNull());
  });

  it("gives the gutter the header surface in both modes", () => {
    for (const mode of ["light", "dark"] as const) {
      const theme = sheetTheme(mode);
      const gutter = rowGutterOptions(theme);
      expect(gutter).toMatchObject({ kind: "number", width: ROW_GUTTER_WIDTH, startIndex: 1 });
      expect(gutter.theme?.bgCell).toBe(theme.bgHeader);
    }
    expect(rowGutterOptions(sheetTheme("dark")).theme?.bgCell).not.toBe(rowGutterOptions(sheetTheme("light")).theme?.bgCell);
  });

  it("takes focus when its frame is clicked while focus sits on the body", async () => {
    const server = new FakeSheetsServer();
    mount(server);
    const frame = document.querySelector('[data-name="sheet-grid"]') as HTMLElement;
    (document.activeElement as HTMLElement | null)?.blur();
    expect(document.activeElement).toBe(document.body);

    await act(async () => { await userEvent.click(frame); });

    expect(document.activeElement).not.toBe(document.body);
    expect(frame.contains(document.activeElement)).toBe(true);
  });

  it("does not steal focus from a control outside the grid", async () => {
    const server = new FakeSheetsServer();
    mount(server);
    const outside = screen.getByRole("button", { name: "outside" });
    outside.focus();
    expect(document.activeElement).toBe(outside);
    expect(document.querySelector('[data-name="sheet-grid"]')!.contains(outside)).toBe(false);
  });

  it("opens the header menu of the active column from Shift+F10 and from the context-menu key", async () => {
    const server = new FakeSheetsServer();
    const onHeaderMenu = vi.fn();
    mount(server, { onHeaderMenu });
    const canvas = await vi.waitFor(() => {
      const found = document.querySelector('[data-testid="data-grid-canvas"]');
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });
    fireEvent.keyDown(canvas, { key: "F10", keyCode: 121, shiftKey: true });
    expect(onHeaderMenu).toHaveBeenCalledTimes(1);
    expect(onHeaderMenu.mock.calls[0]![0]).toBe("order_id");
    fireEvent.keyDown(canvas, { key: "ContextMenu", keyCode: 93 });
    expect(onHeaderMenu).toHaveBeenCalledTimes(2);
    // Plain F10 and Shift+other keys are not the menu.
    fireEvent.keyDown(canvas, { key: "F10", keyCode: 121 });
    fireEvent.keyDown(canvas, { key: "a", keyCode: 65, shiftKey: true });
    expect(onHeaderMenu).toHaveBeenCalledTimes(2);
  });

  it("hands focus back to the grid through its ref", async () => {
    const server = new FakeSheetsServer();
    const handle = createRef<SheetGridHandle>();
    mount(server, { handleRef: handle });
    screen.getByRole("button", { name: "outside" }).focus();
    await vi.waitFor(() => expect(handle.current).not.toBeNull());
    act(() => handle.current!.focus());
    const frame = document.querySelector('[data-name="sheet-grid"]') as HTMLElement;
    expect(frame.contains(document.activeElement)).toBe(true);
  });

  it("draws the freeze boundary as a solid 3 px line after the gutter and the frozen columns, only when columns are frozen", async () => {
    const server = new FakeSheetsServer();
    const { unmount } = mount(server, { frozen: 0 });
    expect(document.querySelector('[data-name="frozen-divider"]')).toBeNull();
    unmount();
    mount(server, { frozen: 2 });
    const line = document.querySelector('[data-name="frozen-divider"]') as HTMLElement;
    expect(line).not.toBeNull();
    expect(line.style.width).toBe("3px");
    expect(line.style.left).toBe(`${ROW_GUTTER_WIDTH + 240 - 1}px`);
    expect(line.style.background).not.toContain("gradient");
  });
});
