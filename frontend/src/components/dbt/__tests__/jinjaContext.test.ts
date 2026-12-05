import { describe, expect, it } from "vitest";
import { completionContextAt, definitionAt, jinjaRegions, referencedNodes } from "../jinjaContext";

/** `|` marks the cursor; returns the text without it and the offset. */
function at(marked: string): [string, number] {
  const i = marked.indexOf("|");
  return [marked.slice(0, i) + marked.slice(i + 1), i];
}
const ctx = (marked: string) => {
  const [t, o] = at(marked);
  return completionContextAt(t, o);
};
const def = (marked: string) => {
  const [t, o] = at(marked);
  return definitionAt(t, o);
};

describe("jinjaRegions", () => {
  it("finds {{ }}, {% %} and skips {# #}", () => {
    const t = "a {{ x }} b {% if y %} {# {{ no }} #} {{ z }}";
    expect(jinjaRegions(t).map((r) => t.slice(r.innerStart, r.innerEnd).trim())).toEqual(["x", "if y", "z"]);
  });
  it("does not end a region at a closer inside a string", () => {
    const t = `{{ ref('a}}b') }} tail`;
    const [r] = jinjaRegions(t);
    expect(t.slice(r.innerStart, r.innerEnd).trim()).toBe("ref('a}}b')");
  });
  it("honours an escaped quote and a different quote kind inside a string", () => {
    const t = `{{ f('it\\'s', "x'}}y") }}`;
    expect(jinjaRegions(t)).toHaveLength(1);
    expect(jinjaRegions(t)[0].closed).toBe(true);
  });
  it("runs an unterminated region to the end", () => {
    const [r] = jinjaRegions("select {{ ref('a");
    expect(r.closed).toBe(false);
  });
  it("ignores whitespace-control dashes", () => {
    const t = "{{- ref('a') -}}";
    const [r] = jinjaRegions(t);
    expect(t.slice(r.innerStart, r.innerEnd).trim()).toBe("ref('a')");
  });
  it("does not treat SQL quotes outside Jinja as strings", () => {
    const t = "select 'it''s' from {{ ref('a') }}";
    expect(jinjaRegions(t)).toHaveLength(1);
  });
});

describe("completionContextAt: ref", () => {
  it("single quotes", () => expect(ctx("select * from {{ ref('ord|') }}")).toMatchObject({ kind: "ref", prefix: "ord" }));
  it("double quotes", () => expect(ctx('select * from {{ ref("|") }}')).toMatchObject({ kind: "ref", prefix: "" }));
  it("unclosed string at end of text", () => expect(ctx("{{ ref('stg_|")).toMatchObject({ kind: "ref", prefix: "stg_" }));
  it("range covers the typed prefix", () => {
    const [t, o] = at("{{ ref('ab|') }}");
    const c = completionContextAt(t, o);
    expect(c && "start" in c && t.slice(c.start, c.end)).toBe("ab");
  });
  it("inside {% set x = ref('…') %}", () => expect(ctx("{% set x = ref('m|') %}")).toMatchObject({ kind: "ref", prefix: "m" }));
  it("nested call: the string belongs to the innermost call", () => {
    expect(ctx("{{ config(alias=ref('a|')) }}")).toMatchObject({ kind: "ref", prefix: "a" });
  });
  it("a string that holds a closing paren does not confuse the nesting", () => {
    expect(ctx(`{{ f('(', ref('x|')) }}`)).toMatchObject({ kind: "ref", prefix: "x" });
  });
  it("the other quote kind inside the string is part of the prefix", () => {
    expect(ctx(`{{ ref("it's|") }}`)).toMatchObject({ kind: "ref", prefix: "it's" });
  });
  it("two-argument ref (package, name)", () => expect(ctx("{{ ref('pkg', 'n|') }}")).toMatchObject({ kind: "ref", prefix: "n" }));
  it("not a ref inside another function's string", () => expect(ctx("{{ log('ref(|') }}")).toBeNull());
  it("not a ref in a SQL string outside Jinja", () => expect(ctx("select 'ref(|'")).toMatchObject({ kind: "sql" }));
  it("not after a closed call", () => expect(ctx("{{ ref('a') }} '|'")).toMatchObject({ kind: "sql" }));
  it("a comment holds no completion context", () => expect(ctx("{# {{ ref('|') #}")).toMatchObject({ kind: "sql" }));
});

describe("completionContextAt: source", () => {
  it("first level: the source name", () => expect(ctx("{{ source('ra|') }}")).toMatchObject({ kind: "source", level: 0, prefix: "ra" }));
  it("second level knows the first argument", () => {
    expect(ctx(`{{ source('raw', 't|') }}`)).toMatchObject({ kind: "source", level: 1, source: "raw", prefix: "t" });
    expect(ctx(`{{ source("raw",\n "|") }}`)).toMatchObject({ kind: "source", level: 1, source: "raw", prefix: "" });
  });
  it("a third argument is not a source name", () => expect(ctx("{{ source('a','b','|') }}")).toBeNull());
});

describe("completionContextAt: macro and sql", () => {
  it("a word in {{ }} is a macro prefix", () => expect(ctx("{{ my_ma| }}")).toMatchObject({ kind: "macro", prefix: "my_ma" }));
  it("a dotted package.macro", () => expect(ctx("{{ dbt_utils.sur| }}")).toMatchObject({ kind: "macro", prefix: "dbt_utils.sur" }));
  it("empty after the opener", () => expect(ctx("{{ | }}")).toMatchObject({ kind: "macro", prefix: "" }));
  it("in {% %}", () => expect(ctx("{% call stat|")).toMatchObject({ kind: "macro", prefix: "stat" }));
  it("an argument that is not a string yet (ref( + Ctrl+Space) offers nothing", () => expect(ctx("{{ ref(| ) }}")).toBeNull());
  it("an unquoted word inside another call's args is still a macro", () => expect(ctx("{{ f(a, my_|) }}")).toMatchObject({ kind: "macro", prefix: "my_" }));
  it("outside any Jinja is plain SQL", () => expect(ctx("select cust|")).toMatchObject({ kind: "sql" }));
  it("after a closed region is plain SQL again", () => expect(ctx("{{ ref('a') }} where x|")).toMatchObject({ kind: "sql" }));
});

describe("definitionAt", () => {
  it("ref name", () => expect(def("{{ ref('ord|ers') }}")).toEqual({ kind: "ref", name: "orders", package: null }));
  it("ref package form targets the model", () => {
    expect(def("{{ ref('pkg', 'o|rders') }}")).toEqual({ kind: "ref", name: "orders", package: "pkg" });
  });
  it("cursor on the ref keyword", () => expect(def("{{ re|f('orders') }}")).toMatchObject({ kind: "ref", name: "orders" }));
  it("source", () => expect(def(`{{ source("raw", "ord|ers") }}`)).toEqual({ kind: "source", source: "raw", table: "orders" }));
  it("source with one argument has no target", () => expect(def("{{ source('ra|w') }}")).toBeNull());
  it("macro name, and package.macro", () => {
    expect(def("{{ my_mac|ro(1) }}")).toEqual({ kind: "macro", name: "my_macro", package: null });
    expect(def("{{ dbt_utils.sta|r(ref('a')) }}")).toEqual({ kind: "macro", name: "star", package: "dbt_utils" });
  });
  it("an argument of a macro is not the macro", () => expect(def("{{ my_macro(1|) }}")).toBeNull());
  it("the inner ref wins inside a macro call", () => {
    expect(def("{{ my_macro(ref('o|')) }}")).toEqual({ kind: "ref", name: "o", package: null });
  });
  it("nothing in plain SQL, or in a comment", () => {
    expect(def("select 'ref(\"a\")|'")).toBeNull();
    expect(def("{# {{ ref('a|') }} #}")).toBeNull();
  });
});

describe("referencedNodes", () => {
  it("collects refs and sources across regions, both quote kinds", () => {
    const t = `{{ config(x=1) }} select * from {{ ref('a') }} join {{ ref("p", "b") }} join {{ source('s', 't') }} {# {{ ref('no') }} #}`;
    expect(referencedNodes(t)).toEqual({ refs: ["a", "b"], sources: [{ source: "s", table: "t" }] });
  });
});
