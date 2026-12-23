import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeEach, describe, expect, it } from "vitest";

import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";

import { useSidePanel, type PanelKind } from "../panels";
import { PANEL_WIDTH_KEY, SidePanel } from "../SidePanel";

function Harness({ showOpeners = true }: { showOpeners?: boolean }) {
  const { panel, open, close } = useSidePanel();
  const [mounts, setMounts] = useState(0);
  return (
    <div>
      {showOpeners && (
        <>
          <button onClick={e => open({ kind: "history" }, e.currentTarget)}>open history</button>
          <button onClick={e => open({ kind: "columns" }, e.currentTarget)}>open columns</button>
        </>
      )}
      <button onClick={() => open({ kind: "history" })}>open history again</button>
      <div data-testid="workbook-grid" tabIndex={-1} />
      <SidePanel panel={panel} onClose={close}>
        <Pane kind={panel?.kind} onMount={() => setMounts(n => n + 1)} />
        <DropdownMenu>
          <DropdownMenuTrigger>inner menu</DropdownMenuTrigger>
          <DropdownMenuContent>
            <DropdownMenuItem>inner item</DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </SidePanel>
      <output data-testid="mounts">{mounts}</output>
    </div>
  );
}

function Pane({ kind, onMount }: { kind: PanelKind | undefined; onMount: () => void }) {
  useState(() => {
    queueMicrotask(onMount);
  });
  return <p>pane {kind}</p>;
}

beforeEach(() => window.localStorage.clear());

describe("SidePanel", () => {
  it("renders nothing when no panel is open", () => {
    render(<Harness />);
    expect(screen.queryByRole("complementary")).toBeNull();
  });

  it("shows one panel at a time: opening Columns replaces History", async () => {
    const u = userEvent.setup();
    render(<Harness />);
    await u.click(screen.getByText("open history"));
    expect(screen.getByRole("complementary", { name: "Version history" })).toBeInTheDocument();
    await u.click(screen.getByText("open columns"));
    expect(screen.queryByRole("complementary", { name: "Version history" })).toBeNull();
    expect(screen.getAllByRole("complementary")).toHaveLength(1);
    expect(screen.getByRole("complementary", { name: "Columns" })).toBeInTheDocument();
  });

  it("Escape closes the panel and returns focus to the opener", async () => {
    const u = userEvent.setup();
    render(<Harness />);
    await u.click(screen.getByText("open history"));
    screen.getByRole("button", { name: "Close panel" }).focus();
    await u.keyboard("{Escape}");
    expect(screen.queryByRole("complementary")).toBeNull();
    expect(screen.getByText("open history")).toHaveFocus();
  });

  it("the close button returns focus to the opener too", async () => {
    const u = userEvent.setup();
    render(<Harness />);
    await u.click(screen.getByText("open columns"));
    await u.click(screen.getByRole("button", { name: "Close panel" }));
    expect(screen.getByText("open columns")).toHaveFocus();
  });

  it("when the opener is gone, focus goes to the grid, not body", async () => {
    const u = userEvent.setup();
    const { rerender } = render(<Harness />);
    await u.click(screen.getByText("open history"));
    rerender(<Harness showOpeners={false} />);
    await u.click(screen.getByRole("button", { name: "Close panel" }));
    expect(screen.getByTestId("workbook-grid")).toHaveFocus();
    expect(document.body).not.toHaveFocus();
  });

  it("Escape in an open dropdown inside the panel closes the dropdown only", async () => {
    const u = userEvent.setup();
    render(<Harness />);
    await u.click(screen.getByText("open history"));
    await u.click(screen.getByText("inner menu"));
    expect(await screen.findByRole("menuitem", { name: "inner item" })).toBeInTheDocument();
    await u.keyboard("{Escape}");
    expect(screen.queryByRole("menuitem", { name: "inner item" })).toBeNull();
    expect(screen.getByRole("complementary", { name: "Version history" })).toBeInTheDocument();
  });

  it("opening the same panel again keeps one instance (no remount)", async () => {
    const u = userEvent.setup();
    render(<Harness />);
    await u.click(screen.getByText("open history"));
    const first = screen.getByText("pane history");
    await u.click(screen.getByText("open history again"));
    expect(screen.getByText("pane history")).toBe(first);
    expect(screen.getByTestId("mounts")).toHaveTextContent("1");
  });
});

describe("SidePanel resize", () => {
  const widthOf = () => Number(screen.getByRole("separator").getAttribute("aria-valuenow"));
  async function openIt() {
    const u = userEvent.setup();
    render(<Harness />);
    await u.click(screen.getByText("open history"));
    return u;
  }

  it("starts at 320 and ArrowRight twice adds 32, clamping at 560", async () => {
    const u = await openIt();
    expect(widthOf()).toBe(320);
    screen.getByRole("separator").focus();
    await u.keyboard("{ArrowRight}{ArrowRight}");
    expect(widthOf()).toBe(352);
    for (let i = 0; i < 30; i += 1) await u.keyboard("{ArrowRight}");
    expect(widthOf()).toBe(560);
    expect(window.localStorage.getItem(PANEL_WIDTH_KEY)).toBe("560");
  });

  it("ArrowLeft clamps at 280", async () => {
    const u = await openIt();
    screen.getByRole("separator").focus();
    for (let i = 0; i < 30; i += 1) await u.keyboard("{ArrowLeft}");
    expect(widthOf()).toBe(280);
  });

  it("a stored 9999 is clamped to 560; junk falls back to 320", async () => {
    window.localStorage.setItem(PANEL_WIDTH_KEY, "9999");
    await openIt();
    expect(widthOf()).toBe(560);
  });

  it("a stored 'abc' falls back to 320", async () => {
    window.localStorage.setItem(PANEL_WIDTH_KEY, "abc");
    await openIt();
    expect(widthOf()).toBe(320);
  });
});
