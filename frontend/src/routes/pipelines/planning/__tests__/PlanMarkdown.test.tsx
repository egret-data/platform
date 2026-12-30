import { render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { describe, expect, it, vi } from "vitest";
import { MarkdownErrorBoundary, PlanMarkdown } from "../PlanMarkdown";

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
});
