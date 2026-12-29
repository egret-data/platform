import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { hasTerm, terms, toggleTerm } from "../searchTerms";

type Row =
  | { q: string; want: Record<string, unknown> }
  | { q: string; error: { code: string; term: string } };

const FIXTURE = resolve(__dirname, "../../../../../../crates/egret-dbt/tests/fixtures/plan_search.json");
const rows = JSON.parse(readFileSync(FIXTURE, "utf8")) as Row[];

/** A token split into its qualifier and value, as the parser writes them. */
function split(token: string): { key: string; value: string } | null {
  const colon = token.indexOf(":");
  if (colon <= 0 || colon === token.length - 1 || token.slice(0, colon).includes('"')) return null;
  let value = token.slice(colon + 1);
  if (value.startsWith('"')) value = value.endsWith('"') && value.length >= 2 ? value.slice(1, -1) : value.slice(1);
  return { key: token.slice(0, colon), value };
}

describe("terms", () => {
  it("splits on spaces, tabs and a full-width space", () => {
    expect(terms("is:open  bug\tbeta")).toEqual(["is:open", "bug", "beta"]);
    expect(terms("foo\u3000bar")).toEqual(["foo", "bar"]);
    expect(terms(" \t\u3000 ")).toEqual([]);
  });

  it("keeps a quoted value together, and an unclosed quote runs to the end", () => {
    expect(terms('label:"needs review" is:open')).toEqual(['label:"needs review"', "is:open"]);
    expect(terms('unclosed "two words')).toEqual(["unclosed", '"two words']);
    expect(terms('label:"needs review')).toEqual(['label:"needs review']);
  });

  it("keeps commas in a label value", () => {
    expect(terms("label:a,b label:c")).toEqual(["label:a,b", "label:c"]);
  });

  it("reads the shared contract examples: every row splits without losing a character", () => {
    for (const row of rows) {
      const tokens = terms(row.q);
      expect(tokens.join("").replace(/\s/g, ""), row.q).toBe(row.q.replace(/\s/g, ""));
    }
  });

  it("reads every error row: the server's invalid term is one token of the box", () => {
    for (const row of rows) {
      if (!("error" in row)) continue;
      expect(terms(row.q), row.q).toContain(row.error.term);
    }
  });

  it("reads every row: every qualifier token can be found and toggled out", () => {
    for (const row of rows) {
      for (const token of terms(row.q)) {
        const part = split(token);
        if (!part) continue;
        expect(hasTerm(row.q, part.key, part.value), `${row.q} :: ${token}`).toBe(true);
        const without = toggleTerm(row.q, part.key, part.value);
        expect(hasTerm(without, part.key, part.value), `${row.q} :: remove ${token}`).toBe(false);
      }
    }
  });

  it("reads every row's words and key", () => {
    for (const row of rows) {
      if (!("want" in row)) continue;
      const tokens = terms(row.q);
      const values = tokens.map((t) => (t.startsWith('"') ? t.replace(/^"/, "").replace(/"$/, "") : t));
      for (const word of row.want.words as string[]) {
        expect(values, `${row.q} :: ${word}`).toContain(word);
      }
      const key = row.want.key as number | null;
      if (key !== null) {
        expect(
          tokens.some((t) => {
            const m = /^eg-([1-9]\d*)$/i.exec(t);
            return m !== null && Number(m[1]) === key;
          }),
          row.q,
        ).toBe(true);
      }
    }
  });
});

describe("hasTerm", () => {
  it("matches a qualifier's key without regard to case", () => {
    expect(hasTerm("IS:closed label:bug", "is", "closed")).toBe(true);
    expect(hasTerm("LABEL:bug", "label", "bug")).toBe(true);
    expect(hasTerm("label:bug", "type", "bug")).toBe(false);
  });

  it("matches a quoted value as the unquoted text", () => {
    expect(hasTerm('label:"needs review"', "label", "needs review")).toBe(true);
    expect(hasTerm('label:"needs review"', "label", "needs")).toBe(false);
  });

  it("does not read a colon inside a quoted word as a qualifier", () => {
    expect(hasTerm('"a:b"', "a", "b")).toBe(false);
  });
});

describe("toggleTerm", () => {
  it("adds a term and removes it again", () => {
    expect(toggleTerm("is:open", "label", "bug")).toBe("is:open label:bug");
    expect(toggleTerm("is:open label:bug", "label", "bug")).toBe("is:open");
  });

  it("quotes a value with a space", () => {
    expect(toggleTerm("is:open", "label", "needs review")).toBe('is:open label:"needs review"');
    expect(toggleTerm('is:open label:"needs review"', "label", "needs review")).toBe("is:open");
  });

  it("replaces a single-value qualifier and appends the new value", () => {
    expect(toggleTerm("is:open author:minh bug", "author", "lan")).toBe("is:open bug author:lan");
    expect(toggleTerm("type:bug is:open type:feature", "type", "task")).toBe("is:open type:task");
  });

  it("many: adds another value without replacing, and removes only its own", () => {
    expect(toggleTerm("is:open label:bug", "label", "urgent", true)).toBe("is:open label:bug label:urgent");
    expect(toggleTerm("is:open label:bug label:urgent", "label", "bug", true)).toBe("is:open label:urgent");
  });

  it("removes a term written in another case", () => {
    expect(toggleTerm("IS:closed bug", "is", "closed")).toBe("bug");
  });

  it("keeps an unrelated token with a quote intact", () => {
    expect(toggleTerm('"two words" label:bug', "label", "bug")).toBe('"two words"');
  });
});
