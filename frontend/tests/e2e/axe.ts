import { createRequire } from "node:module";
import type { Page } from "@playwright/test";

const AXE = createRequire(import.meta.url).resolve("axe-core/axe.min.js");

/** WCAG 2.2 A and AA (Axe has no separate `wcag22a` tag; `wcag22aa` carries its A and AA rules). */
export const AXE_TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] as const;

export interface AxeViolation {
  id: string;
  impact: string | null;
  help: string;
  nodes: { html: string; failureSummary: string }[];
}

/** Runs axe-core on the page (or a selector) and returns the violations of the WCAG 2.2 A/AA rules. */
export async function axeViolations(page: Page, selector?: string): Promise<AxeViolation[]> {
  await page.addScriptTag({ path: AXE });
  return page.evaluate(
    async ({ tags, selector }) => {
      const axe = (
        window as unknown as {
          axe: {
            run: (
              context: unknown,
              options: object,
            ) => Promise<{ violations: AxeViolation[] }>;
          };
        }
      ).axe;
      const { violations } = await axe.run(selector ?? document, {
        runOnly: { type: "tag", values: [...tags] },
        resultTypes: ["violations"],
      });
      return violations.map((v) => ({
        id: v.id,
        impact: v.impact,
        help: v.help,
        nodes: v.nodes.map((n) => ({ html: n.html, failureSummary: n.failureSummary })),
      }));
    },
    { tags: AXE_TAGS, selector },
  );
}

/** Throws when the page has any WCAG 2.2 A/AA axe violation (a button without a name included). */
export async function assertNoAxeViolations(page: Page, label: string, selector?: string): Promise<void> {
  const violations = await axeViolations(page, selector);
  if (violations.length === 0) return;
  const shots = violations.map(
    (v) =>
      `${v.id} (${v.impact ?? "unknown"}): ${v.help}\n` +
      v.nodes
        .slice(0, 5)
        .map((n) => `  - ${n.html.slice(0, 180)}\n    ${n.failureSummary.replace(/\n/g, "\n    ")}`)
        .join("\n"),
  );
  throw new Error(`axe violations for ${label}:\n${shots.join("\n")}`);
}
