import { describe, expect, it } from "vitest";
import { axisLabel, buildRows, columnLabels, legendStates, windowOf } from "../gridModel";
import { fakeAirflow } from "./fakeAirflowRuns";
import { NOW } from "./now";

const fake = fakeAirflow(NOW);
const grid = fake.grid("daily_sales");
const rows = (open: Record<string, boolean> = {}, chosen = 13, tasks = grid.tasks, runs = grid.runs) =>
  buildRows(tasks, runs, open, chosen);
const labels = (r: ReturnType<typeof rows>) => r.map((x) => (x.kind === "divider" ? "--" : `${"  ".repeat(x.depth)}${x.label}`));

describe("gridModel", () => {
  it("puts groups before their tasks, open by default", () => {
    expect(labels(rows())).toEqual([
      "wait_for_orders", "stg_orders", "  stg_orders.run", "  stg_orders.test",
      "fct_sales", "  fct_sales.run", "  fct_sales.test", "send_report",
    ]);
  });

  it("reads each letter at the place of its task", () => {
    const last = (label: string) => rows().flatMap((r) => (r.kind !== "divider" && r.label === label ? [r.cells[13]] : []))[0];
    expect(last("wait_for_orders")).toBe("success");
    expect(last("fct_sales.run")).toBe("failed");
    expect(last("fct_sales.test")).toBe("upstream_failed");
    expect(last("send_report")).toBe("upstream_failed");
  });

  it("shows the worst state on a closed group, and hides its tasks", () => {
    const closed = rows({ fct_sales: false });
    expect(labels(closed)).not.toContain("  fct_sales.run");
    const group = closed.find((r) => r.kind === "group" && r.label === "fct_sales")!;
    expect(group.kind !== "divider" && group.cells[13]).toBe("failed");
  });

  it("starts groups closed above 200 tasks, and handles a group inside a group", () => {
    const many = Array.from({ length: 201 }, (_, i) => ({ ...grid.tasks[0], task_id: `t${i}`, display_name: `t${i}`, groups: ["a", "b"] }));
    const runs = grid.runs.map((r) => ({ ...r, states: "s".repeat(200) + "u" }));
    expect(labels(rows({}, 13, many, runs))).toEqual(["a"]);
    const opened = rows({ a: true }, 13, many, runs);
    expect(labels(opened)).toEqual(["a", "  b"]);
    const a = opened[0];
    expect(a.kind !== "divider" && a.cells[0]).toBe("upstream_failed");
  });

  it("knows a task not in a run, an unknown letter and a short string", () => {
    const runs = [{ ...grid.runs[0], states: "-Z" }];
    const r = rows({}, 0, grid.tasks, runs).filter((x) => x.kind === "task");
    expect(r.map((x) => x.cells[0]).slice(0, 3)).toEqual([null, "unknown", null]);
  });

  it("counts mapped copies of the chosen run and puts tasks outside the graph below", () => {
    const tasks = grid.tasks.map((t, i) => (i === 5 ? { ...t, in_graph: false } : i === 0 ? { ...t, has_copies: true } : t));
    const runs = grid.runs.map((r, i) => ({ ...r, copies: i === 13 ? { "0": 12 } : { "0": 3 } }));
    const built = rows({}, 13, tasks, runs);
    expect(built[0]).toMatchObject({ copies: 12, hasCopies: true });
    expect(labels(built).slice(-2)).toEqual(["--", "send_report"]);
  });

  it("labels the columns with the day, and the time when a day has two runs", () => {
    const twice = [grid.runs[11], grid.runs[12], { ...grid.runs[13], run: { ...grid.runs[13].run, run_after: grid.runs[12].run.run_after } }];
    expect(columnLabels(twice)).toEqual([{ day: "31", time: null }, { day: "1", time: "06:00" }, { day: "1", time: "06:00" }]);
  });

  it("names the scale in round units and the states that are there", () => {
    expect([axisLabel(1344), axisLabel(672), axisLabel(45), axisLabel(9000)]).toEqual(["22m", "11m", "45s", "2.5h"]);
    expect(legendStates(rows())).toEqual(["success", "failed", "upstream_failed"]);
  });

  it("draws only the rows near the window of a long grid, and the one that has the focus", () => {
    expect(windowOf(8, 0, 800, 0)).toEqual(Array.from({ length: 8 }, (_, i) => i));
    const some = windowOf(1000, -2800, 560, 900);
    expect(some.length).toBeLessThan(60);
    expect(some).toContain(100);
    expect(some).toContain(900);
    expect(some).not.toContain(500);
  });
});
