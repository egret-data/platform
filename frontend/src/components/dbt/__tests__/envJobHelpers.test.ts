import { describe, expect, it } from "vitest";
import { envVarNameProblem, fromRows } from "@/routes/dbt/deploy/envVars";
import { ENV_NAME_RE, parseSteps, stepProblem, stepsProblem, timeoutProblem } from "@/routes/dbt/deploy/jobSteps";

describe("environment variable names", () => {
  it.each(["DB_TOKEN", "api_secret", "Warehouse_Password", "EGRET_ANYTHING", "egret_x"])("refuses %s", (n) => {
    expect(envVarNameProblem(n)).toMatch(/not allowed/);
  });
  it.each(["DBT_TARGET", "TOKEN_COUNT", "SECRETARY", "PASSWORDS"])("accepts %s", (n) => {
    expect(envVarNameProblem(n)).toBeNull();
  });
  it("refuses a name with a space or a leading digit", () => {
    expect(envVarNameProblem("1A")).toMatch(/letters/);
    expect(envVarNameProblem("A B")).toMatch(/letters/);
  });
  it("drops blank rows, keeps order and reports a duplicate", () => {
    expect(fromRows([{ name: "A", value: "1" }, { name: "", value: "" }, { name: "B", value: "" }]).vars).toEqual({ A: "1", B: "" });
    expect(fromRows([{ name: "A", value: "1" }, { name: "A", value: "2" }]).error).toMatch(/twice/);
    expect(fromRows([{ name: "", value: "x" }]).error).toMatch(/needs a name/);
    expect(fromRows([{ name: "X_TOKEN", value: "x" }]).error).toMatch(/X_TOKEN/);
  });
});

describe("job steps", () => {
  it("accepts the allowed commands, with and without arguments", () => {
    for (const s of ["build", "run --select tag:daily", "source freshness", "compile"]) expect(stepProblem(s)).toBeNull();
  });
  it("refuses a leading dbt, an unknown command and a look-alike", () => {
    expect(stepProblem("dbt build")).toMatch(/without the leading dbt/);
    expect(stepProblem("deps")).toMatch(/Use one of/);
    expect(stepProblem("builder")).toMatch(/Use one of/);
    expect(stepProblem("source")).toMatch(/Use one of/);
  });
  it("points a docs step at the Generate docs switch instead of the command list", () => {
    // QA typed `docs generate` as step 3 of a job (e2e2 shot 37); the server refuses it, as docs come from the switch.
    for (const s of ["docs generate", "docs serve"]) expect(stepProblem(s)).toMatch(/Generate docs after the run/);
    expect(stepsProblem(["seed", "build", "docs generate"])).toMatch(/^Step 3: .*Generate docs after the run/);
  });
  it("needs 1 to 20 steps and names the bad one", () => {
    expect(stepsProblem([])).toMatch(/at least one/);
    expect(stepsProblem(Array(21).fill("build"))).toMatch(/at most 20/);
    expect(stepsProblem(["build", "oops"])).toMatch(/^Step 2:/);
    expect(parseSteps("build\n\n  test  \n")).toEqual(["build", "test"]);
  });
  it("bounds the timeout to whole minutes, 1 to 1440", () => {
    expect(timeoutProblem(1)).toBeNull();
    expect(timeoutProblem(1440)).toBeNull();
    expect(timeoutProblem(0)).not.toBeNull();
    expect(timeoutProblem(1441)).not.toBeNull();
    expect(timeoutProblem(1.5)).not.toBeNull();
    expect(timeoutProblem(NaN)).not.toBeNull();
  });
  it("matches the server's environment name rule", () => {
    expect(ENV_NAME_RE.test("prod_1")).toBe(true);
    expect(ENV_NAME_RE.test("1prod")).toBe(false);
    expect(ENV_NAME_RE.test("Prod")).toBe(false);
    expect(ENV_NAME_RE.test("a".repeat(33))).toBe(false);
  });
});
