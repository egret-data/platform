import { describe, expect, it } from "vitest";
import { argsFromRows, argsProblem, macroProblem, rowProblem, rowsFromArgs, type ArgRow } from "./runOperationModel";

const row = (name: string, kind: ArgRow["kind"], value: string): ArgRow => ({ name, kind, value });

describe("macroProblem", () => {
  it("accepts a plain lowercase macro name", () => {
    for (const m of ["iceberg_maintenance", "_x", "a", "a".repeat(64)]) expect(macroProblem(m)).toBeNull();
  });
  it("says the macro is required when it is empty or not a string", () => {
    for (const m of ["", undefined, null, 5]) expect(macroProblem(m)).toBe("macro is required");
  });
  it("refuses a package prefix, dash, space, uppercase, template, a digit first and 65 characters", () => {
    const plain = "macro must be a plain macro name: lowercase letters, digits and _ (no package prefix)";
    for (const m of ["pkg.iceberg", "a-b", "a b", "Iceberg", "{{ x }}", "1abc", "a".repeat(65), "é", " x", "x\n"]) expect(macroProblem(m), JSON.stringify(m)).toBe(plain);
  });
  it("refuses secret() in the macro with its own message", () => {
    expect(macroProblem("{{ secret('K') }}")).toBe("secret() cannot be used in a run_operation");
  });
});

describe("rowProblem", () => {
  it("accepts each type", () => {
    expect(rowProblem(row("retention_days", "integer", "7"), [])).toBeNull();
    expect(rowProblem(row("dry_run", "boolean", "false"), [])).toBeNull();
    expect(rowProblem(row("who", "string", "me"), [])).toBeNull();
    expect(rowProblem(row("tables", "list", "orders\ncustomers"), [])).toBeNull();
  });
  it("allows a well-formed template and refuses a stray brace", () => {
    expect(rowProblem(row("day", "string", "{{ partition }}"), [])).toBeNull();
    for (const v of ["{x}", "a}b", "{{ partition", "x }}"]) expect(rowProblem(row("day", "string", v), []), v).toBe("an args value cannot hold { or }");
  });
  it("refuses secret() in a value", () => {
    expect(rowProblem(row("k", "string", "{{ secret('A') }}"), [])).toBe("secret() cannot be used in a run_operation");
    expect(rowProblem(row("k", "list", "a\nsecret('A')"), [])).toBe("secret() cannot be used in a run_operation");
  });
  it("refuses a control character and a string over 1024", () => {
    expect(rowProblem(row("k", "string", "a\u0007b"), [])).toBe("an args value cannot hold a control character");
    expect(rowProblem(row("k", "string", "x".repeat(1025)), [])).toBe("an args string is at most 1024 characters");
    expect(rowProblem(row("k", "string", "x".repeat(1024)), [])).toBeNull();
  });
  it("refuses a bad name, an empty name and a duplicate", () => {
    const name = "an args name must be letters, digits and _";
    for (const n of ["", "1a", "a-b", "a b", "a.b", "x".repeat(65)]) expect(rowProblem(row(n, "string", "v"), []), n).toBe(name);
    const a = row("a", "string", "1");
    expect(rowProblem(row("a", "string", "2"), [a, row("a", "string", "2")])).toBe("Two args are called a. Give each its own name.");
  });
  it("refuses an integer that is not whole, is empty, or is not safe", () => {
    for (const v of ["", "1.5", "1e3", "abc", "9007199254740993", " 7"]) expect(rowProblem(row("n", "integer", v), []), v).toBe("an args value must be a string, an integer, a boolean or a list of those");
    expect(rowProblem(row("n", "integer", "-3"), [])).toBeNull();
  });
  it("refuses a boolean other than true or false, and a list over 100 items", () => {
    expect(rowProblem(row("b", "boolean", "yes"), [])).toBe("an args value must be a string, an integer, a boolean or a list of those");
    expect(rowProblem(row("l", "list", Array.from({ length: 101 }, (_, i) => `t${i}`).join("\n")), [])).toBe("an args list has at most 100 items");
    expect(rowProblem(row("l", "list", Array.from({ length: 100 }, (_, i) => `t${i}`).join("\n")), [])).toBeNull();
  });
  it("refuses a value the editor cannot draw (nested object, float, null, list in list)", () => {
    const { rows } = rowsFromArgs({ a: { x: 1 }, b: 1.5, c: null, d: [["x"]] });
    for (const r of rows) expect(rowProblem(r, rows), r.name).toBe("an args value must be a string, an integer, a boolean or a list of those");
  });
});

describe("rowsFromArgs / argsFromRows", () => {
  it("round-trips the spec example in order", () => {
    const args = { retention_days: 7, tables: ["orders", "customers"], dry_run: false, day: "{{ partition }}" };
    const { rows, problem } = rowsFromArgs(args);
    expect(problem).toBeNull();
    expect(rows.map((r) => r.kind)).toEqual(["integer", "list", "boolean", "string"]);
    expect(argsFromRows(rows)).toEqual(args);
    expect(Object.keys(argsFromRows(rows))).toEqual(Object.keys(args));
  });
  it("reads nothing, an array or a scalar as 'args must be an object'", () => {
    expect(rowsFromArgs(undefined)).toEqual({ rows: [], problem: null });
    for (const v of [[1], "x", 3, null]) expect(rowsFromArgs(v).problem, JSON.stringify(v)).toBe("args must be an object");
  });
  it("keeps a list of integers it cannot draw as it is, with no problem", () => {
    const { rows } = rowsFromArgs({ ids: [1, 2] });
    expect(rowProblem(rows[0], rows)).toBeNull();
    expect(argsFromRows(rows)).toEqual({ ids: [1, 2] });
  });
  it("keeps a nested object as it is, so the form never rewrites it", () => {
    const { rows } = rowsFromArgs({ o: { a: 1 } });
    expect(argsFromRows(rows)).toEqual({ o: { a: 1 } });
  });
  it("drops a row with no name when it builds the object, and a boolean is a boolean", () => {
    expect(argsFromRows([row("", "string", "x"), row("b", "boolean", "true"), row("n", "integer", "-4"), row("l", "list", "a\n\n b ")])).toEqual({ b: true, n: -4, l: ["a", "b"] });
  });
});

describe("argsProblem", () => {
  it("refuses more than 32 keys", () => {
    const many = (n: number) => Array.from({ length: n }, (_, i) => row(`k${i}`, "integer", "1"));
    expect(argsProblem(many(33))).toBe("args has at most 32 keys");
    expect(argsProblem(many(32))).toBeNull();
  });
  it("refuses args over 16 KiB", () => {
    const big = Array.from({ length: 17 }, (_, i) => row(`k${i}`, "string", "x".repeat(1000)));
    expect(argsProblem(big)).toBe("args are over 16 KiB");
  });
});

describe("the editor model around run-operation", () => {
  it("keeps select and exclude between dbt commands, but never into or out of run-operation", async () => {
    const { keptParams, stepSummary, takesSelector, STEP_LABEL } = await import("./editorModel");
    expect(keptParams("dbt.build", "dbt.test", { select: "a" })).toEqual({ select: "a" });
    expect(keptParams("dbt.build", "dbt.run_operation", { select: "a", exclude: "b" })).toEqual({});
    expect(keptParams("dbt.run_operation", "dbt.build", { macro: "m", args: { a: 1 } })).toEqual({});
    expect(keptParams("dbt.run_operation", "dbt.run_operation", { macro: "m" })).toEqual({ macro: "m" });
    expect(takesSelector("dbt.run_operation")).toBe(false);
    expect(takesSelector("dbt.build")).toBe(true);
    expect(STEP_LABEL["dbt.run_operation"]).toBe("dbt run-operation");
    expect(stepSummary({ id: "x", type: "dbt.run_operation", params: { macro: "vacuum_logs", select: "ignored" } } as never)).toBe("macro vacuum_logs");
    expect(stepSummary({ id: "x", type: "dbt.run_operation", params: {} } as never)).toBe("no macro yet");
  });
});
