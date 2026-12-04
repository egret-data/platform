import { beforeEach, describe, expect, it } from "vitest";
import { formatCommand, loadHistory, parseCommandLine, pushHistory, tokenize } from "../commandBar";

const ok = (line: string) => {
  const r = parseCommandLine(line);
  if (!r.ok) throw new Error(r.error);
  return r.request;
};

describe("parseCommandLine", () => {
  it("parses a command with --select, with or without the dbt prefix", () => {
    expect(ok("dbt build --select stg_orders+")).toEqual({ command: "build", select: "stg_orders+" });
    expect(ok("run -s +orders")).toEqual({ command: "run", select: "+orders" });
    expect(ok("dbt test --select=orders")).toEqual({ command: "test", select: "orders" });
  });
  it("keeps several selectors after one --select together", () => {
    expect(ok("dbt run --select a b tag:nightly")).toEqual({ command: "run", select: "a b tag:nightly" });
  });
  it("maps the two-word command and the list alias", () => {
    expect(ok("dbt docs generate").command).toBe("docs_generate");
    expect(ok("dbt list").command).toBe("ls");
  });
  it("carries flags, and quoted values whole", () => {
    expect(ok(`dbt build --full-refresh --vars '{"a": 1}' --threads 4`)).toEqual({
      command: "build",
      flags: { "full-refresh": true, vars: '{"a": 1}', threads: 4 },
    });
  });
  it("refuses a command or flag outside the allowlist instead of sending it", () => {
    expect(parseCommandLine("dbt run-operation x").ok).toBe(false);
    expect(parseCommandLine("rm -rf /").ok).toBe(false);
    const r = parseCommandLine("dbt build --profiles-dir /tmp");
    expect(r.ok).toBe(false);
    expect(parseCommandLine("dbt build; ls").ok).toBe(false);
  });
  it("refuses an empty line, an unclosed quote and a bare word after the command", () => {
    expect(parseCommandLine("   ").ok).toBe(false);
    expect(parseCommandLine("dbt run --vars 'x").ok).toBe(false);
    expect(parseCommandLine("dbt run orders").ok).toBe(false);
    expect(parseCommandLine("dbt run --select").ok).toBe(false);
  });
});

describe("tokenize", () => {
  it("splits on whitespace outside quotes and keeps an empty quoted argument", () => {
    expect(tokenize(`a  "b c" d=''`)).toEqual(["a", "b c", "d="]);
    expect(tokenize(`a ''`)).toEqual(["a", ""]);
  });
});

describe("formatCommand", () => {
  it("reads a request back as a line", () => {
    expect(formatCommand("build", "x+")).toBe("dbt build --select x+");
    expect(formatCommand("docs_generate")).toBe("dbt docs generate");
  });
});

describe("history", () => {
  beforeEach(() => localStorage.clear());
  it("keeps newest first, moves a repeat to the front and ignores blanks", () => {
    pushHistory("u1", "dbt run");
    pushHistory("u1", "dbt build");
    pushHistory("u1", "dbt run");
    pushHistory("u1", "  ");
    expect(loadHistory("u1")).toEqual(["dbt run", "dbt build"]);
  });
  it("is kept per user", () => {
    pushHistory("u1", "dbt run");
    expect(loadHistory("u2")).toEqual([]);
  });
  it("survives a corrupt entry", () => {
    localStorage.setItem("egret:dbt:command-history:u1", "{not json");
    expect(loadHistory("u1")).toEqual([]);
  });
});
