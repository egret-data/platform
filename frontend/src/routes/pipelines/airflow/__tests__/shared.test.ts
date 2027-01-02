import { describe, expect, it } from "vitest";
import { GRID_LETTER, runState, taskState, taskType } from "../runStates";
import { failureTitle, blockedSentence, reasonSentence, duration, ago } from "../runTexts";
import { listPath, pipelinePath, releasePath, runPath, taskPath } from "../airflowPaths";
import { newest, pollEvery } from "../runsApi";
import type { AirflowFailure } from "../airflowRunTypes";

const run = (state: string, extra: { interrupted?: boolean; stopping?: boolean } = {}) =>
  runState({ state: state as never, interrupted: false, stopping: false, ...extra }).label;

const failure = (f: Partial<AirflowFailure>): AirflowFailure => ({
  task: { task_id: "fct_sales.run", map_index: -1 }, display_name: "fct_sales.run", tries: 2, reason: null,
  message: null, stopped_by: null, did_not_run: { count: 0, names: [] }, last_built: null, ...f,
});

describe("states", () => {
  it("names a run, and anything new is Unknown", () => {
    expect([run("queued"), run("running"), run("success"), run("failed")]).toEqual(["Queued", "Running", "Success", "Failed"]);
    expect(run("failed", { interrupted: true })).toBe("Interrupted");
    expect(run("running", { stopping: true })).toBe("Stopping");
    expect(run("failed", { stopping: true })).toBe("Failed");
    expect(run("paused_by_moon")).toBe("Unknown");
    expect(run("constructor")).toBe("Unknown");
  });

  it("names a task, and anything new is Unknown", () => {
    expect(taskState("upstream_failed").label).toBe("Upstream failed");
    expect(taskState(null).label).toBe("Not started");
    expect(taskState("up_for_retry").label).toBe("Up for retry");
    expect(taskState("zzz").label).toBe("Unknown");
    expect(taskState("toString").label).toBe("Unknown");
  });

  it("maps every letter of the grid", () => {
    expect(Object.fromEntries(Object.entries(GRID_LETTER))).toEqual({
      n: "none", c: "scheduled", q: "queued", r: "running", s: "success", f: "failed", k: "skipped",
      u: "upstream_failed", t: "up_for_retry", e: "up_for_reschedule", d: "deferred", x: "restarting",
      m: "removed", w: "awaiting_input", "?": "unknown",
    });
  });

  it("names a task type", () => {
    expect(taskType({ kind: "dbt_model", operator: "X" })).toBe("dbt model");
    expect(taskType({ kind: "dbt_test", operator: "X" })).toBe("dbt tests");
    expect(taskType({ kind: "sensor", operator: "SqlSensor" })).toBe("SqlSensor");
    expect(taskType({ kind: "other", operator: null })).toBe("Unknown");
  });
});

describe("words", () => {
  it("writes the failure", () => {
    expect(failureTitle(failure({}))).toBe("fct_sales.run failed after 2 tries");
    expect(failureTitle(failure({ tries: 1 }))).toBe("fct_sales.run failed");
    expect(failureTitle(failure({ reason: "stopped", stopped_by: { id: "p", display_name: "Linh Tran" } }))).toBe("Stopped by Linh Tran");
    expect(failureTitle(failure({ task: null, display_name: null, tries: null }))).toBe("The run failed");
    expect(reasonSentence(failure({ reason: "out_of_memory" }))).toBe("The task used more memory than it may.");
    expect(reasonSentence(failure({}))).toBe("The task failed without a message. Open the log.");
    expect(reasonSentence(failure({ message: "boom" }))).toBeNull();
    expect(reasonSentence(failure({ reason: "new_reason" as never }))).toBe("The task failed without a message. Open the log.");
    expect(reasonSentence(failure({ reason: "stopped" }))).toBeNull();
  });

  it("lists what did not run, five names and a count", () => {
    expect(blockedSentence({ count: 0, names: [] })).toBeNull();
    expect(blockedSentence({ count: 1, names: ["a"] })).toBe("It blocks 1 task: a did not run.");
    expect(blockedSentence({ count: 2, names: ["fct_sales.test", "send_report"] })).toBe("It blocks 2 tasks: fct_sales.test and send_report did not run.");
    expect(blockedSentence({ count: 12, names: ["a", "b", "c", "d", "e"] })).toBe("It blocks 12 tasks: a, b, c, d, e and 7 more did not run.");
  });

  it("writes a duration and an age that is never in the future", () => {
    expect([duration(null), duration(7.4), duration(190.2), duration(1344), duration(7260)]).toEqual(["—", "7s", "3m 10s", "22m 24s", "2h 1m"]);
    expect(ago(new Date(Date.now() + 5 * 60_000).toISOString())).toBe("a few seconds ago");
    expect(ago(new Date(Date.now() - 8 * 3_600_000).toISOString())).toBe("8 hours ago");
  });
});

describe("addresses", () => {
  const ids = [".", "..", "a/b", "%2e", "x".repeat(250), "báo_cáo", "a?b#c&d=e"];

  it("carries a DAG or task name in the query only, whatever is in it", () => {
    for (const id of ids) {
      const pipeline = new URL(pipelinePath("ws", "env", id, { tab: "code", runs: 25, run: "r1" }), "http://x");
      expect(pipeline.pathname).toBe("/pipelines/ws/airflow/env/pipeline");
      expect(pipeline.searchParams.get("dag")).toBe(id);
      expect(pipeline.searchParams.get("tab")).toBe("code");
      const task = new URL(taskPath("ws", "run-1", id, { try: 2, tab: "log" }), "http://x");
      expect(task.pathname).toBe("/pipelines/ws/airflow/runs/run-1/task");
      expect(task.searchParams.get("task")).toBe(id);
    }
  });

  it("names the other pages", () => {
    expect(pipelinePath("w s", "e", "d")).toBe("/pipelines/w%20s/airflow/e/pipeline?dag=d");
    expect(runPath("ws", "r")).toBe("/pipelines/ws/airflow/runs/r");
    expect(releasePath("ws", "p", "rel")).toBe("/pipelines/ws/deploy/p/releases/rel");
    expect(listPath("ws", {})).toBe("/pipelines/ws");
    expect(listPath("ws", { env: "staging", tab: "failed" })).toBe("/pipelines/ws?env=staging&tab=failed");
  });
});

describe("reading", () => {
  it("polls faster while something runs", () => {
    expect(pollEvery(true)).toBe(5000);
    expect(pollEvery(false)).toBe(30000);
  });

  it("does not let a late answer replace a newer one", () => {
    const older = { as_of: "2027-01-02T07:00:00Z" };
    const newer = { as_of: "2027-01-02T07:00:05Z" };
    expect(newest(newer, older)).toBe(newer);
    expect(newest(older, newer)).toBe(newer);
    expect(newest<{ as_of: string | null }>(newer, { as_of: null })).toEqual({ as_of: null });
    expect(newest(undefined, older)).toBe(older);
  });
});
