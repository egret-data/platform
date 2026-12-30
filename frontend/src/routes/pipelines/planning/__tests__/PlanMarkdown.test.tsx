import { render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { describe, expect, it, vi } from "vitest";
import { PlanMarkdown } from "../PlanMarkdown";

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
});
