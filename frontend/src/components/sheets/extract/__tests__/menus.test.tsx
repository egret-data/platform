import { act, render, renderHook, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { availability, buildActions, READ_ONLY_WHY } from "../../shell/menuModel";
import type { SheetGridApi } from "../../shell/gridApi";
import { MenuBar } from "../../shell/MenuBar";
import { makeCtx, makeGrid } from "../../shell/__tests__/ctx";
import { NARROW_WHY, NEEDS_LINK_WHY, NEEDS_TABLE_WHY } from "../extractActions";
import { EXTRACT_FORBIDDEN_WHY } from "../extractErrors";
import { TableMenu } from "../TableMenu";
import { useExtractHost, useExtractLinks, type ExtractApi, type ExtractHostOptions } from "../useExtractHost";
import { link, preview, table } from "./fixtures";

vi.mock("@/api/generated/sheets/sheets", () => ({
  sheetsOpenTab: async () => ({ status: 200, data: { session: "s", columns: [] } }),
  sheetsPreviewExtract: async () => ({ status: 200, data: preview() }),
}));

const api = (over: Partial<ExtractApi> = {}): ExtractApi => ({ hasTable: () => true, onLink: () => true, narrow: false, open: vi.fn(), ...over });
const action = (id: string) => buildActions().find(a => a.id === id)!;
const why = (id: string, extract: ExtractApi, over: Parameters<typeof makeCtx>[0] = {}) => availability(action(id), makeCtx({ canExport: true, sheetGrid: makeGrid({ extract }), ...over }));

describe("Data menu", () => {
  it("no export right disables the menu item and says why", async () => {
    const open = vi.fn();
    const u = userEvent.setup();
    render(<MenuBar actions={buildActions()} ctx={makeCtx({ canExport: false, sheetGrid: makeGrid({ extract: api({ open }) }) })} />);
    await u.click(screen.getByRole("menuitem", { name: "Data" }));
    for (const name of ["Extract to cells…", "Update extract…", "Explode table…"]) {
      const item = await screen.findByRole("menuitem", { name });
      expect(item).toHaveAttribute("aria-disabled", "true");
      expect(item).toHaveAccessibleDescription(EXTRACT_FORBIDDEN_WHY);
      await u.click(item);
    }
    expect(open).not.toHaveBeenCalled();
  });

  it("says what is missing: a table, a linked block, a wider screen, the right to edit", () => {
    for (const id of ["data.extract", "data.update", "data.explode"]) {
      expect(why(id, api())).toBeNull();
      expect(why(id, api({ narrow: true }))).toBe(NARROW_WHY);
      expect(why(id, api(), { writable: false })).toBe(READ_ONLY_WHY);
    }
    expect(why("data.extract", api({ hasTable: () => false }))).toBe(NEEDS_TABLE_WHY);
    expect(why("data.explode", api({ hasTable: () => false }))).toBe(NEEDS_TABLE_WHY);
    expect(why("data.update", api({ hasTable: () => false }))).toBeNull();
    expect(why("data.update", api({ onLink: () => false }))).toBe(NEEDS_LINK_WHY);
  });
});

describe("the table's own menu", () => {
  it("opens from its button and from a right click on the caption", async () => {
    const onPick = vi.fn();
    const u = userEvent.setup();
    render(
      <div data-name="table-caption">
        <span>Orders</span>
        <TableMenu name="Orders" canExport onPick={onPick} />
      </div>,
    );
    await u.click(screen.getByRole("button", { name: "Actions for Orders" }));
    await u.click(await screen.findByRole("menuitem", { name: "Extract to cells…" }));
    expect(onPick).toHaveBeenLastCalledWith("extract");
    await u.pointer({ keys: "[MouseRight]", target: screen.getByText("Orders") });
    await u.click(await screen.findByRole("menuitem", { name: "Explode table…" }));
    expect(onPick).toHaveBeenLastCalledWith("explode");
  });

  it("downloads the table in either format, for whoever may export", async () => {
    const onDownload = vi.fn();
    const u = userEvent.setup();
    const view = render(<TableMenu name="Orders" canExport onPick={vi.fn()} onDownload={onDownload} />);
    for (const [name, format] of [["Download as CSV", "csv"], ["Download as Excel (.xlsx)", "xlsx"]] as const) {
      await u.click(screen.getByRole("button", { name: "Actions for Orders" }));
      await u.click(await screen.findByRole("menuitem", { name }));
      expect(onDownload).toHaveBeenLastCalledWith(format);
    }
    view.rerender(<TableMenu name="Orders" canExport={false} onPick={vi.fn()} onDownload={onDownload} />);
    await u.click(screen.getByRole("button", { name: "Actions for Orders" }));
    await screen.findByRole("menuitem", { name: "Extract to cells…" });
    expect(screen.queryByRole("menuitem", { name: /^Download/ })).toBeNull();
  });

  it("for a reader it has the downloads and nothing else", async () => {
    const onDownload = vi.fn();
    const u = userEvent.setup();
    render(<TableMenu name="Orders" canExport onDownload={onDownload} />);
    await u.click(screen.getByRole("button", { name: "Actions for Orders" }));
    expect((await screen.findAllByRole("menuitem")).map(i => i.textContent)).toEqual(["Download as CSV", "Download as Excel (.xlsx)"]);
    expect(screen.queryByRole("separator")).toBeNull();
  });

  it("without the export right it says why and does nothing", async () => {
    const onPick = vi.fn();
    const u = userEvent.setup();
    render(<TableMenu name="Orders" canExport={false} onPick={onPick} />);
    await u.click(screen.getByRole("button", { name: "Actions for Orders" }));
    const item = await screen.findByRole("menuitem", { name: "Extract to cells…" });
    expect(item).toHaveAccessibleDescription(EXTRACT_FORBIDDEN_WHY);
    await u.click(item);
    expect(onPick).not.toHaveBeenCalled();
  });
});

describe("useExtractHost", () => {
  let passed: SheetGridApi | null;
  const snapshot = { extracts: [link()] } as never;
  const setup = (over: Partial<ExtractHostOptions> = {}) =>
    renderHook(
      (more: Partial<ExtractHostOptions>) => {
        const links = useExtractLinks(snapshot);
        return { links, host: useExtractHost({ ws: "w", workbookId: "wb", tab: "s1", objects: [table()], selectedId: null, links, canWrite: true, canExport: true, once: vi.fn(), onApi: a => (passed = a), ...over, ...more }) };
      },
      { initialProps: {} },
    );
  const wide = (matches: boolean) => vi.stubGlobal("matchMedia", () => ({ matches, addEventListener: () => {}, removeEventListener: () => {} }));
  beforeEach(() => {
    passed = null;
    wide(false);
  });

  it("update is for the block under the selection, and follows the links each reply names", async () => {
    const { result } = setup();
    act(() => {
      result.current.host.onApi(makeGrid());
      result.current.host.onRange({ r0: 5, c0: 6, r1: 5, c1: 6 });
    });
    expect(passed!.extract!.onLink()).toBe(true);
    act(() => result.current.links.set([]));
    expect(passed!.extract!.onLink()).toBe(false);
    act(() => passed!.extract!.open("update"));
    expect(result.current.host.dialog).toBeNull();
    act(() => result.current.links.set([link()]));
    act(() => passed!.extract!.open("update"));
    render(<>{result.current.host.dialog}</>);
    expect(await screen.findByRole("dialog", { name: "Update the cells from Orders" })).toBeInTheDocument();
  });

  it("a reader and a phone get a menu with the downloads; without the right to export they get none", () => {
    const onDownload = vi.fn();
    expect(setup({ canWrite: false, onDownload }).result.current.host.tableMenu).toBeDefined();
    expect(setup({ canWrite: false, canExport: false, onDownload }).result.current.host.tableMenu).toBeUndefined();
    wide(true);
    expect(setup({ onDownload }).result.current.host.tableMenu).toBeDefined();
    expect(setup({ canExport: false, onDownload }).result.current.host.tableMenu).toBeUndefined();
  });

  it("with a table selected, a linked block selected before is not offered for an update", () => {
    const { result, rerender } = setup();
    act(() => {
      result.current.host.onApi(makeGrid());
      result.current.host.onRange({ r0: 5, c0: 6, r1: 5, c1: 6 });
    });
    expect(passed!.extract!.onLink()).toBe(true);
    rerender({ selectedId: "o1" });
    expect(passed!.extract!.onLink()).toBe(false);
  });

  it("starts with the selected table, and closing gives the focus to the grid", async () => {
    const focus = vi.fn();
    const { result } = setup({ objects: [table(), table({ id: "o2", name: "Items", anchor: { r: 30, c: 0 } })], selectedId: "o2" });
    act(() => result.current.host.onApi(makeGrid({ focus })));
    act(() => passed!.extract!.open("explode"));
    const view = render(<>{result.current.host.dialog}</>);
    expect(await screen.findByRole("dialog", { name: "Explode Items" })).toBeInTheDocument();
    await userEvent.setup().keyboard("{Escape}");
    view.rerender(<>{result.current.host.dialog}</>);
    await waitFor(() => expect(focus).toHaveBeenCalled());
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("a viewer, and everyone on a phone, gets no table menu; losing the right to edit closes the dialog", () => {
    expect(setup({ canWrite: false }).result.current.host.tableMenu).toBeUndefined();
    wide(true);
    const phone = setup();
    act(() => phone.result.current.host.onApi(makeGrid()));
    expect(phone.result.current.host.tableMenu).toBeUndefined();
    expect(passed!.extract!.narrow).toBe(true);
    wide(false);
    const { result, rerender } = setup();
    act(() => result.current.host.onApi(makeGrid()));
    act(() => passed!.extract!.open("extract"));
    expect(result.current.host.dialog).not.toBeNull();
    rerender({ canWrite: false });
    expect(result.current.host.dialog).toBeNull();
  });
});
