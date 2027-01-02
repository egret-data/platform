// @vitest-environment node
import { readdirSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import ts from "typescript";
import { __unstable__loadDesignSystem } from "tailwindcss";
import { describe, expect, it } from "vitest";
import { contrastRatio, over, token } from "./support/wcag";

/**
 * A colour class naming a token that `index.css` does not define compiles to nothing: the element
 * keeps its parent's colour and no build or lint step says so (`text-warning` did, in 21 places).
 * Every colour-looking class in the source is put to Tailwind itself.
 */
const SRC = path.resolve(__dirname, "..");
const require = createRequire(import.meta.url);
const COLOUR_CLASS = /^(?:bg|text|border(?:-[trblxyse])?|ring|ring-offset|outline|fill|stroke|from|via|to|divide|placeholder|caret|accent|decoration|shadow)-[a-z][a-z0-9-]*(?:\/\d+)?$/;

/** Whole words of the source that start like a colour class and are not one. */
const NOT_CLASSES = new Set<string>(["border-box"]);

const designSystem = () =>
  __unstable__loadDesignSystem(readFileSync(path.join(SRC, "index.css"), "utf8"), {
    base: SRC,
    loadStylesheet: async (id: string, base: string) => {
      const file = id === "tailwindcss" ? require.resolve("tailwindcss/index.css") : path.resolve(base, id);
      return { path: file, base: path.dirname(file), content: readFileSync(file, "utf8") };
    },
  });

/** Class-shaped words of every string in the source files, with the files that hold them. */
function colourWords(): Map<string, string[]> {
  const found = new Map<string, string[]>();
  for (const file of readdirSync(SRC, { recursive: true, encoding: "utf8" })) {
    if (!/\.tsx?$/.test(file) || /__tests__|\.test\.|api[/\\]generated/.test(file)) continue;
    const visit = (node: ts.Node) => {
      if (ts.isStringLiteralLike(node) || ts.isTemplateHead(node) || ts.isTemplateMiddle(node) || ts.isTemplateTail(node)) {
        for (const word of node.text.split(/\s+/)) {
          // Without its variants ("dark:hover:") and `!`.
          const utility = word.slice(word.lastIndexOf(":") + 1).replace(/^!|!$/g, "");
          if (COLOUR_CLASS.test(utility)) found.set(utility, [...(found.get(utility) ?? []), file]);
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(ts.createSourceFile(file, readFileSync(path.join(SRC, file), "utf8"), ts.ScriptTarget.Latest));
  }
  return found;
}

describe("colour classes", () => {
  it("name only colours that exist", async () => {
    const ds = await designSystem();
    const words = colourWords();
    const names = [...words.keys()].filter((n) => !NOT_CLASSES.has(n));
    const css = ds.candidatesToCss(names);
    const nothing = names.filter((_, i) => css[i] === null).map((n) => `${n} (${[...new Set(words.get(n))].join(", ")})`);
    expect(nothing).toEqual([]);
  });
});

describe("the warning colour", () => {
  for (const theme of ["light", "dark"] as const) {
    it(`is readable as text at 4.5:1 on the surfaces and on its own tint in ${theme}`, () => {
      const ink = token(theme, "warning").rgb;
      for (const surface of ["background", "card", "popover"]) {
        const bg = token(theme, surface).rgb;
        expect(contrastRatio(ink, bg), `on ${surface}`).toBeGreaterThanOrEqual(4.5);
        expect(contrastRatio(ink, over({ rgb: ink, alpha: 0.1 }, bg)), `on its tint over ${surface}`).toBeGreaterThanOrEqual(4.5);
      }
      expect(contrastRatio(token(theme, "warning-foreground").rgb, ink), "its own foreground").toBeGreaterThanOrEqual(4.5);
    });
  }
});
