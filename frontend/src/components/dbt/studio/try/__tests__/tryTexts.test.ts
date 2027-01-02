import { describe, expect, it } from "vitest";
import { DbtDagTaskKind, type DbtDagCheckTask, type DbtGitStatusDto } from "@/api/generated/model";
import { dagsOfFile, endText, isDagFile, lineTitle, needsPush, newestTry, realTasks, sentence, sharedText } from "../tryTexts";
import { aTry } from "./fakeTry";

const task = (task_id: string, kind: DbtDagCheckTask["kind"], operator = "PythonOperator"): DbtDagCheckTask => ({ task_id, kind, operator });
const status = (over: Partial<DbtGitStatusDto> = {}): DbtGitStatusDto => ({ branch: "feat/x", upstream: "origin/feat/x", protected_branch: false, ahead: 0, behind: 0, changes: [], ...over });

describe("which file can be tried", () => {
  it.each([
    ["dags/a.py", true],
    ["dags/sub/a.py", true],
    ["dags_old/a.py", false],
    ["models/dags/a.py", false],
    ["dags/a.sql", false],
    ["dags", false],
  ])("%s: %s", (path, expected) => {
    expect(isDagFile(path, "dags")).toBe(expected);
  });

  it("reads the folder of the project, with or without a slash, and offers nothing without one", () => {
    expect(isDagFile("airflow/dags/a.py", "airflow/dags/")).toBe(true);
    expect(isDagFile("dags/a.py", "airflow/dags")).toBe(false);
    expect(isDagFile("a.py", "")).toBe(false);
    expect(isDagFile("dags/a.py", undefined)).toBe(false);
    expect(isDagFile(null, "dags")).toBe(false);
  });

  it("takes the DAGs of the check by the path of the file", () => {
    const dags = [{ dag_id: "a", file: "dags/a.py" }, { dag_id: "b", file: "dags/a.py" }, { dag_id: "c", file: "dags/c.py" }];
    expect(dagsOfFile(dags, "dags/a.py").map((d) => d.dag_id)).toEqual(["a", "b"]);
    expect(dagsOfFile(dags, "dags/none.py")).toEqual([]);
  });
});

describe("is everything pushed", () => {
  it.each([
    ["a clean pushed branch", status(), false, false],
    ["commits not pushed", status({ ahead: 1 }), false, true],
    ["no upstream", status({ upstream: null }), false, true],
    ["a changed file", status({ changes: [{ path: "a", status: "modified" } as never] }), false, true],
    ["unsaved text in the editor", status(), true, true],
    ["only behind", status({ behind: 2 }), false, false],
  ])("%s", (_name, s, dirty, expected) => {
    expect(needsPush(s, dirty)).toBe(expected);
  });
});

describe("the sentences of the dialog", () => {
  it("names the release that is replaced, or says staging is cleared", () => {
    expect(sharedText("staging", "r7")).toBe("While you try, it runs your branch instead of r7, and its schedules are paused. Egret puts r7 back when the run ends.");
    expect(sharedText("staging", null)).toBe("While you try, it runs your branch, and its schedules are paused. Egret clears staging when the run ends.");
  });

  it("names mail first, then other tasks, at most five", () => {
    const tasks = [task("wait", DbtDagTaskKind.sensor), task("run", DbtDagTaskKind.dbt), task("load_rates", DbtDagTaskKind.other), task("send_report", DbtDagTaskKind.mail, "EmailOperator")];
    expect(realTasks(tasks)).toBe("send_report will send its email, load_rates (PythonOperator).");
    const many = Array.from({ length: 8 }, (_, i) => task(`t${i}`, DbtDagTaskKind.other));
    expect(realTasks(many)).toBe("t0 (PythonOperator), t1 (PythonOperator), t2 (PythonOperator), t3 (PythonOperator), t4 (PythonOperator), and 3 more.");
    expect(realTasks([task("run", DbtDagTaskKind.dbt)])).toBe("");
  });

  it("writes a server sentence with a capital and a full stop", () => {
    expect(sentence("this DAG has a run in progress on this environment")).toBe("This DAG has a run in progress on this environment.");
    expect(sentence("The environment uses an Airflow instance, unmap it first.")).toBe("The environment uses an Airflow instance, unmap it first.");
  });
});

describe("the try the tab shows", () => {
  it("is the newest one of this branch, whatever the order of the answer", () => {
    const items = [
      aTry({ id: "old", created_at: "2027-01-02T01:00:00Z" }),
      aTry({ id: "other", branch: "feat/other", created_at: "2027-01-02T09:00:00Z" }),
      aTry({ id: "new", created_at: "2027-01-02T02:00:00Z" }),
    ];
    expect(newestTry(items, "feat/daily-sales")?.id).toBe("new");
    expect(newestTry(items, "feat/none")).toBeNull();
  });
});

describe("the four lines", () => {
  const line = (name: "checking" | "loading" | "running" | "returning", done = 0, total = 0) => ({ line: name, state: "running" as const, done, total });

  it("names each, with the count of tasks and the release that goes back", () => {
    expect(lineTitle(line("checking"), "r7", "staging")).toBe("DAG files load");
    expect(lineTitle(line("loading"), "r7", "staging")).toBe("Airflow loaded the branch");
    expect(lineTitle(line("running", 3, 6), "r7", "staging")).toBe("Run the DAG once: 3 of 6 tasks done");
    expect(lineTitle(line("running"), "r7", "staging")).toBe("Run the DAG once");
    expect(lineTitle(line("returning"), "r7", "staging")).toBe("Put release r7 back");
    expect(lineTitle(line("returning"), null, "staging")).toBe("Clear staging");
  });
});

describe("how a try ended", () => {
  const done = (over: Parameters<typeof aTry>[0]) => endText(aTry({ state: "done", ...over }));

  it("says what happened and that staging is back", () => {
    expect(done({ outcome: "passed" })).toBe("The run passed. Staging is back on r7.");
    expect(done({ outcome: "run_failed", tasks: [{ task_id: "fct_sales.run", state: "failed" }] })).toBe("The run failed in fct_sales.run. Staging is back on r7.");
    expect(done({ outcome: "run_failed", tasks: [] })).toBe("The run failed. Staging is back on r7.");
    expect(done({ outcome: "not_loaded" })).toBe("Airflow did not load your branch. Staging is back on r7.");
    expect(done({ outcome: "stopped", stopped_by: { id: "u3", display_name: "Minh Pham" } })).toBe("Stopped by Minh Pham. Staging is back on r7.");
    expect(done({ outcome: "time_limit" })).toBe("The run took longer than 2 hours and was stopped. Staging is back on r7.");
    expect(done({ outcome: "error" })).toBe("The try could not be finished. Staging is back on r7.");
  });

  it("does not say staging is back before it is", () => {
    expect(endText(aTry({ state: "returning", outcome: "passed" }))).toBe("The run passed. Putting r7 back…");
    expect(endText(aTry({ state: "returning", outcome: "passed", release_before: null }))).toBe("The run passed. Clearing staging…");
  });

  it("says why staging is not back while its Airflow is stopped", () => {
    expect(endText(aTry({ state: "returning", outcome: "passed", waiting_for_instance: true }))).toBe("The run passed. Staging is not back yet: its Airflow is stopped.");
    expect(endText(aTry({ state: "returning", waiting_for_instance: true, release_before: null }))).toBe("Staging is not cleared yet: its Airflow is stopped.");
  });

  it("has the second forms without a release", () => {
    expect(done({ outcome: "passed", release_before: null })).toBe("The run passed. Staging is cleared.");
  });

  it("has nothing to say while the run goes on", () => {
    expect(endText(aTry())).toBeNull();
  });
});
