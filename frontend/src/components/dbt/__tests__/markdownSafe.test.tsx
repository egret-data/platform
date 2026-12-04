import { describe, expect, it } from "vitest";
import { render, screen } from "@testing-library/react";
import { MarkdownPreview } from "../studio/FilePreview";
import { classifyHref, safeUrlTransform } from "../markdownSafe";

describe("classifyHref", () => {
  it.each([
    ["https://example.com/a", "external"],
    ["http://example.com", "external"],
    ["mailto:a@b.co", "external"],
    ["#section", "anchor"],
    ["javascript:alert(1)", "blocked"],
    ["JaVaScRiPt:alert(1)", "blocked"],
    ["  javascript:alert(1)", "blocked"],
    ["java\tscript:alert(1)", "blocked"],
    ["data:text/html,<script>alert(1)</script>", "blocked"],
    ["vbscript:x", "blocked"],
    ["file:///etc/passwd", "blocked"],
    ["//evil.example/x", "blocked"],
    ["docs/readme.md", "blocked"],
    ["", "blocked"],
  ])("%s → %s", (href, kind) => expect(classifyHref(href).kind).toBe(kind));
  it("urlTransform drops what is blocked", () => {
    expect(safeUrlTransform("javascript:alert(1)")).toBeNull();
    expect(safeUrlTransform("https://example.com")).toBe("https://example.com/");
  });
});

describe("MarkdownPreview sanitising", () => {
  it("renders markdown", () => {
    render(<MarkdownPreview text={"# Title\n\n- one\n- **two**\n\n| a | b |\n|---|---|\n| 1 | 2 |"} />);
    expect(screen.getByRole("heading", { name: "Title" })).toBeTruthy();
    expect(screen.getAllByRole("listitem")).toHaveLength(2);
    expect(screen.getByRole("table")).toBeTruthy();
  });
  it("shows raw HTML as text and never creates its elements", () => {
    const { container } = render(
      <MarkdownPreview text={`<script>window.__x = 1</script>\n\n<img src=x onerror="window.__x=1">\n\n<iframe src="https://e.example"></iframe>\n\n<b onclick="1">bold</b>`} />,
    );
    expect(container.querySelector("script, img, iframe, b, [onerror], [onclick]")).toBeNull();
    expect((window as unknown as { __x?: number }).__x).toBeUndefined();
    expect(container.textContent).toContain("<script>");
  });
  it("an external link opens in a new tab with rel=noopener", () => {
    render(<MarkdownPreview text="[dbt](https://docs.getdbt.com)" />);
    const a = screen.getByRole("link", { name: "dbt" });
    expect(a.getAttribute("target")).toBe("_blank");
    expect(a.getAttribute("rel")).toBe("noopener noreferrer");
  });
  it("javascript:, data: and relative links are not links", () => {
    render(<MarkdownPreview text={"[a](javascript:alert(1)) [b](data:text/html;base64,AAAA) [c](docs/x.md) [d](//evil.example)"} />);
    expect(screen.queryAllByRole("link")).toHaveLength(0);
    expect(screen.getByText("a")).toBeTruthy();
  });
  it("an anchor stays in the page, without target", () => {
    render(<MarkdownPreview text="[top](#top)" />);
    const a = screen.getByRole("link", { name: "top" });
    expect(a.getAttribute("href")).toBe("#top");
    expect(a.getAttribute("target")).toBeNull();
  });
  it("images are not loaded", () => {
    const { container } = render(<MarkdownPreview text="![logo](https://tracker.example/p.png)" />);
    expect(container.querySelector("img")).toBeNull();
    expect(container.textContent).toContain("[image: logo]");
  });
});
