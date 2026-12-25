import { describe, it, expect } from "vitest";
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { buildPivot, type PivotInput } from "../engine";
import { GOLDEN_CASES, fixtureInput, type FixtureInput } from "./goldenCases";

/**
 * The shared pivot fixtures (G4 T1). The Rust layout (G4 T2) reads the same files and must give the
 * same labels, order, totals and percentages, so the browser and the server can never disagree
 * about what a pivot contains. Each file is `{ name, input, output }`: `input` is a `PivotInput`
 * with `collapsed` as an array, `output` is `buildPivot(input)` as JSON.
 */
const DIR = resolve(__dirname, "../../../../../../crates/egret-sheets/tests/fixtures/pivot");
const MIN_FIXTURES = 20;

interface Fixture { name: string; input: FixtureInput; output: unknown }

const toInput = (i: FixtureInput): PivotInput => ({ ...i, collapsed: new Set(i.collapsed) });
const asJson = (v: unknown): unknown => JSON.parse(JSON.stringify(v));

if (process.env.UPDATE_PIVOT_GOLDEN === "1") {
  mkdirSync(DIR, { recursive: true });
  for (const c of GOLDEN_CASES) {
    const input = fixtureInput(c);
    const fixture: Fixture = { name: c.name, input, output: asJson(buildPivot(toInput(input))) };
    writeFileSync(resolve(DIR, `${c.name}.json`), `${JSON.stringify(fixture, null, 2)}\n`);
  }
}

const files = existsSync(DIR) ? readdirSync(DIR).filter((f) => f.endsWith(".json")).sort() : [];

describe("pivot golden fixtures", () => {
  it(`has a fixture for every case, and at least ${MIN_FIXTURES}`, () => {
    expect(files.length).toBeGreaterThanOrEqual(MIN_FIXTURES);
    expect(files).toEqual(GOLDEN_CASES.map((c) => `${c.name}.json`).sort());
  });

  it.each(GOLDEN_CASES.map((c) => c.name))("%s: the stored input is the case's rollup", (name) => {
    const c = GOLDEN_CASES.find((g) => g.name === name);
    const fixture = JSON.parse(readFileSync(resolve(DIR, `${name}.json`), "utf8")) as Fixture;
    expect(fixture.name).toBe(name);
    expect(fixture.input).toEqual(asJson(c && fixtureInput(c)));
  });

  it.each(files)("%s: buildPivot gives the stored output", (file) => {
    const fixture = JSON.parse(readFileSync(resolve(DIR, file), "utf8")) as Fixture;
    expect(asJson(buildPivot(toInput(fixture.input)))).toEqual(fixture.output);
  });
});
