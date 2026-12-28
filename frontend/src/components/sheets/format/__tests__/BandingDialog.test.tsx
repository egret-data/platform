import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { Banding, CellOp, CellRange } from "@/api/generated/model";
import { BandingDialog } from "../BandingDialog";
import { bandAt, BAND_PRESETS } from "../bandModel";

const AREA: CellRange = { r0: 1, c0: 1, r1: 9, c1: 3 };
const GREEN = BAND_PRESETS.find(p => p.name === "Green")!;
const BAND: Banding = { id: "band_1", range: AREA, header: "#112233", first: "#ffffff", second: "#aabbcc" };
const SHEET = { rows: 100, cols: 26 };

function show({ bands = [], selected = AREA as CellRange | null, change = vi.fn<(ops: CellOp[]) => Promise<void>>().mockResolvedValue(undefined) }: { bands?: Banding[]; selected?: CellRange | null; change?: ReturnType<typeof vi.fn<(ops: CellOp[]) => Promise<void>>> } = {}) {
  const onClose = vi.fn();
  const element = (now: Banding[]) => <BandingDialog bands={now} selected={selected} sheet={SHEET} change={change} control={() => null} onClose={onClose} focusGrid={() => undefined} />;
  const view = render(element(bands));
  return { u: userEvent.setup(), change, onClose, now: (next: Banding[]) => view.rerender(element(next)) };
}
const range = () => screen.getByRole("textbox", { name: "Cells" });
const sent = (change: ReturnType<typeof vi.fn<(ops: CellOp[]) => Promise<void>>>) => change.mock.calls.map(([ops]) => ops);
const rgb = (hex: string) => `rgb(${[1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16)).join(", ")})`;
/** The fills of the sample, row by row. */
const sample = () => within(screen.getByRole("img", { name: /^Sample/ })).getAllByTestId("band-row").map(r => r.style.backgroundColor);

describe("alternating colours dialog", () => {
  it("starts with the selected cells, a header and the first preset; Apply adds one band and closes", async () => {
    const { u, change, onClose } = show();
    expect(screen.getByRole("dialog", { name: "Alternating colours" })).toBeVisible();
    expect(range()).toHaveValue("B2:D10");
    expect(screen.getByRole("checkbox", { name: "The first row is a header" })).toBeChecked();
    expect(screen.queryByRole("button", { name: "Remove" })).toBeNull();
    await u.click(screen.getByRole("button", { name: "Apply" }));
    const { name: _name, ...colours } = BAND_PRESETS[0]!;
    expect(sent(change)).toEqual([[{ op: "band_set", band: { id: expect.stringMatching(/^band_[a-z0-9]+$/), range: AREA, ...colours } }]]);
    await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
  });

  it("a preset, a colour of one's own and the header switch show in the sample at once and are what is sent", async () => {
    const { u, change } = show();
    await u.click(screen.getByRole("button", { name: "Green" }));
    expect(screen.getByRole("button", { name: "Green" })).toHaveAttribute("aria-pressed", "true");
    expect(sample()).toEqual([GREEN.header, GREEN.first, GREEN.second, GREEN.first, GREEN.second].map(rgb));
    await u.click(screen.getByRole("button", { name: /^Second colour/ }));
    await u.type(screen.getByRole("textbox", { name: "Custom colour" }), "#FFEE00");
    await u.click(screen.getByRole("button", { name: "Apply colour" }));
    expect(screen.getByRole("button", { name: "Green" })).toHaveAttribute("aria-pressed", "false");
    await u.click(screen.getByRole("checkbox", { name: "The first row is a header" }));
    expect(screen.queryByRole("button", { name: /^Header colour/ })).toBeNull();
    expect(sample()).toEqual([GREEN.first, "#ffee00", GREEN.first, "#ffee00", GREEN.first].map(rgb));
    await u.click(screen.getByRole("button", { name: "Apply" }));
    const [[op]] = sent(change) as [[CellOp & { op: "band_set" }]];
    expect(op.band).toEqual({ id: op.band.id, range: AREA, first: GREEN.first, second: "#ffee00" });
  });

  it("the range under the cursor is the one that is changed: same id, no second band", async () => {
    const { u, change } = show({ bands: [{ ...BAND, id: "band_0", range: { r0: 20, c0: 0, r1: 22, c1: 0 } }, BAND], selected: { r0: 5, c0: 2, r1: 5, c1: 2 } });
    expect(range()).toHaveValue("B2:D10");
    expect(screen.getByRole("button", { name: "Header colour: #112233" })).toBeVisible();
    await u.clear(range());
    await u.type(range(), "b2:d20");
    await u.click(screen.getByRole("button", { name: "Apply" }));
    expect(sent(change)).toEqual([[{ op: "band_set", band: { ...BAND, range: { ...AREA, r1: 19 } } }]]);
  });

  it("nothing changed: Apply closes and sends nothing", async () => {
    const { u, change, onClose } = show({ bands: [BAND] });
    await u.click(screen.getByRole("button", { name: "Apply" }));
    expect(onClose).toHaveBeenCalledOnce();
    expect(change).not.toHaveBeenCalled();
  });

  it("Remove takes the band away; one that is gone already can only be added again", async () => {
    const { u, change, onClose, now } = show({ bands: [BAND] });
    now([]);
    expect(screen.getByText("These colours were removed meanwhile. Apply adds them again.")).toBeVisible();
    expect(screen.getByRole("button", { name: "Remove" })).toBeDisabled();
    now([BAND]);
    await u.click(screen.getByRole("button", { name: "Remove" }));
    expect(sent(change)).toEqual([[{ op: "band_delete", id: "band_1" }]]);
    await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
  });

  it("an overlap is said beside the range, which keeps what was typed and has the focus; typing takes the sentence away", async () => {
    const reason = "Cells in A1:B2 already have alternating colours. Change those or pick other cells.";
    const change = vi.fn<(ops: CellOp[]) => Promise<void>>().mockRejectedValueOnce(new ApiError(409, "x", "object_overlap", { details: { index: 0, reason } })).mockResolvedValue(undefined);
    const { u, onClose } = show({ change });
    await u.click(screen.getByRole("button", { name: "Apply" }));
    await waitFor(() => expect(range()).toHaveAccessibleDescription(reason));
    expect(range()).toHaveAttribute("aria-invalid", "true");
    expect(range()).toHaveFocus();
    expect(range()).toHaveValue("B2:D10");
    expect(onClose).not.toHaveBeenCalled();
    await u.type(range(), "5");
    expect(screen.queryByText(reason)).toBeNull();
  });

  it.each([
    ["", /^Type cells such as/],
    ["nowhere", /"nowhere" is not a range/],
    ["A1:B2, D4:E5", /^Type one range/],
  ])("cells typed as %j are refused here and not sent", async (typed, why) => {
    const { u, change } = show();
    await u.clear(range());
    if (typed !== "") await u.type(range(), typed);
    await u.click(screen.getByRole("button", { name: "Apply" }));
    expect(range()).toHaveAccessibleDescription(why);
    expect(change).not.toHaveBeenCalled();
  });

  it("a limit of the server stands above the buttons, in its words; no answer says to look first", async () => {
    const reason = "A sheet can have up to 20 ranges with alternating colours";
    const change = vi
      .fn<(ops: CellOp[]) => Promise<void>>()
      .mockRejectedValueOnce(new ApiError(400, `ops[0].band: ${reason}`, "invalid_input", { details: { field: "ops[0].band", reason } }))
      .mockRejectedValueOnce(new TypeError("Failed to fetch"));
    const { u } = show({ change });
    await u.click(screen.getByRole("button", { name: "Apply" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(`${reason}.`);
    expect(range()).toHaveAttribute("aria-invalid", "false");
    await u.click(screen.getByRole("button", { name: "Apply" }));
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("No answer came back, so the colours may already have changed. Look at the sheet before you try again."));
  });

  it("two presses send one change, and it cannot be closed while that is on its way", async () => {
    const change = vi.fn<(ops: CellOp[]) => Promise<void>>().mockReturnValue(new Promise(() => undefined));
    const { u, onClose } = show({ change });
    await u.dblClick(screen.getByRole("button", { name: "Apply" }));
    await u.keyboard("{Escape}");
    expect(change).toHaveBeenCalledOnce();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("bandAt: any cell in common is enough, a neighbour is not", () => {
    expect(bandAt([BAND], { r0: 9, c0: 3, r1: 30, c1: 9 })).toBe(BAND);
    expect(bandAt([BAND], { r0: 10, c0: 1, r1: 10, c1: 1 })).toBeNull();
    expect(bandAt([BAND], { r0: 1, c0: 4, r1: 1, c1: 4 })).toBeNull();
    expect(bandAt([BAND], null)).toBeNull();
  });
});
