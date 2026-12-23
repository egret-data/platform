import type { FunctionDoc } from "./types";

function fn(name: string, category: FunctionDoc["category"], summary: string, args: [string, boolean?, boolean?][]): FunctionDoc {
  const shown = args.map(([n, optional, repeat]) => (optional ? `[${n}]` : n) + (repeat ? ", …" : "")).join(", ");
  return {
    name,
    category,
    syntax: `${name}(${shown})`,
    summary,
    args: args.map(([n, optional = false, repeat = false]) => ({ name: n, summary: `The ${n.replace(/_/g, " ")}`, optional, repeat })),
    paths: ["data", "sheet"],
    notes: null,
    docs_anchor: name.toLowerCase(),
  };
}

/** A small slice of the §8 registry, enough for the editor tests and the screenshot harness. */
export const FUNCTIONS: FunctionDoc[] = [
  fn("SUM", "math", "Adds numbers", [["value1"], ["value2", true, true]]),
  fn("SUMIF", "aggregate", "Adds the cells that meet a condition", [["range"], ["criteria"], ["sum_range", true]]),
  fn("SUMIFS", "aggregate", "Adds the cells that meet several conditions", [["sum_range"], ["criteria_range1"], ["criteria1"], ["criteria_range2", true, true]]),
  fn("IF", "logic", "Returns one value if a test is true, another if false", [["test"], ["then"], ["else", true]]),
  fn("IFERROR", "logic", "Returns a fallback when a value is an error", [["value"], ["fallback"]]),
  fn("VLOOKUP", "lookup", "Looks up a value in the first column of a table", [["lookup_value"], ["table_array"], ["col_index"], ["approximate", true]]),
  fn("XLOOKUP", "lookup", "Looks up a value in one range and returns the match from another", [["lookup_value"], ["lookup_array"], ["return_array"], ["if_not_found", true]]),
  fn("LEFT", "text", "The first characters of a text", [["text"], ["count", true]]),
  fn("ROUND", "math", "Rounds a number", [["value"], ["digits"]]),
];
