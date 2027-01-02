import { describe, expect, it } from "vitest";
import { deploymentLines, forwardOnly } from "../rolloutSteps";
import { T0, deployment, step } from "./fakeRollout";

const o = { airflow: true, release: "r8", before: "r7" as string | null, now: T0 + 19_000 };
const confirming = step("confirming", "running", 13, null, { done: 3, total: 4, waiting_for: ["daily_sales"] });
const full = [step("checking", "done", 0, 11), step("pointing", "done", 11, 13), confirming];
const titles = (steps: ReturnType<typeof deploymentLines>) => steps.map((s) => s.title);

describe("deploymentLines with Airflow", () => {
  it("draws the lines of picture 5", () => {
    const lines = deploymentLines(deployment({ steps: full }), o);
    expect(lines.map((l) => [l.title, l.state, l.time])).toEqual([
      ["No approval needed", "done", undefined],
      ["DAG files load", "done", "11s"],
      ["Airflow pointed at r8", "done", "2s"],
      ["Waiting for Airflow to load it", "running", "6 of 60s"],
    ]);
    expect(lines[3]!.detail).toBe("3 of 4 DAGs loaded. Still waiting for daily_sales.");
  });

  it.each([
    ["a browser five minutes behind", -300_000, "0 of 60s"],
    ["a browser five minutes ahead", 300_000, "60 of 60s"],
  ])("%s never counts below 0 or past the limit", (_n, skew, time) => {
    expect(deploymentLines(deployment({ steps: full }), { ...o, now: o.now + skew }).at(-1)!.time).toBe(time);
  });

  it("takes the limit from confirm_seconds", () => {
    expect(deploymentLines(deployment({ steps: full, confirm_seconds: 120 }), o).at(-1)!.time).toBe("6 of 120s");
  });

  it("says how many more DAGs are behind the five names", () => {
    const s = step("confirming", "running", 13, null, { done: 1, total: 9, waiting_for: ["a", "b", "c", "d", "e"] });
    expect(deploymentLines(deployment({ steps: [s] }), o).at(-1)!.detail).toBe("1 of 9 DAGs loaded. Still waiting for a, b, c, d, e and 3 more.");
  });

  it("keeps a failed step failed, with the sentence of its code, then the way back", () => {
    const steps = [step("confirming", "failed", 13, 73, { code: "not_confirmed", done: 3, total: 4 }), step("returning", "running", 73)];
    const lines = deploymentLines(deployment({ status: "failed", steps }), { ...o, now: T0 + 75_000 });
    expect(lines.slice(1).map((l) => [l.title, l.state])).toEqual([
      ["Airflow loaded 3 of 4 DAGs", "failed"],
      ["Put r7 back", "running"],
    ]);
    expect(lines[1]!.detail).toBe("Airflow did not load the release in time.");
  });

  it("clears Airflow when no release was there before", () => {
    const lines = deploymentLines(deployment({ steps: [step("returning", "done", 73, 75)] }), { ...o, before: null });
    expect(titles(lines)).toContain("Airflow cleared");
  });

  it("has no line for starting", () => {
    expect(titles(deploymentLines(deployment({ steps: [step("starting", "running", 13)] }), o))).toEqual(["No approval needed"]);
  });

  it.each([
    ["an unknown step", step("teleporting" as never, "running", 0), "Unknown step", undefined],
    ["an unknown state", step("pointing", "paused" as never, 0), "Unknown step", undefined],
    ["an unknown code", step("pointing", "failed", 0, 1, { code: "cosmic_ray" as never }), "Airflow pointed at r8", "Unknown step"],
  ])("shows %s as unknown", (_n, s, title, detail) => {
    const line = deploymentLines(deployment({ steps: [s] }), o).at(-1)!;
    expect([line.title, line.detail]).toEqual([title, detail]);
  });

  const ok = (user: string, display_name: string) => ({ user, display_name, decision: "approve" as const, at: "2027-01-02T08:00:00Z" });

  it.each([
    ["one of two approvals", "pending_approval" as const, [ok("1", "Minh Pham")], "Waiting for 1 more approval", "running"],
    ["two of two approvals", "deploying" as const, [ok("1", "Minh Pham"), ok("2", "Linh Tran")], "Approved by Minh Pham and Linh Tran", "done"],
  ])("%s", (_n, status, approvals, title, state) => {
    const d = deployment({ status, required_approvals: 2, timeline: { requested_at: "2027-01-02T08:00:00Z", approvals } });
    const line = deploymentLines(d, o)[0]!;
    expect([line.title, line.state]).toEqual([title, state]);
  });
});

describe("deploymentLines without Airflow", () => {
  it("is today's timeline, whatever steps say", () => {
    const d = deployment({ steps: full, timeline: { requested_at: "2027-01-02T08:00:00Z", approvals: [], started_at: "2027-01-02T08:00:01Z" } });
    expect(titles(deploymentLines(d, { ...o, airflow: false }))).toEqual(["Requested", "Deploy started"]);
  });
});

describe("forwardOnly", () => {
  const done = step("confirming", "done", 13, 20, { done: 4, total: 4 });

  it("does not turn a finished step back, and does not drop one", () => {
    const back = step("returning", "running", 20);
    expect(forwardOnly([done, back], [confirming])).toEqual([done, back]);
  });

  it("does not count DAGs backwards", () => {
    const fewer = { ...confirming, done: 2 };
    expect(forwardOnly([confirming], [fewer])).toEqual([confirming]);
  });

  it("goes from confirming to returning between two reads", () => {
    const failed = step("confirming", "failed", 13, 73, { code: "not_confirmed" });
    const back = step("returning", "running", 73);
    expect(forwardOnly([confirming], [failed, back])).toEqual([failed, back]);
  });
});
