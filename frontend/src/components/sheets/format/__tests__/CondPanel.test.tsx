import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { CellOp } from "../../grid/sheet/types";
import { CondPanel, dropTo, type CondPanelProps } from "../CondPanel";
import type { OpenDraft } from "../condDrafts";
import type { CondRule } from "../condTypes";

const cellRule = (id: string, a: string, more: Partial<CondRule> = {}): CondRule => ({ id, target: { kind: "cells", ranges: [{ r0: 0, c0: 0, r1: 19, c1: 0 }] }, when: { kind: "number", op: "gt", a }, style: { fill: "#fde2e1" }, ...more });
const ONE = cellRule("cf_1", "100");
const TWO = cellRule("cf_2", "200");
const THREE = cellRule("cf_3", "300", { stop: true });
const COLUMNS = [{ id: "amount", title: "Amount" }, { id: "status", title: "State" }];
const TABLE = { kind: "table" as const, id: "o1" };

let sent: CellOp[] = [];
let refuse: unknown = null;
beforeEach(() => {
  sent = [];
  refuse = null;
});

/** The panel over a list that takes each change, as the sheet does. */
function Host({ start, ...more }: { start: CondRule[] } & Partial<CondPanelProps>) {
  const [rules, setRules] = useState(start);
  const [draft, setDraft] = useState<OpenDraft | null>(null);
  const change = async ([op]: CellOp[]) => {
    await Promise.resolve();
    if (refuse !== null) throw refuse;
    sent.push(op!);
    setRules(list => {
      const next = [...list];
      if (op!.op === "cond_insert") next.splice(op.at, 0, op.rule);
      if (op!.op === "cond_update") next[next.findIndex(r => r.id === op.rule.id)] = op.rule;
      if (op!.op === "cond_delete" || op!.op === "cond_move") {
        const [old] = next.splice(next.findIndex(r => r.id === op.id), 1);
        if (op.op === "cond_move") next.splice(op.to, 0, old!);
      }
      return next;
    });
    return {} as never;
  };
  return (
    <CondPanel
      places={[{ kind: "cells", name: "Cells of this sheet" }]} place={{ kind: "cells" }} onPlace={() => {}} rules={rules} skipped={[]} columns={[]} hidden={false} readOnly={null} failed={false} onRetry={() => {}}
      change={change} control={() => null} draft={draft} setDraft={setDraft} sheet={{ rows: 100, cols: 26 }} selected={() => ({ r0: 1, c0: 1, r1: 4, c1: 1 })} {...more}
    />
  );
}
const show = (start: CondRule[] = [], more: Partial<CondPanelProps> = {}) => ({ u: userEvent.setup(), ...render(<Host start={start} {...more} />) });
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const field = (name: string | RegExp) => screen.getByRole("textbox", { name });
const sentences = () => within(screen.getByRole("list", { name: "Rules, first one wins" })).getAllByRole("listitem").map(li => li.querySelector("p")!.textContent);
const pick = async (u: ReturnType<typeof userEvent.setup>, name: string, option: string) => {
  await u.click(screen.getByRole("combobox", { name }));
  await u.click(await screen.findByRole("option", { name: option }));
};
const save = (u: ReturnType<typeof userEvent.setup>) => u.click(button("Save rule"));
const refusal = (path: string, reason: string) => new ApiError(400, reason, "invalid_input", { details: { field: `ops[0].rule.${path}`, reason } });

describe("CondPanel: the list", () => {
  it("reads as sentences, first rule first, and says that everybody who opens the workbook can read them", () => {
    show([ONE, THREE]);
    expect(sentences()).toEqual(["A1:A20 is greater than 100", "A1:A20 is greater than 300"]);
    expect(screen.getByText("Rules are visible to everyone who can open this workbook, with the values in them.")).toBeVisible();
    expect(screen.getByText("Later rules stop here")).toBeVisible();
    expect(screen.getAllByRole("img", { name: "Format: fill #fde2e1" })).toHaveLength(2);
  });

  it("the note on who reads them stands in the form too, where the number is typed", async () => {
    const { u } = show();
    await u.click(button("Add rule"));
    expect(screen.getByRole("form", { name: "New rule" })).toBeVisible();
    expect(screen.getByText(/Rules are visible to everyone/)).toBeVisible();
  });

  it("Move up and Move down send the rule's new place in the list; the focus stays with the rule", async () => {
    const { u } = show([ONE, TWO, THREE]);
    await u.click(button("Move up: A1:A20 is greater than 300"));
    expect(sent).toEqual([{ op: "cond_move", id: "cf_3", to: 1 }]);
    await waitFor(() => expect(sentences()).toEqual(["A1:A20 is greater than 100", "A1:A20 is greater than 300", "A1:A20 is greater than 200"]));
    expect(button("Move up: A1:A20 is greater than 300")).toHaveFocus();
    expect(document.querySelector("[data-name='cond-said']")).toHaveTextContent("Moved to place 2 of 3.");
    await u.keyboard("{Enter}");
    // At the top "Move up" is off: the focus goes to its other button, not to the page.
    await waitFor(() => expect(button("Move down: A1:A20 is greater than 300")).toHaveFocus());
    expect(button("Move up: A1:A20 is greater than 300")).toBeDisabled();
    await u.click(button("Move down: A1:A20 is greater than 100"));
    expect(sent.at(-1)).toEqual({ op: "cond_move", id: "cf_1", to: 2 });
  });

  it("a drop names the place of the rule it landed on; on itself or outside it is nothing", () => {
    const list = [ONE, TWO, THREE];
    expect([dropTo(list, "cf_1", "cf_3"), dropTo(list, "cf_3", "cf_1"), dropTo(list, "cf_2", "cf_2"), dropTo(list, "cf_2", undefined), dropTo(list, "gone", "cf_1")]).toEqual([2, 0, null, null, null]);
  });

  it("delete takes the rule away, offers Undo, and the focus goes to the next one", async () => {
    const { u } = show([ONE, TWO]);
    await u.click(button("Delete rule: A1:A20 is greater than 100"));
    expect(sent).toEqual([{ op: "cond_delete", id: "cf_1" }]);
    await waitFor(() => expect(button("Edit rule: A1:A20 is greater than 200")).toHaveFocus());
    await u.click(button("Undo"));
    // The very rule at its place, not whatever the sheet did last.
    await waitFor(() => expect(sent.at(-1)).toEqual({ op: "cond_insert", rule: ONE, at: 0 }));
    await waitFor(() => expect(button("Edit rule: A1:A20 is greater than 100")).toHaveFocus());
    expect(sentences()).toHaveLength(2);
  });

  it("the last rule deleted: the focus goes to Add rule", async () => {
    const { u } = show([ONE]);
    await u.click(button(/^Delete rule/));
    await waitFor(() => expect(button("Add rule")).toHaveFocus());
    expect(screen.getByText("The cells of this sheet have no rules.")).toBeVisible();
  });

  it("a refused delete says why and the rule stays; one change goes at a time", async () => {
    refuse = new ApiError(409, "locked", "edit_locked");
    const { u } = show([ONE, TWO], { control: () => "Bo is editing this workbook." });
    await u.click(button("Delete rule: A1:A20 is greater than 100"));
    expect(await screen.findByRole("alert")).toHaveTextContent("Bo is editing this workbook.");
    expect(sentences()).toHaveLength(2);
    refuse = null;
    const up = button("Move up: A1:A20 is greater than 200");
    act(() => {
      fireEvent.click(up);
      fireEvent.click(up);
    });
    await waitFor(() => expect(sent).toHaveLength(1));
  });

  it("a skipped rule says its reason, also to a reader", () => {
    show([ONE, TWO], { skipped: [{ rule: "cf_2", reason: "masked" }], readOnly: "You can view this workbook but not edit it" });
    const [one, two] = screen.getAllByRole("listitem");
    expect(one).not.toHaveTextContent("Not shown");
    expect(two).toHaveTextContent("Not shown: it reads a column that is masked for you.");
  });

  it("a reader sees the rules and why nothing can be changed: no button changes anything", () => {
    show([ONE, TWO], { readOnly: "You can view this workbook but not edit it" });
    expect(sentences()).toHaveLength(2);
    expect(screen.getByText("You can view this workbook but not edit it")).toBeVisible();
    expect(screen.queryAllByRole("button")).toEqual([]);
    expect(document.querySelector("[data-name='rule-grip']")).toBeNull();
  });

  it("colours that could not be read are said, with Retry; without rules there is nothing to say", async () => {
    const onRetry = vi.fn();
    const { u, unmount } = show([ONE], { failed: true, onRetry });
    await u.click(button("Retry"));
    expect(onRetry).toHaveBeenCalledTimes(1);
    unmount();
    show([], { failed: true });
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("CondPanel: writing a rule", () => {
  it("a new rule starts on the selected cells, keeps the point while a number is typed, and goes last", async () => {
    const { u } = show([ONE]);
    await u.click(button("Add rule"));
    expect(field("Cells")).toHaveValue("B2:B5");
    expect(field("Cells")).toHaveFocus();
    const seen: string[] = [];
    for (const key of "-1.50") {
      await u.type(field("Value"), key);
      seen.push((field("Value") as HTMLInputElement).value);
    }
    expect(seen).toEqual(["-", "-1", "-1.", "-1.5", "-1.50"]);
    await save(u);
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toEqual({ op: "cond_insert", at: 1, rule: { id: expect.stringMatching(/^cf_/), target: { kind: "cells", ranges: [{ r0: 1, c0: 1, r1: 4, c1: 1 }] }, when: { kind: "number", op: "gt", a: "-1.50" }, style: { fill: "#fde2e1" } } });
    await waitFor(() => expect(button("Edit rule: B2:B5 is greater than -1.50")).toHaveFocus());
  });

  it.each<[string, (u: ReturnType<typeof userEvent.setup>) => Promise<void>, object]>([
    ["Number is between", async u => { await u.type(field("From"), "1"); await u.type(field("To"), "2.5"); }, { when: { kind: "number", op: "between", a: "1", b: "2.5" } }],
    ["Text contains", async u => u.type(field("Text"), " late "), { when: { kind: "text", op: "contains", value: " late " } }],
    ["Is empty", async () => {}, { when: { kind: "empty" } }],
    ["Is not empty", async () => {}, { when: { kind: "not_empty" } }],
    ["Custom formula", async u => u.type(field("Formula"), "$B2>10"), { when: { kind: "formula", formula: "=$B2>10" } }],
  ])("%s", async (option, fill, rule) => {
    const { u } = show();
    await u.click(button("Add rule"));
    await pick(u, "Condition", option);
    await fill(u);
    await save(u);
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toMatchObject({ op: "cond_insert", at: 0, rule: { ...rule, style: { fill: "#fde2e1" } } });
  });

  it("a colour scale has its own colours and no format; the middle one is a choice", async () => {
    const { u } = show();
    await u.click(button("Add rule"));
    await pick(u, "Condition", "Colour scale");
    expect(screen.queryByRole("group", { name: "Format" })).toBeNull();
    await u.click(screen.getByRole("checkbox", { name: "Use a middle colour" }));
    const middle = field("Middle colour: value");
    await u.clear(middle);
    await u.type(middle, "12.5");
    await save(u);
    await waitFor(() => expect(sent).toHaveLength(1));
    const { rule } = sent[0] as Extract<CellOp, { op: "cond_insert" }>;
    expect(rule.when).toEqual({ kind: "scale", min: { kind: "min", color: "#ffffff" }, mid: { kind: "percent", value: "12.5", color: "#ffffff" }, max: { kind: "max", color: "#57bb8a" } });
    expect(rule).not.toHaveProperty("style");
  });

  it("formats: each toggles, a colour is picked and taken off, and only what is set is sent", async () => {
    const { u } = show();
    await u.click(button("Add rule"));
    await u.type(field("Value"), "1");
    await u.click(button("Bold"));
    await u.click(button("Italic"));
    await u.click(button("Italic"));
    await u.click(button("Text colour: none"));
    await u.type(field("Custom colour"), "#B42318");
    await u.click(button("Apply colour"));
    await u.click(button("Fill colour: #fde2e1"));
    await u.click(button("Reset"));
    expect(screen.getByRole("img", { name: "Format: bold, text #b42318" })).toBeVisible();
    await u.click(screen.getByRole("checkbox", { name: /^Stop here/ }));
    await save(u);
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toMatchObject({ rule: { stop: true } });
    expect((sent[0] as Extract<CellOp, { op: "cond_insert" }>).rule.style).toEqual({ b: true, color: "#b42318" });
  });

  it("edit opens the rule as it is and saves it under its own id", async () => {
    const { u } = show([ONE, TWO]);
    await u.click(button("Edit rule: A1:A20 is greater than 200"));
    expect(screen.getByRole("form", { name: "Edit rule" })).toBeVisible();
    await u.clear(field("Value"));
    await u.type(field("Value"), "250");
    await save(u);
    await waitFor(() => expect(sentences()).toEqual(["A1:A20 is greater than 100", "A1:A20 is greater than 250"]));
    expect(sent).toEqual([{ op: "cond_update", rule: { ...TWO, when: { kind: "number", op: "gt", a: "250" } } }]);
  });

  it("=A1>AVERAGE(A:A) refused: the server's sentence stands beside the formula, which stays, and goes when it is changed", async () => {
    const says = "This formula reads too many cells for the 20 cells of the rule. Read a smaller range, such as A1:A1000";
    refuse = refusal("when.formula", says);
    const { u } = show();
    await u.click(button("Add rule"));
    await pick(u, "Condition", "Custom formula");
    await u.type(field("Formula"), "A1>AVERAGE(A:A)");
    await save(u);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(`${says}.`);
    const box = field("Formula");
    expect(box).toHaveValue("=A1>AVERAGE(A:A)");
    expect(box).toHaveAccessibleDescription(`${says}.`);
    expect(box).toBeInvalid();
    expect(box).toHaveFocus();
    expect(field("Cells")).toHaveValue("B2:B5");
    expect(sent).toEqual([]);
    await u.type(box, " ");
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("a range that is none is refused here, beside the cells; nothing is sent", async () => {
    const { u } = show();
    await u.click(button("Add rule"));
    await u.clear(field("Cells"));
    await u.type(field("Cells"), "A1:B");
    await save(u);
    expect(field("Cells")).toHaveAccessibleDescription(/"A1:B" is not a range of cells/);
    expect(sent).toEqual([]);
  });

  it("Cancel asks before typed text is dropped, and does not when nothing was typed", async () => {
    const { u } = show();
    await u.click(button("Add rule"));
    await u.click(button("Cancel"));
    expect(screen.queryByRole("form")).toBeNull();
    await waitFor(() => expect(button("Add rule")).toHaveFocus());
    await u.click(button("Add rule"));
    await u.type(field("Value"), "7");
    await u.click(button("Cancel"));
    const ask = await screen.findByRole("alertdialog", { name: "Discard this rule?" });
    await u.click(within(ask).getByRole("button", { name: "Keep editing" }));
    expect(field("Value")).toHaveValue("7");
    await u.click(button("Cancel"));
    await u.click(await screen.findByRole("button", { name: "Discard" }));
    expect(screen.queryByRole("form")).toBeNull();
    expect(sent).toEqual([]);
  });

  it("control lost while writing: the text stays, Save is off and says why", async () => {
    const { u, rerender } = show();
    await u.click(button("Add rule"));
    await u.type(field("Value"), "7");
    rerender(<Host start={[]} readOnly="Bo is editing this workbook." />);
    expect(field("Value")).toHaveValue("7");
    expect(button("Save rule")).toBeDisabled();
    expect(screen.getByText("Bo is editing this workbook.")).toBeVisible();
    fireEvent.submit(screen.getByRole("form"));
    await act(async () => {});
    expect(sent).toEqual([]);
  });
});

describe("CondPanel: a table's rules", () => {
  const table = { places: [{ kind: "cells" as const, name: "Cells of this sheet" }, { ...TABLE, name: "Orders" }], place: TABLE, columns: COLUMNS };

  it("name columns by their titles and take columns, not cells; formula and percentile are not offered", async () => {
    const { u } = show([{ ...ONE, target: { kind: "columns", columns: ["amount"] }, when: { kind: "number", op: "gt", a: "50000" } }], table);
    expect(sentences()).toEqual(["Amount is greater than 50,000"]);
    await u.click(button("Add rule"));
    expect(screen.queryByRole("textbox", { name: "Cells" })).toBeNull();
    await u.click(screen.getByRole("checkbox", { name: "State" }));
    await u.click(screen.getByRole("combobox", { name: "Condition" }));
    expect(screen.queryByRole("option", { name: "Custom formula" })).toBeNull();
    await u.click(screen.getByRole("option", { name: "Colour scale" }));
    await u.click(screen.getByRole("combobox", { name: "Last colour" }));
    expect(screen.getAllByRole("option").map(o => o.textContent)).toEqual(["Highest value", "Number", "Percent"]);
    await u.keyboard("{Escape}");
    await save(u);
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toMatchObject({ op: "cond_insert", object: "o1", at: 1, rule: { target: { kind: "columns", columns: ["status"] } } });
  });

  it("a masked column's rule says so; another list is chosen above", async () => {
    const onPlace = vi.fn();
    const { u } = show([ONE], { ...table, skipped: [{ rule: "cf_1", reason: "masked" }], onPlace });
    expect(screen.getByRole("listitem")).toHaveTextContent("Not shown: this column is masked for you.");
    await pick(u, "Rules for", "Cells of this sheet");
    expect(onPlace).toHaveBeenCalledWith({ kind: "cells" });
  });

  it("a source this viewer may not read: no rule, no note of any, and nothing to add", () => {
    show([], { ...table, hidden: true });
    expect(screen.getByText("You do not have access to this table's source, so its rules are not shown.")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Add rule" })).toBeNull();
    expect(screen.queryByText(/has no rules/)).toBeNull();
  });
});
