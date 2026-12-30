import { expect, test, type Page } from "@playwright/test";
import { issueDetail } from "../../src/routes/pipelines/planning/__tests__/planData";
import { assertNoAxeViolations } from "./axe";
import { PlanningMock, WS, mockPlanning } from "./planningMock";

/**
 * The Markdown limits on the canned planning API in a real browser: every hostile
 * string QA and our own probes use opens the issue page with no crash and the main
 * thread blocked under 1 s; the ordinary 5 KB runbook still renders as Markdown.
 * Run against the production build with EGRET_E2E_PLANNING_MOCK=1 and
 * EGRET_E2E_BASE_URL pointing at `vite preview`.
 */
const ENABLED = process.env.EGRET_E2E_PLANNING_MOCK === "1";

type Kind = "depth" | "cells" | "nodes" | "ordinary";

interface Case {
  name: string;
  text: string;
  kind: Kind;
}

const quotes = (n: number) => `    \`\`\`\n\n${">".repeat(n)}a`;
const paddedTable = (cols: number, rows: number) =>
  "a|".repeat(cols) + "\n" + "-|".repeat(cols) + "\n" + "x\n".repeat(rows);

function runbook(): string {
  const header = `| ${Array.from({ length: 40 }, (_, c) => `h${c}`).join(" | ")} |`;
  const delimiter = `|${Array.from({ length: 40 }, () => "---").join("|")}|`;
  const rows = Array.from(
    { length: 10 },
    (_, r) => `| ${Array.from({ length: 40 }, (_, c) => `r${r}c${c}`).join(" | ")} |`,
  );
  return [
    "# Nightly refund import runbook",
    "",
    "Use this checklist when the bank feed fails on Monday morning. ".repeat(24).trim(),
    "",
    "- Level one: check the feed",
    "  - Level two: confirm the file arrived",
    "    - Level three: open the landing folder",
    "      - Level four: compare the row count",
    "        - Level five: record the count",
    "",
    "```sh",
    "grep 'refund|charge' feed.csv | sort",
    'echo "a > b"',
    "| col | col |",
    "| --- | --- |",
    "| a | b |",
    "```",
    "",
    header,
    delimiter,
    ...rows,
    "",
    "*".repeat(100),
    "",
    "_".repeat(100),
    "",
    "If the load still fails, tell the on-call engineer with the file name and the row count.",
  ].join("\n");
}

const CASES: Case[] = [
  { name: "QA: 500 quotes after an indented fence", text: quotes(500), kind: "depth" },
  { name: "QA: 1000 quotes after an indented fence", text: quotes(1000), kind: "depth" },
  { name: "QA: 2000 quotes after an indented fence", text: quotes(2000), kind: "depth" },
  { name: "QA: 3000 quotes after an indented fence", text: quotes(3000), kind: "depth" },
  { name: "QA: 5000 quotes after an indented fence", text: quotes(5000), kind: "depth" },
  { name: "QA: fence info with a backtick and a huge list line", text: "``` a`b\n" + "- ".repeat(15000), kind: "depth" },
  { name: "QA: 200 columns x 1000 padded rows", text: paddedTable(200, 1000), kind: "cells" },
  { name: "QA: 200 columns x 3000 padded rows", text: paddedTable(200, 3000), kind: "cells" },
  { name: "QA: 400 columns x 3000 padded rows", text: paddedTable(400, 3000), kind: "cells" },
  { name: "QA: alternating list and quote markers", text: "- > ".repeat(15000), kind: "depth" },
  {
    name: "ours: a code fence holding a padded table",
    text: "```\n| a | b |\n|---|---|\n" + "|x|y|\n".repeat(600) + "```",
    kind: "cells",
  },
  {
    name: "ours: alternating markers on two lines",
    text: "- > ".repeat(20) + "\n\n" + "> - ".repeat(4000) + "x",
    kind: "depth",
  },
  {
    name: "ours: a small table and tens of thousands of inline nodes",
    text: "| a | b |\n|---|---|\n| 1 | 2 |\n\n" + "`x` ".repeat(11000),
    kind: "nodes",
  },
  {
    name: "QA: a padded table in a quote",
    text: ["> " + "a|".repeat(500), "> " + "-|".repeat(500), ...Array.from({ length: 499 }, () => "> x")].join("\n"),
    kind: "cells",
  },
  {
    name: "QA: a padded table with CR line ends",
    text: "a|".repeat(500) + "\r" + "-|".repeat(500) + "\r" + "x\r".repeat(499),
    kind: "cells",
  },
  { name: "QA: long runs of asterisks", text: "*".repeat(29000) + "a" + "*".repeat(29000), kind: "depth" },
  { name: "QA: long runs of tildes", text: "~~a".repeat(21666), kind: "depth" },
  { name: "QA: mixed emphasis marks", text: "_a*".repeat(19000), kind: "depth" },
  { name: "ordinary: realistic 5 KB runbook", text: runbook(), kind: "ordinary" },
];

const NOTE: Record<Exclude<Kind, "ordinary">, string> = {
  depth: "nested too deeply",
  cells: "too many table cells",
  nodes: "too much content",
};

interface Metrics {
  maxLongTask: number;
  totalLongTask: number;
  longTaskCount: number;
}

async function measure(page: Page, current: { text: string; kind: Kind }): Promise<Metrics> {
  const started = Date.now();
  await page.goto(`/pipelines/${WS}/issues/EG-3`, { waitUntil: "load" });
  const desc = page.locator('[data-name="Description"]');
  if (current.kind === "ordinary") {
    await expect(desc.locator("table")).toBeVisible({ timeout: 15_000 });
    await expect(desc.locator("hr")).toHaveCount(2);
    await expect(desc).not.toContainText("shown as plain text.");
  } else {
    await expect(desc).toContainText(NOTE[current.kind], { timeout: 15_000 });
  }
  const elapsed = Date.now() - started;
  const metrics = await page.evaluate(() => {
    const tasks = ((window as unknown as { __longtasks?: number[] }).__longtasks ?? []).filter((n) => Number.isFinite(n));
    return {
      maxLongTask: tasks.length === 0 ? 0 : Math.max(...tasks),
      totalLongTask: tasks.reduce((sum, n) => sum + n, 0),
      longTaskCount: tasks.length,
    };
  });
  console.log(
    `MARKDOWN_TIMING | ${current.name} | ${current.text.length} chars | load ${elapsed} ms | max longtask ${Math.round(metrics.maxLongTask)} ms | sum ${Math.round(metrics.totalLongTask)} ms`,
  );
  return metrics;
}

test.describe("Hostile Markdown limits in Chromium", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_PLANNING_MOCK=1 (mock API, production build with vite preview)");
  test.setTimeout(300_000);

  test("every hostile string falls back to plain text with no crash and under 1 s block; the runbook renders", async ({
    page,
  }) => {
    const pageErrors: string[] = [];
    page.on("pageerror", (error) => pageErrors.push(error.message));
    await page.addInitScript(() => {
      const w = window as unknown as { __longtasks?: number[] };
      w.__longtasks = [];
      try {
        new PerformanceObserver((list) => {
          for (const entry of list.getEntries()) w.__longtasks!.push(entry.duration);
        }).observe({ entryTypes: ["longtask"] });
      } catch {
        // A browser without longtask entries still verifies no crash and the fallback text.
      }
    });

    let current: { text: string; kind: Kind } = { text: "", kind: "ordinary" };
    const mock = new PlanningMock();
    mock.issue = () => ({
      body: issueDetail({
        number: 3,
        key: "EG-3",
        title: "Book refunds on the day of the order",
        description: current.text,
        text_version: 5,
      }),
    });
    await mockPlanning(page, mock);

    const results: Metrics[] = [];
    for (const item of CASES) {
      current = { text: item.text, kind: item.kind };
      const metrics = await measure(page, { ...item });
      results.push(metrics);
      expect(metrics.maxLongTask, item.name).toBeLessThan(1000);
      expect(metrics.totalLongTask, item.name).toBeLessThan(1000);
      expect(page.isClosed(), item.name).toBe(false);
      expect(await page.evaluate(() => 1 + 1), item.name).toBe(2);
    }
    expect(pageErrors).toEqual([]);
    expect(Math.max(...results.map((m) => m.maxLongTask))).toBeLessThan(1000);

    current = { text: CASES[0]!.text, kind: "depth" };
    await measure(page, { ...CASES[0]! });
    await assertNoAxeViolations(page, "hostile Markdown fallback", "[data-page-width]");
  });
});
