import { describe, expect, it } from "vitest";
import type { ChartFilter } from "@/api/charts";
import type { DatasetColumn } from "@/api/datasets";
import {
  OPERATORS,
  chipLabel,
  filterColumnType,
  fromFilters,
  isIsoDate,
  operatorText,
  toFilters,
  validateFilter,
  type FilterUi,
} from "../filterBuilder";

function col(name: string, type_generic: string, is_temporal = false): DatasetColumn {
  return {
    column_name: name,
    data_type: type_generic,
    type_generic,
    is_temporal,
    ordinal: 0,
    expression: null,
    verbose_name: "",
    description: "",
    is_calculated: false,
    groupby: true,
    filterable: true,
    format: "",
    semantic_type: "",
  };
}

const COLUMNS: DatasetColumn[] = [
  col("name", "string"),
  col("country", "string"),
  col("amount", "numeric"),
  col("active", "boolean"),
  col("created_at", "temporal", true),
];

function ui(partial: Partial<FilterUi> & Pick<FilterUi, "col" | "type" | "op">): FilterUi {
  return { value: "", value2: "", indices: [], ...partial };
}

describe("filterColumnType", () => {
  it("checks temporal before type_generic", () => {
    expect(filterColumnType(col("d", "numeric", true))).toBe("temporal");
    expect(filterColumnType(col("d", "string", true))).toBe("temporal");
  });

  it("maps numeric, boolean, and everything else to string", () => {
    expect(filterColumnType(col("n", "numeric"))).toBe("numeric");
    expect(filterColumnType(col("b", "boolean"))).toBe("boolean");
    expect(filterColumnType(col("s", "string"))).toBe("string");
    expect(filterColumnType(col("x", "other"))).toBe("string");
  });
});

describe("operator table", () => {
  it("lists every operator and label per column type", () => {
    expect(OPERATORS.string.map((o) => [o.op, o.label])).toEqual([
      ["eq", "is"],
      ["ne", "is not"],
      ["contains", "contains"],
      ["not_contains", "does not contain"],
      ["starts_with", "starts with"],
      ["ends_with", "ends with"],
      ["in", "is one of"],
      ["not_in", "is not one of"],
      ["is_null", "is empty"],
      ["is_not_null", "is not empty"],
    ]);
    expect(OPERATORS.numeric.map((o) => [o.op, o.label])).toEqual([
      ["eq", "="],
      ["ne", "≠"],
      ["gt", ">"],
      ["ge", "≥"],
      ["lt", "<"],
      ["le", "≤"],
      ["between", "between"],
      ["in", "is one of"],
      ["not_in", "is not one of"],
      ["is_null", "is empty"],
      ["is_not_null", "is not empty"],
    ]);
    expect(OPERATORS.temporal.map((o) => [o.op, o.label])).toEqual([
      ["on", "on"],
      ["before", "before"],
      ["after", "after"],
      ["on_or_before", "on or before"],
      ["on_or_after", "on or after"],
      ["between", "between"],
      ["is_null", "is empty"],
      ["is_not_null", "is not empty"],
    ]);
    expect(OPERATORS.boolean.map((o) => [o.op, o.label])).toEqual([
      ["is_true", "is true"],
      ["is_false", "is false"],
      ["is_null", "is empty"],
      ["is_not_null", "is not empty"],
    ]);
  });
});

describe("toFilters: every operator row", () => {
  it("string operators", () => {
    expect(toFilters(ui({ col: "country", type: "string", op: "eq", value: "DE" })))
      .toEqual([{ col: "country", op: "eq", value: "DE" }]);
    expect(toFilters(ui({ col: "country", type: "string", op: "ne", value: "DE" })))
      .toEqual([{ col: "country", op: "ne", value: "DE" }]);
    expect(toFilters(ui({ col: "name", type: "string", op: "contains", value: "acme" })))
      .toEqual([{ col: "name", op: "like", value: "%acme%" }]);
    expect(toFilters(ui({ col: "name", type: "string", op: "not_contains", value: "acme" })))
      .toEqual([{ col: "name", op: "not_like", value: "%acme%" }]);
    expect(toFilters(ui({ col: "name", type: "string", op: "starts_with", value: "acme" })))
      .toEqual([{ col: "name", op: "like", value: "acme%" }]);
    expect(toFilters(ui({ col: "name", type: "string", op: "ends_with", value: "acme" })))
      .toEqual([{ col: "name", op: "like", value: "%acme" }]);
    expect(toFilters(ui({ col: "country", type: "string", op: "in", value: "DE, FR" })))
      .toEqual([{ col: "country", op: "in", value: ["DE", "FR"] }]);
    expect(toFilters(ui({ col: "country", type: "string", op: "not_in", value: "DE, FR" })))
      .toEqual([{ col: "country", op: "not_in", value: ["DE", "FR"] }]);
    expect(toFilters(ui({ col: "name", type: "string", op: "is_null" }))).toEqual([{ col: "name", op: "is_null" }]);
    expect(toFilters(ui({ col: "name", type: "string", op: "is_not_null" }))).toEqual([{ col: "name", op: "is_not_null" }]);
  });

  it("trims, drops blanks and dedupes an in list", () => {
    expect(toFilters(ui({ col: "country", type: "string", op: "in", value: " , DE, DE " })))
      .toEqual([{ col: "country", op: "in", value: ["DE"] }]);
    expect(toFilters(ui({ col: "amount", type: "numeric", op: "in", value: "1, 1, 2.5" })))
      .toEqual([{ col: "amount", op: "in", value: [1, 2.5] }]);
  });

  it("numeric operators", () => {
    for (const op of ["eq", "ne", "gt", "ge", "lt", "le"] as const) {
      expect(toFilters(ui({ col: "amount", type: "numeric", op, value: "100" })))
        .toEqual([{ col: "amount", op, value: 100 }]);
    }
    expect(toFilters(ui({ col: "amount", type: "numeric", op: "between", value: "10", value2: "20" })))
      .toEqual([
        { col: "amount", op: "ge", value: 10 },
        { col: "amount", op: "le", value: 20 },
      ]);
    expect(toFilters(ui({ col: "amount", type: "numeric", op: "in", value: "1, 2" })))
      .toEqual([{ col: "amount", op: "in", value: [1, 2] }]);
    expect(toFilters(ui({ col: "amount", type: "numeric", op: "not_in", value: "1, 2" })))
      .toEqual([{ col: "amount", op: "not_in", value: [1, 2] }]);
    expect(toFilters(ui({ col: "amount", type: "numeric", op: "is_null" }))).toEqual([{ col: "amount", op: "is_null" }]);
    expect(toFilters(ui({ col: "amount", type: "numeric", op: "is_not_null" }))).toEqual([{ col: "amount", op: "is_not_null" }]);
  });

  it("temporal operators", () => {
    expect(toFilters(ui({ col: "created_at", type: "temporal", op: "on", value: "2026-01-15" })))
      .toEqual([
        { col: "created_at", op: "ge", value: "2026-01-15" },
        { col: "created_at", op: "lt", value: "2026-01-16" },
      ]);
    expect(toFilters(ui({ col: "created_at", type: "temporal", op: "before", value: "2026-01-15" })))
      .toEqual([{ col: "created_at", op: "lt", value: "2026-01-15" }]);
    expect(toFilters(ui({ col: "created_at", type: "temporal", op: "after", value: "2026-01-15" })))
      .toEqual([{ col: "created_at", op: "ge", value: "2026-01-16" }]);
    expect(toFilters(ui({ col: "created_at", type: "temporal", op: "on_or_before", value: "2026-01-15" })))
      .toEqual([{ col: "created_at", op: "lt", value: "2026-01-16" }]);
    expect(toFilters(ui({ col: "created_at", type: "temporal", op: "on_or_after", value: "2026-01-15" })))
      .toEqual([{ col: "created_at", op: "ge", value: "2026-01-15" }]);
    expect(toFilters(ui({ col: "created_at", type: "temporal", op: "between", value: "2026-01-01", value2: "2026-01-31" })))
      .toEqual([
        { col: "created_at", op: "ge", value: "2026-01-01" },
        { col: "created_at", op: "lt", value: "2026-02-01" },
      ]);
    expect(toFilters(ui({ col: "created_at", type: "temporal", op: "between", value: "2026-02-27", value2: "2026-02-28" })))
      .toEqual([
        { col: "created_at", op: "ge", value: "2026-02-27" },
        { col: "created_at", op: "lt", value: "2026-03-01" },
      ]);
    expect(toFilters(ui({ col: "created_at", type: "temporal", op: "is_null" })))
      .toEqual([{ col: "created_at", op: "is_null" }]);
    expect(toFilters(ui({ col: "created_at", type: "temporal", op: "is_not_null" })))
      .toEqual([{ col: "created_at", op: "is_not_null" }]);
  });

  it("boolean operators", () => {
    expect(toFilters(ui({ col: "active", type: "boolean", op: "is_true" })))
      .toEqual([{ col: "active", op: "eq", value: true }]);
    expect(toFilters(ui({ col: "active", type: "boolean", op: "is_false" })))
      .toEqual([{ col: "active", op: "eq", value: false }]);
    expect(toFilters(ui({ col: "active", type: "boolean", op: "is_null" })))
      .toEqual([{ col: "active", op: "is_null" }]);
    expect(toFilters(ui({ col: "active", type: "boolean", op: "is_not_null" })))
      .toEqual([{ col: "active", op: "is_not_null" }]);
  });
});

describe("validateFilter rejects bad input", () => {
  it("requires a value for value operators", () => {
    expect(validateFilter(ui({ col: "name", type: "string", op: "eq", value: "  " }))).toBeTruthy();
    expect(validateFilter(ui({ col: "amount", type: "numeric", op: "gt", value: "" }))).toBeTruthy();
    expect(validateFilter(ui({ col: "created_at", type: "temporal", op: "on", value: "" }))).toBeTruthy();
  });

  it("accepts empty and boolean operators without a value", () => {
    expect(validateFilter(ui({ col: "name", type: "string", op: "is_null" }))).toBeNull();
    expect(validateFilter(ui({ col: "active", type: "boolean", op: "is_true" }))).toBeNull();
  });

  it("rejects a non-finite or unparseable number", () => {
    expect(validateFilter(ui({ col: "amount", type: "numeric", op: "eq", value: "5e999" }))).toBeTruthy();
    expect(() => toFilters(ui({ col: "amount", type: "numeric", op: "eq", value: "5e999" }))).toThrow();
    expect(validateFilter(ui({ col: "amount", type: "numeric", op: "in", value: "1, nope" }))).toBeTruthy();
  });

  it("rejects a reversed numeric or temporal between", () => {
    expect(validateFilter(ui({ col: "amount", type: "numeric", op: "between", value: "20", value2: "10" }))).toBeTruthy();
    expect(() => toFilters(ui({ col: "amount", type: "numeric", op: "between", value: "20", value2: "10" }))).toThrow();
    expect(validateFilter(ui({ col: "created_at", type: "temporal", op: "between", value: "2026-02-01", value2: "2026-01-01" }))).toBeTruthy();
    expect(validateFilter(ui({ col: "amount", type: "numeric", op: "between", value: "10", value2: "10" }))).toBeNull();
    expect(validateFilter(ui({ col: "created_at", type: "temporal", op: "between", value: "2026-01-01", value2: "2026-01-01" }))).toBeNull();
  });

  it("requires an in list with at least one value", () => {
    expect(validateFilter(ui({ col: "country", type: "string", op: "in", value: " ,  " }))).toBeTruthy();
  });

  it("rejects temporal values that are not real YYYY-MM-DD dates", () => {
    expect(isIsoDate("2026-02-28")).toBe(true);
    expect(isIsoDate("2024-02-29")).toBe(true);
    expect(isIsoDate("2026-02-29")).toBe(false);
    expect(isIsoDate("2026-02-30")).toBe(false);
    expect(isIsoDate("2026-1-5")).toBe(false);
    expect(isIsoDate("2026-01-01T00:00")).toBe(false);
    expect(validateFilter(ui({ col: "created_at", type: "temporal", op: "on", value: "2026-02-30" }))).toBeTruthy();
  });
});

describe("fromFilters round-trips", () => {
  it("reads back every single-filter operator row", () => {
    const cases: Array<[ChartFilter, FilterUi["op"], string, string]> = [
      [{ col: "country", op: "eq", value: "DE" }, "eq", "DE", ""],
      [{ col: "country", op: "ne", value: "DE" }, "ne", "DE", ""],
      [{ col: "name", op: "like", value: "%acme%" }, "contains", "acme", ""],
      [{ col: "name", op: "not_like", value: "%acme%" }, "not_contains", "acme", ""],
      [{ col: "name", op: "like", value: "acme%" }, "starts_with", "acme", ""],
      [{ col: "name", op: "like", value: "%acme" }, "ends_with", "acme", ""],
      [{ col: "country", op: "in", value: ["DE", "FR"] }, "in", "DE, FR", ""],
      [{ col: "country", op: "not_in", value: ["DE", "FR"] }, "not_in", "DE, FR", ""],
      [{ col: "name", op: "is_null" }, "is_null", "", ""],
      [{ col: "name", op: "is_not_null" }, "is_not_null", "", ""],
      [{ col: "amount", op: "eq", value: 5 }, "eq", "5", ""],
      [{ col: "amount", op: "ne", value: 5 }, "ne", "5", ""],
      [{ col: "amount", op: "gt", value: 5 }, "gt", "5", ""],
      [{ col: "amount", op: "ge", value: 5 }, "ge", "5", ""],
      [{ col: "amount", op: "lt", value: 5 }, "lt", "5", ""],
      [{ col: "amount", op: "le", value: 5 }, "le", "5", ""],
      [{ col: "created_at", op: "lt", value: "2026-01-15" }, "before", "2026-01-15", ""],
      [{ col: "created_at", op: "ge", value: "2026-01-15" }, "on_or_after", "2026-01-15", ""],
      [{ col: "active", op: "eq", value: true }, "is_true", "", ""],
      [{ col: "active", op: "eq", value: false }, "is_false", "", ""],
    ];
    for (const [filter, op, value, value2] of cases) {
      const parsed = fromFilters([filter], COLUMNS);
      expect(parsed).toHaveLength(1);
      expect(parsed[0]).toMatchObject({ col: filter.col, op, value, value2, indices: [0] });
      expect(toFilters(parsed[0])).toEqual([filter]);
    }
  });

  it("case 1: numeric ge + le reads as between; only an exact pair pairs", () => {
    const pair: ChartFilter[] = [
      { col: "amount", op: "ge", value: 10 },
      { col: "amount", op: "le", value: 20 },
    ];
    const parsed = fromFilters(pair, COLUMNS);
    expect(parsed).toHaveLength(1);
    expect(parsed[0]).toMatchObject({ op: "between", value: "10", value2: "20", indices: [0, 1] });
    expect(toFilters(parsed[0])).toEqual(pair);

    const twoGe = fromFilters([
      { col: "amount", op: "ge", value: 10 },
      { col: "amount", op: "ge", value: 15 },
      { col: "amount", op: "le", value: 20 },
    ], COLUMNS);
    expect(twoGe.map((f) => f.op)).toEqual(["ge", "ge", "le"]);
  });

  it("case 2: temporal month bucket reads as between; a single day as on", () => {
    const month: ChartFilter[] = [
      { col: "created_at", op: "ge", value: "2026-01-01" },
      { col: "created_at", op: "lt", value: "2026-02-01" },
    ];
    const parsedMonth = fromFilters(month, COLUMNS);
    expect(parsedMonth).toHaveLength(1);
    expect(parsedMonth[0]).toMatchObject({ op: "between", value: "2026-01-01", value2: "2026-01-31", indices: [0, 1] });
    expect(toFilters(parsedMonth[0])).toEqual(month);

    const day: ChartFilter[] = [
      { col: "created_at", op: "ge", value: "2026-01-15" },
      { col: "created_at", op: "lt", value: "2026-01-16" },
    ];
    const parsedDay = fromFilters(day, COLUMNS);
    expect(parsedDay).toHaveLength(1);
    expect(parsedDay[0]).toMatchObject({ op: "on", value: "2026-01-15", indices: [0, 1] });
    expect(toFilters(parsedDay[0])).toEqual(day);
  });

  it("case 2b: a contradictory temporal ge/lt pair stays two separate chips", () => {
    const contradictory: ChartFilter[] = [
      { col: "created_at", op: "ge", value: "2026-02-01" },
      { col: "created_at", op: "lt", value: "2026-01-01" },
    ];
    const parsed = fromFilters(contradictory, COLUMNS);
    expect(parsed).toHaveLength(2);
    expect(parsed[0]).toMatchObject({ op: "on_or_after", value: "2026-02-01", indices: [0] });
    expect(parsed[1]).toMatchObject({ op: "before", value: "2026-01-01", indices: [1] });
  });

  it("temporal day operators store half-open bounds and round-trip their stored filters", () => {
    const cases: Array<[FilterUi["op"], ChartFilter[]]> = [
      ["before", [{ col: "created_at", op: "lt", value: "2026-01-15" }]],
      ["after", [{ col: "created_at", op: "ge", value: "2026-01-16" }]],
      ["on_or_before", [{ col: "created_at", op: "lt", value: "2026-01-16" }]],
      ["on_or_after", [{ col: "created_at", op: "ge", value: "2026-01-15" }]],
    ];
    for (const [op, stored] of cases) {
      const built = toFilters(ui({ col: "created_at", type: "temporal", op, value: "2026-01-15" }));
      expect(built).toEqual(stored);
      const parsed = fromFilters(stored, COLUMNS);
      expect(parsed).toHaveLength(1);
      expect(toFilters(parsed[0])).toEqual(stored);
    }
    expect(fromFilters([{ col: "created_at", op: "lt", value: "2026-01-15" }], COLUMNS)[0])
      .toMatchObject({ op: "before", value: "2026-01-15" });
    expect(fromFilters([{ col: "created_at", op: "ge", value: "2026-01-15" }], COLUMNS)[0])
      .toMatchObject({ op: "on_or_after", value: "2026-01-15" });
    expect(fromFilters([{ col: "created_at", op: "ge", value: "2026-01-16" }], COLUMNS)[0])
      .toMatchObject({ op: "on_or_after", value: "2026-01-16" });
    expect(fromFilters([{ col: "created_at", op: "lt", value: "2026-01-16" }], COLUMNS)[0])
      .toMatchObject({ op: "before", value: "2026-01-16" });
  });

  it("migrates legacy temporal gt/le to the half-open day bounds", () => {
    const gt = fromFilters([{ col: "created_at", op: "gt", value: "2026-01-15" }], COLUMNS)[0];
    expect(gt).toMatchObject({ op: "after", value: "2026-01-15" });
    expect(toFilters(gt)).toEqual([{ col: "created_at", op: "ge", value: "2026-01-16" }]);
    const le = fromFilters([{ col: "created_at", op: "le", value: "2026-01-15" }], COLUMNS)[0];
    expect(le).toMatchObject({ op: "on_or_before", value: "2026-01-15" });
    expect(toFilters(le)).toEqual([{ col: "created_at", op: "lt", value: "2026-01-16" }]);
  });

  it("excludes a timestamp at 10:00 on day d from after and includes it in on or before", () => {
    const ts = "2026-01-15 10:00:00";
    const after = toFilters(ui({ col: "created_at", type: "temporal", op: "after", value: "2026-01-15" }))[0];
    const onOrBefore = toFilters(ui({ col: "created_at", type: "temporal", op: "on_or_before", value: "2026-01-15" }))[0];
    expect(after).toEqual({ col: "created_at", op: "ge", value: "2026-01-16" });
    expect(onOrBefore).toEqual({ col: "created_at", op: "lt", value: "2026-01-16" });
    expect(ts >= "2026-01-16").toBe(false);
    expect(ts < "2026-01-16").toBe(true);
  });

  it("keeps commas inside a string value and saved in-list items", () => {
    const eq: ChartFilter = { col: "name", op: "eq", value: "Smith, John" };
    const parsedEq = fromFilters([eq], COLUMNS);
    expect(parsedEq).toHaveLength(1);
    expect(parsedEq[0]).toMatchObject({ op: "eq", value: "Smith, John" });
    expect(toFilters(parsedEq[0])).toEqual([eq]);

    const list: ChartFilter = { col: "name", op: "in", value: ["Smith, John", "Doe"] };
    const parsedList = fromFilters([list], COLUMNS);
    expect(parsedList).toHaveLength(1);
    expect(parsedList[0]).toMatchObject({ op: "in", value: "Smith, John, Doe", items: ["Smith, John", "Doe"] });
    expect(toFilters(parsedList[0])).toEqual([list]);
  });

  it("case 4: a drilled hour bucket stays two editable chips", () => {
    const hour: ChartFilter[] = [
      { col: "created_at", op: "ge", value: "2026-01-01 13:00:00" },
      { col: "created_at", op: "lt", value: "2026-01-01 14:00:00" },
    ];
    const parsed = fromFilters(hour, COLUMNS);
    expect(parsed).toHaveLength(2);
    expect(parsed[0]).toMatchObject({ op: "on_or_after", value: "2026-01-01 13:00:00", indices: [0] });
    expect(parsed[1]).toMatchObject({ op: "before", value: "2026-01-01 14:00:00", indices: [1] });
  });

  it("case 3: wildcard patterns map to contains/starts/ends; any other pattern is raw matches", () => {
    const contains = fromFilters([{ col: "name", op: "like", value: "%acme%" }], COLUMNS)[0];
    expect(contains).toMatchObject({ op: "contains", value: "acme" });
    const notContains = fromFilters([{ col: "name", op: "not_like", value: "%acme%" }], COLUMNS)[0];
    expect(notContains).toMatchObject({ op: "not_contains", value: "acme" });
    const starts = fromFilters([{ col: "name", op: "like", value: "acme%" }], COLUMNS)[0];
    expect(starts).toMatchObject({ op: "starts_with", value: "acme" });
    const ends = fromFilters([{ col: "name", op: "like", value: "%acme" }], COLUMNS)[0];
    expect(ends).toMatchObject({ op: "ends_with", value: "acme" });

    const rawLike = fromFilters([{ col: "name", op: "like", value: "a%b" }], COLUMNS)[0];
    expect(rawLike).toMatchObject({ op: "matches", value: "a%b" });
    expect(toFilters(rawLike)).toEqual([{ col: "name", op: "like", value: "a%b" }]);

    const rawNotLike = fromFilters([{ col: "name", op: "not_like", value: "a%b" }], COLUMNS)[0];
    expect(rawNotLike).toMatchObject({ op: "not_matches", value: "a%b" });
    expect(toFilters(rawNotLike)).toEqual([{ col: "name", op: "not_like", value: "a%b" }]);

    const bare = fromFilters([{ col: "name", op: "like", value: "%" }], COLUMNS)[0];
    expect(bare).toMatchObject({ op: "matches", value: "%" });
    expect(toFilters(bare)).toEqual([{ col: "name", op: "like", value: "%" }]);
  });

  it("keeps a pair's original indices when other filters precede or sit between them", () => {
    const filters: ChartFilter[] = [
      { col: "country", op: "eq", value: "DE" },
      { col: "amount", op: "ge", value: 10 },
      { col: "name", op: "is_null" },
      { col: "amount", op: "le", value: 20 },
    ];
    const parsed = fromFilters(filters, COLUMNS);
    expect(parsed.map((f) => [f.op, f.indices])).toEqual([
      ["eq", [0]],
      ["between", [1, 3]],
      ["is_null", [2]],
    ]);
  });

  it("marks a filter on a missing column as an error chip with its raw filter kept", () => {
    const parsed = fromFilters([{ col: "ghost", op: "eq", value: "x" }], COLUMNS);
    expect(parsed).toHaveLength(1);
    expect(parsed[0]).toMatchObject({ col: "ghost", missing: true, indices: [0] });
    expect(chipLabel(parsed[0])).toContain("ghost");
  });
});

describe("chip labels", () => {
  it("renders the operator and value for each kind of filter", () => {
    const label = (f: ChartFilter[]) =>
      chipLabel(fromFilters(f, COLUMNS)[0]);

    expect(label([{ col: "amount", op: "ge", value: 100 }])).toBe("amount ≥ 100");
    expect(label([{ col: "country", op: "in", value: ["DE", "FR"] }])).toBe("country is one of DE, FR");
    expect(label([{ col: "name", op: "like", value: "%acme%" }])).toBe('name contains "acme"');
    expect(label([{ col: "created_at", op: "ge", value: "2026-01-01" }, { col: "created_at", op: "lt", value: "2026-02-01" }]))
      .toBe("created_at between 2026-01-01 and 2026-01-31");
    expect(label([{ col: "active", op: "eq", value: true }])).toBe("active is true");
    expect(label([{ col: "name", op: "is_null" }])).toBe("name is empty");
    expect(label([{ col: "name", op: "like", value: "a%b" }])).toBe('name matches "a%b"');
    expect(operatorText(ui({ col: "amount", type: "numeric", op: "between", value: "10", value2: "20" })))
      .toBe("between 10 and 20");
  });
});
