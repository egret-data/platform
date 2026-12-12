import { useState } from "react";
import { render, screen, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test, vi } from "vitest";
import * as rowsLabelMod from "@/components/sqllab/rowsLabel";
import { ResultsGrid } from "@/components/sqllab/ResultsGrid";
import type { ResultsPage } from "@/api/sqllab";

const mk = (rows: unknown[][]): ResultsPage => ({
  columns: [{ name: "n", type: "bigint" }, { name: "label", type: "varchar" }],
  rows, page: 0, page_size: 1000, row_count: rows.length, truncated: false,
});

test("renders columns, rows and total row count", () => {
  render(<ResultsGrid page={mk([[2, "b"], [1, "a"]])} truncated={false} csvHref={null} />);
  expect(screen.getByText("n")).toBeInTheDocument();
  expect(screen.getByText("label")).toBeInTheDocument();
  expect(screen.getByText("2 rows")).toBeInTheDocument();
});

test("renders the truncation banner", () => {
  render(<ResultsGrid truncated csvHref="/api/ws/eng/queries/1/results.csv"
    page={{ columns: [{ name: "n", type: "bigint" }], rows: [[1], [2]], page: 0, page_size: 1000, row_count: 2, truncated: true }} />);
  expect(screen.getByText(/Results were limited/)).toBeInTheDocument();
});

test("renders the error block when error is set", () => {
  render(<ResultsGrid page={null} csvHref={null} truncated={false} error={"line 1:8: boom"} />);
  expect(screen.getByText("line 1:8: boom")).toBeInTheDocument();
});

/** KI-161: one row is "1 row". */
test("a one-row result counts 1 row", () => {
  render(<ResultsGrid page={mk([[1, "a"]])} csvHref={null} truncated={false} />);
  expect(screen.getByText("1 row")).toBeInTheDocument();
});

/** KI-085: an empty result says so; the filter message is for a filter. */
test("a zero-row result says the query returned no rows", () => {
  render(<ResultsGrid page={mk([])} csvHref={null} truncated={false} />);
  expect(screen.getByText("The query returned no rows.")).toBeInTheDocument();
  expect(screen.queryByText(/No rows match/)).not.toBeInTheDocument();
});

/** KI-089: JSON and Copy export the rows in the grid; CSV the full result. Say so. */
test("the export menu says which rows each format carries", async () => {
  const user = userEvent.setup();
  const page: ResultsPage = { ...mk([[1, "apple"], [2, "banana"]]), row_count: 5000 };
  render(<ResultsGrid page={page} csvHref="/x.csv" truncated={false} />);
  expect(screen.getByRole("button", { name: "Copy 2 loaded rows" })).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: /Export/ }));
  expect(await screen.findByRole("menuitem", { name: /Download CSV.*all 5,000 rows/ })).toBeInTheDocument();
  expect(screen.getByRole("menuitem", { name: /Download JSON.*2 loaded rows/ })).toBeInTheDocument();
  expect(screen.getByRole("menuitem", { name: /Copy as TSV.*2 loaded rows/ })).toBeInTheDocument();
});

test("with a filter, JSON and Copy say they carry the filtered rows", async () => {
  const user = userEvent.setup();
  render(<ResultsGrid page={mk([[1, "apple"], [2, "banana"]])} csvHref="/x.csv" truncated={false} />);
  fireEvent.change(screen.getByLabelText("Filter result rows"), { target: { value: "banana" } });
  expect(screen.getByRole("button", { name: "Copy 1 filtered row" })).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: /Export/ }));
  expect(await screen.findByRole("menuitem", { name: /Download JSON.*1 filtered row/ })).toBeInTheDocument();
  expect(screen.getByRole("menuitem", { name: /Download CSV.*all 2 rows/ })).toBeInTheDocument();
});

test("clicking a column header toggles aria-sort", () => {
  render(<ResultsGrid page={mk([[2, "b"], [1, "a"]])} truncated={false} csvHref={null} />);
  const th = screen.getByText("n").closest("th")!;
  expect(th).toHaveAttribute("aria-sort", "none");
  fireEvent.click(screen.getByRole("button", { name: "n" }));
  expect(th).toHaveAttribute("aria-sort", "ascending");
  fireEvent.click(screen.getByRole("button", { name: "n" }));
  expect(th).toHaveAttribute("aria-sort", "descending");
});

test("filtering rows narrows the set and shows the match count", () => {
  render(<ResultsGrid page={mk([[1, "apple"], [2, "banana"]])} truncated={false} csvHref={null} />);
  fireEvent.change(screen.getByLabelText("Filter result rows"), { target: { value: "banana" } });
  expect(screen.getByText("banana")).toBeInTheDocument();
  expect(screen.queryByText("apple")).not.toBeInTheDocument();
  expect(screen.getByText("1 of 2")).toBeInTheDocument();
});

/** KI-004: doubles are shown without binary representation noise; exact types are untouched. */
test("rounds floating-point cells for display only, and leaves exact types and the copied value alone", () => {
  const page: ResultsPage = {
    columns: [
      { name: "d", type: "double" }, { name: "r", type: "real" }, { name: "dec", type: "decimal(38,2)" },
      { name: "big", type: "bigint" }, { name: "nan", type: "double" },
    ],
    rows: [[63339475.32000001, 0.30000000000000004, "0.30000000000000004", 9007199254740991, "NaN"]],
    page: 0, page_size: 1000, row_count: 1, truncated: false,
  };
  render(<ResultsGrid page={page} truncated={false} csvHref={null} />);
  expect(screen.getByText("63339475.32")).toBeInTheDocument();
  expect(screen.getByText("0.3")).toBeInTheDocument();
  // A decimal arrives as a string and is exact: shown as sent.
  expect(screen.getByText("0.30000000000000004")).toBeInTheDocument();
  expect(screen.getByText(String(9007199254740991))).toBeInTheDocument();
  expect(screen.getByText("NaN")).toBeInTheDocument();
  // The expanded cell shows the exact value.
  fireEvent.click(screen.getByText("63339475.32"));
  expect(screen.getByRole("dialog")).toHaveTextContent("63339475.32000001");
});

/** KI-248: typing in the editor (a parent re-render) must not re-render the grid. */
test("a parent re-render with the same props does not re-render the grid", async () => {
  const page = mk([[1, "a"], [2, "b"]]);
  // The grid calls `rowsLabel` once per render: a render counter that needs no test hook in it.
  const spy = vi.spyOn(rowsLabelMod, "rowsLabel");
  function Parent() {
    const [sql, setSql] = useState("");
    return (
      <>
        <input aria-label="sql" value={sql} onChange={(e) => setSql(e.target.value)} />
        <ResultsGrid page={page} csvHref={null} truncated={false} />
      </>
    );
  }
  render(<Parent />);
  const mounted = spy.mock.calls.length;
  expect(mounted).toBeGreaterThan(0);
  await userEvent.type(screen.getByLabelText("sql"), "select 1");
  expect(spy.mock.calls.length).toBe(mounted);
  spy.mockRestore();
});

/** S3: cells open the value dialog from the keyboard, with a roving tab stop. */
test("a cell opens the expand dialog with Enter and Space, and focus returns to it", async () => {
  const user = userEvent.setup();
  render(<ResultsGrid page={mk([[1, "alpha"], [2, "beta"]])} csvHref={null} truncated={false} />);
  const cell = screen.getByText("alpha");
  cell.focus();
  await user.keyboard("{Enter}");
  expect(await screen.findByRole("dialog")).toHaveTextContent("alpha");
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(cell).toHaveFocus();
  await user.keyboard(" ");
  expect(await screen.findByRole("dialog")).toHaveTextContent("label");
});

test("only one cell is a tab stop and arrow keys move focus", async () => {
  const user = userEvent.setup();
  render(<ResultsGrid page={mk([[1, "a"], [2, "b"]])} csvHref={null} truncated={false} />);
  const cells = Array.from(document.querySelectorAll<HTMLElement>("td[data-r]"));
  expect(cells.filter((c) => c.tabIndex === 0)).toHaveLength(1);
  cells[0].focus();
  await user.keyboard("{ArrowRight}");
  expect(cells[1]).toHaveFocus();
  await user.keyboard("{ArrowDown}");
  expect(cells[3]).toHaveFocus();
  expect(cells.filter((c) => c.tabIndex === 0)).toEqual([cells[3]]);
  await user.keyboard("{Home}");
  expect(cells[2]).toHaveFocus();
  await user.keyboard("{ArrowUp}{ArrowUp}");
  expect(cells[0]).toHaveFocus();
});

/** QA S3: modifier chords belong to the browser / the query runner, not to the grid. */
test("modified keys are left alone: Alt+Arrow keeps focus and is not prevented, Ctrl/Meta+Enter do not open the dialog", async () => {
  const user = userEvent.setup();
  render(<ResultsGrid page={mk([[1, "a"], [2, "b"]])} csvHref={null} truncated={false} />);
  const cells = Array.from(document.querySelectorAll<HTMLElement>("td[data-r]"));
  cells[1].focus();
  const alt = new KeyboardEvent("keydown", { key: "ArrowLeft", altKey: true, bubbles: true, cancelable: true });
  cells[1].dispatchEvent(alt);
  expect(alt.defaultPrevented).toBe(false);
  expect(cells[1]).toHaveFocus();
  await user.keyboard("{Control>}{Enter}{/Control}");
  await user.keyboard("{Meta>}{Enter}{/Meta}");
  expect(screen.queryByRole("dialog")).toBeNull();
  await user.keyboard("{Enter}");
  expect(await screen.findByRole("dialog")).toBeInTheDocument();
});

/** QA S3: the roving tab stop survives a changed row set (the [rows] effect). */
test("the grid keeps exactly one tab stop after the focused row is filtered away or rows are re-sorted", async () => {
  const user = userEvent.setup();
  render(<ResultsGrid page={mk([[1, "a"], [2, "b"], [3, "c"]])} csvHref={null} truncated={false} />);
  const stops = () => Array.from(document.querySelectorAll<HTMLElement>("td[data-r]")).filter((c) => c.tabIndex === 0);
  Array.from(document.querySelectorAll<HTMLElement>("td[data-r]"))[4].focus(); // row 2, col 0
  expect(stops()).toHaveLength(1);
  await user.type(screen.getByLabelText("Filter result rows"), "a");
  expect(document.querySelectorAll("td[data-r]")).toHaveLength(2); // only the row with "a" is left
  expect(stops()).toHaveLength(1);
  await user.clear(screen.getByLabelText("Filter result rows"));
  expect(stops()).toHaveLength(1);
  await user.click(screen.getByRole("button", { name: /^n/ })); // sort by n
  await user.click(screen.getByRole("button", { name: /^n/ })); // descending
  expect(stops()).toHaveLength(1);
});
