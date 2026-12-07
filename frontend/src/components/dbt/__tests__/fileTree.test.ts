import { describe, expect, it } from "vitest";
import type { DbtFileEntryDto } from "@/api/generated/model";
import { ancestors, buildTree, duplicateName, languageFor, validateNewName, visibleRows } from "../fileTree";

const f = (path: string, over: Partial<DbtFileEntryDto> = {}): DbtFileEntryDto => ({
  path, name: path.split("/").pop()!, kind: "file", size: 10, ...over,
});
const d = (path: string, over: Partial<DbtFileEntryDto> = {}): DbtFileEntryDto => f(path, { kind: "dir", size: null, ...over });

// Unsorted on purpose, children before parents, one parent directory missing.
const LIST: DbtFileEntryDto[] = [
  f("models/staging/stg_orders.sql", { git_status: "M" }),
  f("README.md"),
  d("models"),
  f("models/orders.sql"),
  f("dbt_project.yml"),
  f("seeds/raw.csv", { git_status: "?" }),
  d("macros"),
  f("models/Zeta.sql"),
];

describe("buildTree", () => {
  const tree = buildTree(LIST);

  it("puts directories before files and sorts each group by name, ignoring case", () => {
    expect(tree.map((n) => n.name)).toEqual(["macros", "models", "seeds", "dbt_project.yml", "README.md"]);
    const models = tree.find((n) => n.name === "models")!;
    expect(models.children.map((n) => n.name)).toEqual(["staging", "orders.sql", "Zeta.sql"]);
  });

  it("makes up a directory the list leaves out, so no file is lost", () => {
    const seeds = tree.find((n) => n.name === "seeds")!;
    expect(seeds.kind).toBe("dir");
    expect(seeds.children.map((n) => n.path)).toEqual(["seeds/raw.csv"]);
  });

  it("flags a directory with a dot when anything below it changed, and leaves clean ones alone", () => {
    const byName = Object.fromEntries(tree.map((n) => [n.name, n]));
    expect(byName.models.flag).toBe("•");
    expect(byName.models.children.find((n) => n.name === "staging")!.flag).toBe("•");
    expect(byName.seeds.flag).toBe("•");
    expect(byName.macros.flag).toBeNull();
  });

  it("keeps a file's own git flag", () => {
    const staging = tree.find((n) => n.name === "models")!.children.find((n) => n.name === "staging")!;
    expect(staging.children[0].flag).toBe("M");
  });

  it("keeps deleted files visible with their D flag", () => {
    const t = buildTree([d("models"), f("models/old.sql", { git_status: "D" })]);
    expect(t[0].children[0]).toMatchObject({ name: "old.sql", flag: "D" });
  });
});

describe("visibleRows", () => {
  const tree = buildTree(LIST);
  it("shows only the top level when nothing is expanded", () => {
    expect(visibleRows(tree, new Set()).map((r) => r.node.name)).toEqual(["macros", "models", "seeds", "dbt_project.yml", "README.md"]);
  });
  it("shows an expanded directory's children, one level deeper, in place", () => {
    const rows = visibleRows(tree, new Set(["models"]));
    expect(rows.map((r) => `${r.depth}:${r.node.name}`)).toEqual([
      "0:macros", "0:models", "1:staging", "1:orders.sql", "1:Zeta.sql", "0:seeds", "0:dbt_project.yml", "0:README.md",
    ]);
  });
});

describe("paths", () => {
  it("lists ancestors outermost first", () => {
    expect(ancestors("models/staging/stg_orders.sql")).toEqual(["models", "models/staging"]);
    expect(ancestors("README.md")).toEqual([]);
  });
  it("names a duplicate `copy`, then `copy 2` against what exists", () => {
    expect(duplicateName("models/a.sql", new Set(["models/a.sql"]))).toBe("models/a copy.sql");
    expect(duplicateName("models/a.sql", new Set(["models/a copy.sql"]))).toBe("models/a copy 2.sql");
    expect(duplicateName("Makefile", new Set())).toBe("Makefile copy");
  });
  it("refuses names that would leave their folder or are empty", () => {
    expect(validateNewName("  ")).toMatch(/Enter a name/);
    expect(validateNewName("../x")).toMatch(/slash/);
    expect(validateNewName("..")).not.toBeNull();
    expect(validateNewName("orders.sql")).toBeNull();
  });

  it("accepts a sub-path for a new file and refuses traversal, absolute and empty segments", () => {
    const o = { allowPath: true };
    expect(validateNewName("models/staging/x.sql", o)).toBeNull();
    expect(validateNewName("../x.sql", o)).not.toBeNull();
    expect(validateNewName("models/../../x.sql", o)).not.toBeNull();
    expect(validateNewName("./x.sql", o)).not.toBeNull();
    expect(validateNewName("/etc/x.sql", o)).not.toBeNull();
    expect(validateNewName("models\\x.sql", o)).not.toBeNull();
    expect(validateNewName("models//x.sql", o)).not.toBeNull();
    expect(validateNewName("models/", o)).not.toBeNull();
  });
  it("maps extensions to the editor language", () => {
    expect(languageFor("models/a.SQL")).toBe("dbt-sql");
    expect(languageFor("schema.yml")).toBe("yaml");
    expect(languageFor("a.yaml")).toBe("yaml");
    expect(languageFor("docs.md")).toBe("markdown");
    expect(languageFor("seeds/x.csv")).toBe("csv");
    expect(languageFor("LICENSE")).toBe("plaintext");
  });
});
