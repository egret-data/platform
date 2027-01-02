import { describe, expect, it } from "vitest";
import { DbtDagTaskKind, type DbtDagCheckTask, type DbtGitStatusDto } from "@/api/generated/model";
import { dagsOfFile, isDagFile, needsPush, realTasks, sentence, sharedText } from "../tryTexts";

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
