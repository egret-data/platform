import { render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { describe, expect, it, vi } from "vitest";
import {
  MarkdownErrorBoundary,
  PlanMarkdown,
  markdownTreeLimit,
  planMarkdownLimit,
} from "../PlanMarkdown";

function renderMarkdown(text: string, ws = "acme") {
  return render(
    <MemoryRouter>
      <PlanMarkdown text={text} ws={ws} />
    </MemoryRouter>,
  );
}

describe("PlanMarkdown", () => {
  it("raw HTML gives no element and shows as text", () => {
    const { container } = renderMarkdown(
      '<script>window.__x = 1</script>\n\n<img src=x onerror="window.__x=1">\n\n<iframe src="https://e.example"></iframe>\n\n<b onclick="1">bold</b>',
    );
    expect(container.querySelector("script, img, iframe, b, [onerror], [onclick]")).toBeNull();
    expect((window as unknown as { __x?: number }).__x).toBeUndefined();
    expect(container.textContent).toContain("<script>");
  });

  it("javascript:, data: and vbscript: in any case or with entities give no link", () => {
    renderMarkdown(
      "[a](javascript:alert(1)) [b](JaVaScRiPt:alert(1)) [c](data:text/html,<script>x</script>) [d](vbscript:x) [e](java&#x73;cript:alert(1)) [f](javascript&#58;alert(1)) [g](//evil.example/x)",
    );
    expect(screen.queryAllByRole("link")).toHaveLength(0);
    expect(screen.getByText("a")).toBeTruthy();
    expect(screen.getByText("g")).toBeTruthy();
  });

  it("an image becomes a link, with no img element and no request", () => {
    const fetcher = vi.fn();
    vi.stubGlobal("fetch", fetcher);
    const { container } = renderMarkdown("![logo](https://tracker.example/p.png)");
    expect(container.querySelector("img")).toBeNull();
    const link = screen.getByRole("link", { name: "logo" });
    expect(link).toHaveAttribute("href", "https://tracker.example/p.png");
    expect(link).toHaveAttribute("target", "_blank");
    expect(link).toHaveAttribute("rel", "noopener noreferrer nofollow");
    expect(fetcher).not.toHaveBeenCalled();

    const unsafe = renderMarkdown("![bad](javascript:alert(1))");
    expect(unsafe.container.querySelector("img, a")).toBeNull();
    expect(unsafe.container.textContent).toContain("bad");
    vi.unstubAllGlobals();
  });

  it("links have noopener noreferrer nofollow", () => {
    renderMarkdown("[dbt](https://docs.getdbt.com) [top](#top)");
    const external = screen.getByRole("link", { name: "dbt" });
    expect(external).toHaveAttribute("target", "_blank");
    expect(external).toHaveAttribute("rel", "noopener noreferrer nofollow");
    const anchor = screen.getByRole("link", { name: "top" });
    expect(anchor).toHaveAttribute("href", "#top");
    expect(anchor).toHaveAttribute("rel", "noopener noreferrer nofollow");
  });

  it("EG-9 links to the issue, in code it does not, and #9 is text", () => {
    const { container } = renderMarkdown("See EG-9 and EG-09 and BEG-9 and #9.\n\n`EG-9`\n\n```\nEG-9\n```");
    const links = screen.getAllByRole("link", { name: "EG-9" });
    expect(links).toHaveLength(1);
    expect(links[0]).toHaveAttribute("href", "/pipelines/acme/issues/EG-9");
    const code = container.querySelectorAll("code");
    expect(code).toHaveLength(2);
    code.forEach((el) => {
      expect(el.textContent?.trim()).toBe("EG-9");
      expect(within(el as HTMLElement).queryByRole("link")).toBeNull();
    });
    expect(screen.queryByRole("link", { name: "EG-09" })).toBeNull();
    expect(screen.queryByRole("link", { name: "BEG-9" })).toBeNull();
    expect(screen.queryByRole("link", { name: "#9" })).toBeNull();
  });

  it("renders tables, task lists and wide code inside their own scroll box", () => {
    const long = "x".repeat(500);
    const { container } = renderMarkdown(
      `| a | b |\n|---|---|\n| 1 | 2 |\n\n- [x] done\n- [ ] open\n\n\`\`\`\n${long}\n\`\`\``,
    );
    const table = container.querySelector("table");
    expect(table).not.toBeNull();
    expect(within(table as HTMLElement).getByText("1")).toBeTruthy();
    expect(table?.parentElement?.className).toContain("overflow-x-auto");
    expect(screen.getAllByRole("checkbox")).toHaveLength(2);
    expect(container.querySelector("pre")?.className).toContain("overflow-x-auto");
  });

  it("spaces top-level blocks by 16 px and has no bullet beside a task box", () => {
    const { container } = renderMarkdown(
      "First paragraph.\n\nSecond paragraph.\n\n| a |\n|---|\n| 1 |\n\n- [x] done\n- [ ] open\n\n```\ncode\n```",
    );
    const root = container.firstElementChild as HTMLElement;
    expect(root.className).toContain("[&>*+*]:mt-4");
    expect(root.classList.contains("mt-4")).toBe(false);
    expect(root.classList.contains("mb-4")).toBe(false);
    expect(root.children).toHaveLength(5);
    const taskList = container.querySelector("ul") as HTMLElement;
    expect(taskList.className).toContain("contains-task-list");
    expect(taskList.className).toContain("list-none");
    expect(taskList.className).toContain("pl-0");
    for (const li of Array.from(taskList.querySelectorAll("li"))) {
      expect(li.className).toContain("task-list-item");
      expect(li.className).toContain("list-none");
    }
  });

  it("wraps a very long word", () => {
    const { container } = renderMarkdown("word".repeat(200));
    expect(container.firstElementChild?.className).toContain("break-words");
  });

  const nested = (marker: string, count: number) => marker.repeat(count) + "a";
  const table = (rows: number, cols: number) =>
    ["| h | h |", "|---|---|", ...Array.from({ length: rows }, () => `|${"a|".repeat(cols - 1)}a|`)].join("\n");

  it("a deeply nested list or quote, or a small wide table, shows as plain text with one sentence", () => {
    const cases: [string, string][] = [
      [nested("- ", 2000), "depth"],
      [nested(">", 2000), "depth"],
      [nested("- ", 15000), "depth"],
      [table(1000, 200), "cells"],
      [table(300, 2000), "cells"],
    ];
    for (const [text, kind] of cases) {
      const { container, unmount } = renderMarkdown(text);
      expect(container.querySelector("ul, ol, blockquote, table, a, li")).toBeNull();
      const pre = container.querySelector("pre");
      expect(pre).not.toBeNull();
      expect(pre!.textContent).toBe(text);
      const sentences = container.textContent!.replace(text, "").trim();
      expect(sentences.endsWith("plain text.")).toBe(true);
      expect(sentences).toContain(kind === "depth" ? "nested too deeply" : "too many table cells");
      unmount();
    }
  });

  it("a render error falls back to plain text in a pre", () => {
    const spy = vi.spyOn(console, "error").mockImplementation(() => {});
    const Boom = (): never => {
      throw new Error("render blew up");
    };
    const { container } = render(
      <MemoryRouter>
        <MarkdownErrorBoundary text={"fallback text"}>
          <Boom />
        </MarkdownErrorBoundary>
      </MemoryRouter>,
    );
    expect(container.querySelector("pre")?.textContent).toBe("fallback text");
    expect(container.textContent).toContain("shown as plain text.");
    spy.mockRestore();
  });

  it("EG-9 inside a link stays text inside one link, and in a loose list or quote is linked once", () => {
    const { container } = renderMarkdown(
      "[see EG-3](https://x.example)\n\n- item\n\n  EG-4 in a loose list\n\n> EG-5 in a quote",
    );
    const outer = screen.getByRole("link", { name: "see EG-3" });
    expect(outer).toHaveAttribute("href", "https://x.example/");
    expect(outer.querySelector("a")).toBeNull();
    expect(screen.queryByRole("link", { name: "EG-3" })).toBeNull();
    expect(screen.getAllByRole("link", { name: "EG-4" })).toHaveLength(1);
    expect(screen.getAllByRole("link", { name: "EG-5" })).toHaveLength(1);
    expect(container.querySelectorAll("a a")).toHaveLength(0);
  });

  it("renders 60,000 characters of ordinary Markdown without the plain-text fallback", () => {
    const text = `${"A paragraph with EG-9 and a [link](https://x.example). ".repeat(1200)}\n\n**bold**`;
    expect(text.length).toBeGreaterThan(59_000);
    const { container } = renderMarkdown(text);
    expect(container.querySelector("pre")).toBeNull();
    expect(container.querySelector("strong")?.textContent).toBe("bold");
    expect(container.querySelectorAll("a").length).toBe(2400);
  });

  describe("hostile Markdown stays plain text", () => {
    const NOTE: Record<string, string> = {
      depth: "nested too deeply",
      cells: "too many table cells",
      nodes: "too much content",
    };
    const quotes = (n: number) => `    \`\`\`\n\n${">".repeat(n)}a`;
    const paddedTable = (cols: number, rows: number) =>
      "a|".repeat(cols) + "\n" + "-|".repeat(cols) + "\n" + "x\n".repeat(rows);

    const qa: [string, string][] = [
      ["500 quotes after an indented fence", quotes(500)],
      ["1000 quotes after an indented fence", quotes(1000)],
      ["2000 quotes after an indented fence", quotes(2000)],
      ["3000 quotes after an indented fence", quotes(3000)],
      ["5000 quotes after an indented fence", quotes(5000)],
      ["fence info with a backtick and a huge list line", "``` a`b\n" + "- ".repeat(15000)],
      ["200 columns x 1000 padded rows", paddedTable(200, 1000)],
      ["200 columns x 3000 padded rows", paddedTable(200, 3000)],
      ["400 columns x 3000 padded rows", paddedTable(400, 3000)],
      ["alternating list and quote markers", "- > ".repeat(15000)],
    ];

    for (const [name, text] of qa) {
      it(`QA: ${name} falls back to plain text`, () => {
        const { container } = renderMarkdown(text);
        expect(container.querySelector("ul, ol, blockquote, table, a, li")).toBeNull();
        const pre = container.querySelector("pre");
        expect(pre).not.toBeNull();
        expect(pre!.textContent).toBe(text);
        const sentence = container.textContent!.replace(text, "").trim();
        expect(sentence.endsWith("plain text.")).toBe(true);
      });
    }

    const ours: [string, string, keyof typeof NOTE][] = [
      [
        "mixed: a code fence holding a padded table",
        "```\n| a | b |\n|---|---|\n" + "|x|y|\n".repeat(600) + "```",
        "cells",
      ],
      [
        "mixed: alternating markers on two lines",
        "- > ".repeat(20) + "\n\n" + "> - ".repeat(4000) + "x",
        "depth",
      ],
      [
        "mixed: a small table and tens of thousands of inline nodes",
        "| a | b |\n|---|---|\n| 1 | 2 |\n\n" + "`x` ".repeat(11000),
        "nodes",
      ],
    ];

    for (const [name, text, kind] of ours) {
      it(`ours: ${name} falls back to plain text`, () => {
        const { container } = renderMarkdown(text);
        expect(container.querySelector("ul, ol, blockquote, table, a, li")).toBeNull();
        const pre = container.querySelector("pre");
        expect(pre).not.toBeNull();
        expect(pre!.textContent).toBe(text);
        const sentence = container.textContent!.replace(text, "").trim();
        expect(sentence.endsWith("plain text.")).toBe(true);
        expect(sentence).toContain(NOTE[kind]);
      });
    }

    it("the source check refuses every hostile text by itself", () => {
      expect(planMarkdownLimit(quotes(2000))).toBe("depth");
      expect(planMarkdownLimit("``` a`b\n" + "- ".repeat(15000))).toBe("depth");
      expect(planMarkdownLimit(paddedTable(200, 3000))).toBe("cells");
      expect(planMarkdownLimit("- > ".repeat(15000))).toBe("depth");
      expect(planMarkdownLimit("| a | b |\n|---|---|\n| 1 | 2 |\n\n" + "`x` ".repeat(11000))).toBeNull();
    });

    const quotedTable = (eol: string) =>
      ["> " + "a|".repeat(500), "> " + "-|".repeat(500), ...Array.from({ length: 499 }, () => "> x")].join(eol);
    const crTable = "a|".repeat(500) + "\r" + "-|".repeat(500) + "\r" + "x\r".repeat(499);
    for (const [name, text] of [
      ["a padded table in a quote", quotedTable("\n")],
      ["a padded table in a quote with CR line ends", quotedTable("\r")],
      ["a padded table with CR line ends", crTable],
      ["a run of asterisks", "*".repeat(15000) + "a" + "*".repeat(15000)],
      ["a run of underscores", "_".repeat(15000) + "a" + "_".repeat(15000)],
      ["a run of tildes", "~~a".repeat(21666)],
      ["mixed emphasis marks", "_a*".repeat(19000)],
    ] as const) {
      it(`${name} falls back to plain text`, () => {
        const { container } = renderMarkdown(text);
        expect(container.querySelector("table, blockquote, em, strong")).toBeNull();
        expect(container.querySelector("pre")).not.toBeNull();
        expect(container.textContent).toContain("plain text.");
      });
    }

    it("ordinary emphasis, snake_case names and rules of asterisks still render", () => {
      const text = "**Bold** and _soft_ for `a`\n\n" + "fct_order_items_daily ".repeat(300) + "\n\n**********\n\nend";
      expect(planMarkdownLimit(text)).toBeNull();
      const { container } = renderMarkdown(text);
      expect(container.querySelector("strong")).not.toBeNull();
      expect(container.querySelector("hr")).not.toBeNull();
    });

    it("a rule followed by a long run of spaces and a letter is measured in linear time", () => {
      const line = `***${" ".repeat(200_000)}x`;
      const started = performance.now();
      expect(planMarkdownLimit(line)).toBeNull();
      expect(performance.now() - started).toBeLessThan(2000);
    });

    it("a separator line of 100 or more * or _ alone is an ordinary rule", () => {
      for (const line of ["*".repeat(100), "_".repeat(100), "  " + " *".repeat(50) + "  "]) {
        expect(planMarkdownLimit(line)).toBeNull();
        const { container, unmount } = renderMarkdown(line);
        expect(container.querySelector("hr")).not.toBeNull();
        expect(container.querySelector("pre")).toBeNull();
        unmount();
      }
    });

    it("a realistic 5 KB runbook with nested lists, code blocks and a 10 x 40 table renders as Markdown", () => {
      const header = `| ${Array.from({ length: 40 }, (_, c) => `h${c}`).join(" | ")} |`;
      const delimiter = `|${Array.from({ length: 40 }, () => "---").join("|")}|`;
      const rows = Array.from(
        { length: 10 },
        (_, r) => `| ${Array.from({ length: 40 }, (_, c) => `r${r}c${c}`).join(" | ")} |`,
      );
      const text = [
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
        "If the load still fails, tell the on-call engineer with the file name and the row count.",
      ].join("\n");
      expect(text.length).toBeGreaterThan(4000);
      expect(text.length).toBeLessThan(9000);
      expect(planMarkdownLimit(text)).toBeNull();
      const { container } = renderMarkdown(text);
      expect(container.textContent).not.toContain("shown as plain text.");
      expect(container.querySelector("table")).not.toBeNull();
      expect(container.querySelectorAll("ul").length).toBeGreaterThanOrEqual(1);
      expect(container.querySelector("code")).not.toBeNull();
    });
  });

  it("measures limits on the parsed tree, counting padded table cells", () => {
    const row = (cols: number) => ({ type: "tableRow", children: Array.from({ length: cols }, () => ({ type: "tableCell", children: [] })) });
    const padded = { type: "table", align: Array.from({ length: 500 }, () => null), children: [row(500), row(1), row(1)] };
    expect(markdownTreeLimit({ type: "root", children: [padded] })).toBe("cells");
    const cell = () => ({ type: "tableCell", children: [{ type: "text", value: "x" }] });
    const tableWith = (rows: number, cols: number) => ({
      type: "root",
      children: [
        {
          type: "table",
          children: Array.from({ length: rows }, () => ({ type: "tableRow", children: Array.from({ length: cols }, cell) })),
        },
      ],
    });
    expect(markdownTreeLimit(tableWith(2, 501))).toBe("cells");
    expect(markdownTreeLimit(tableWith(11, 40))).toBeNull();

    const nested = (depth: number) => {
      let node: Record<string, unknown> = { type: "paragraph", children: [{ type: "text", value: "x" }] };
      for (let i = 0; i < depth; i++) node = { type: "blockquote", children: [node] };
      return { type: "root", children: [node] };
    };
    expect(markdownTreeLimit(nested(29))).toBeNull();
    expect(markdownTreeLimit(nested(30))).toBe("depth");

    const many = { type: "root", children: Array.from({ length: 20_000 }, () => ({ type: "text", value: "a" })) };
    expect(markdownTreeLimit(many)).toBe("nodes");
  });
});
