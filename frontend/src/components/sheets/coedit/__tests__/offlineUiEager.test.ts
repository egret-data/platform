import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, posix } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

// The screens that open with the workbook (and the pieces an offline screen shows because the network is gone)
// must not sit behind a lazy chunk: offline the import cannot load and the screen would go blank or lose the banner.
const SRC = join(dirname(fileURLToPath(import.meta.url)), "../../../..");
const read = (relative: string) => readFileSync(join(SRC, relative), "utf8");

const LAZY = /lazy\(\(\) => import\(["']([^"']+)["']\)/g;

function lazyImportsUnder(directory: string): { file: string; specifier: string }[] {
  const out: { file: string; specifier: string }[] = [];
  const walk = (dir: string) => {
    for (const entry of readdirSync(join(SRC, dir), { withFileTypes: true })) {
      const path = posix.join(dir, entry.name);
      if (entry.isDirectory()) {
        if (entry.name === "__tests__" || entry.name === "node_modules") continue;
        walk(path);
      } else if (/\.(ts|tsx)$/.test(entry.name) && !/\.test\.(ts|tsx)$/.test(entry.name)) {
        const text = readFileSync(join(SRC, path), "utf8");
        for (const match of text.matchAll(LAZY)) out.push({ file: path, specifier: match[1]! });
      }
    }
  };
  walk(directory);
  return out;
}

describe("co-editing banners and offline UI load with their screens", () => {
  it("SheetTabPane imports CoeditBanner eagerly, with no lazy chunk or Suspense around it", () => {
    const source = read("components/sheets/grid/sheet/SheetTabPane.tsx");
    expect(source).toMatch(/import \{ CoeditBanner \} from "\.\.\/\.\.\/coedit\/CoeditBanner";/);
    expect(source).not.toMatch(/lazy\([^\n]*CoeditBanner/);
    expect(source).not.toMatch(/Suspense[\s\S]{0,120}<CoeditBanner/);
  });

  it("SheetView imports CoeditWorkbookBanner eagerly, with no lazy chunk or Suspense around it", () => {
    const source = read("routes/explore/SheetView.tsx");
    expect(source).toMatch(/import \{ CoeditWorkbookBanner \} from "@\/components\/sheets\/coedit\/CoeditBanner";/);
    expect(source).not.toMatch(/lazy\([^\n]*CoeditBanner/);
    expect(source).not.toMatch(/Suspense[\s\S]{0,160}<CoeditWorkbookBanner/);
  });

  it("nothing shown only while the network is gone is behind lazy() in the sheets screens", () => {
    const lazyInSheets = lazyImportsUnder("components/sheets");
    const lazyInSheetView = [...read("routes/explore/SheetView.tsx").matchAll(LAZY)].map(m => ({ file: "routes/explore/SheetView.tsx", specifier: m[1]! }));
    const offlineUI = [...lazyInSheets, ...lazyInSheetView].filter(
      ({ specifier }) => /coedit|SheetOpsBanner|presence|offline|unsent/i.test(specifier),
    );
    expect(offlineUI).toEqual([]);
  });

  it("the co-edit queue itself stays a chunk loaded only while editing together", () => {
    const source = read("components/sheets/coedit/useCoedit.ts");
    expect(source).toMatch(/import\("\.\/coeditQueue"\)/);
    expect(source).not.toMatch(/^import (?!type\b).*from "\.\/coeditQueue";/m);
  });
});
