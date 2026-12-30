import { Component, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { Link } from "react-router-dom";
import { classifyHref, safeUrlTransform } from "@/components/dbt/markdownSafe";
import { Checkbox } from "@/components/ui/checkbox";
import { cn } from "@/lib/utils";
import { issuePath } from "./planUi";

const ISSUE_REF = /(?<![A-Za-z0-9])EG-([1-9]\d*)(?![0-9])/gi;

export const MAX_MARKDOWN_DEPTH = 10;
export const MAX_MARKDOWN_CELLS = 1000;

type MdNode = {
  type?: string;
  value?: string;
  url?: string;
  children?: MdNode[];
  data?: Record<string, unknown>;
};

/** The nesting a single source line opens: blockquotes, indentation and list markers in a row. */
function lineDepth(line: string): number {
  let rest = line;
  let depth = 0;
  const quote = /^ {0,3}>[ \t]?/;
  while (quote.test(rest)) {
    rest = rest.replace(quote, "");
    depth += 1;
    if (depth > MAX_MARKDOWN_DEPTH) return depth;
  }
  const indent = /^[ \t]*/.exec(rest)?.[0].length ?? 0;
  depth += Math.floor(indent / 2);
  rest = rest.replace(/^[ \t]*/, "");
  const marker = /^(?:[-+*]|\d{1,9}[.)])[ \t]+/;
  while (marker.test(rest)) {
    rest = rest.replace(marker, "");
    depth += 1;
    if (depth > MAX_MARKDOWN_DEPTH) return depth;
  }
  return depth;
}

/**
 * Whether a text goes past what the screen renders as Markdown: nesting depth and table cells.
 * Scanned over the source before the parser sees it, so a hostile text never reaches the renderer.
 */
export function planMarkdownLimit(text: string): "depth" | "cells" | null {
  let cells = 0;
  let fence: string | null = null;
  for (const line of text.split(/\r?\n/)) {
    const trimmed = line.trimStart();
    const fenceMatch = /^(`{3,}|~{3,})/.exec(trimmed);
    if (fenceMatch) {
      if (fence === null) fence = fenceMatch[1][0];
      else if (fence === fenceMatch[1][0]) fence = null;
      continue;
    }
    if (fence !== null) continue;
    if (lineDepth(line) > MAX_MARKDOWN_DEPTH) return "depth";
    if (trimmed.includes("|")) {
      const parts = trimmed.split("|").length - 1;
      const columns = trimmed.startsWith("|") && trimmed.endsWith("|") ? Math.max(0, parts - 1) : parts + 1;
      cells += Math.max(1, columns);
      if (cells > MAX_MARKDOWN_CELLS) return "cells";
    }
  }
  return null;
}

/** One remark pass over text nodes: `EG-9` becomes an internal issue link, code and links are left alone. */
function remarkIssueLinks(ws: string) {
  const split = (value: string): MdNode[] => {
    const parts: MdNode[] = [];
    let last = 0;
    const re = new RegExp(ISSUE_REF.source, ISSUE_REF.flags);
    let match: RegExpExecArray | null;
    while ((match = re.exec(value)) !== null) {
      if (match.index > last) parts.push({ type: "text", value: value.slice(last, match.index) });
      const number = Number(match[1]);
      parts.push({
        type: "link",
        url: issuePath(ws, number),
        data: { hProperties: { "data-egret-issue": String(number) } },
        children: [{ type: "text", value: match[0] }],
      });
      last = match.index + match[0].length;
    }
    if (parts.length === 0) return [{ type: "text", value }];
    if (last < value.length) parts.push({ type: "text", value: value.slice(last) });
    return parts;
  };
  const skip = new Set(["code", "inlineCode", "link", "linkReference", "image", "html", "definition"]);
  const walk = (node: MdNode) => {
    if (!Array.isArray(node.children)) return;
    const next: MdNode[] = [];
    for (const child of node.children) {
      if (child.type === "text" && typeof child.value === "string") {
        next.push(...split(child.value));
        continue;
      }
      if (!child.type || !skip.has(child.type)) walk(child);
      next.push(child);
    }
    node.children = next;
  };
  return () => {
    return (tree: unknown) => walk(tree as MdNode);
  };
}

function PlainText({ text, note }: { text: string; note: string }) {
  return (
    <div className="grid gap-2">
      <p className="text-xs text-muted-foreground">{note}</p>
      <pre className="max-h-96 overflow-auto whitespace-pre-wrap break-words rounded bg-muted p-2 text-xs select-text">
        {text}
      </pre>
    </div>
  );
}

export class MarkdownErrorBoundary extends Component<{ text: string; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  render() {
    if (this.state.failed) {
      return (
        <PlainText
          text={this.props.text}
          note="This text could not be shown as formatted Markdown, so it is shown as plain text."
        />
      );
    }
    return this.props.children;
  }
}

const ROOT_CLASS =
  "min-w-0 break-words text-sm leading-relaxed [&_a]:text-primary [&_a]:underline [&_code]:rounded [&_code]:bg-muted [&_code]:px-1 [&_ol]:list-decimal [&_ol]:pl-5 [&_ul]:list-disc [&_ul]:pl-5 [&_pre_code]:bg-transparent [&_pre_code]:p-0";

function MarkdownBody({ text, ws }: { text: string; ws: string }) {
  const internalUrl = (url: string, key: string, node?: { properties?: Record<string, unknown> }): string | null =>
    key === "href" && node?.properties && "data-egret-issue" in node.properties ? url : safeUrlTransform(url);

  const components: Components = {
    a: ({ href, children, node }) => {
      if (node?.properties && "data-egret-issue" in node.properties && typeof href === "string") {
        return <Link to={href}>{children}</Link>;
      }
      const c = classifyHref(href);
      if (c.kind === "blocked") return <span>{children}</span>;
      if (c.kind === "anchor") {
        return (
          <a href={c.href} rel="noopener noreferrer nofollow">
            {children}
          </a>
        );
      }
      return (
        <a href={c.href} target="_blank" rel="noopener noreferrer nofollow">
          {children}
        </a>
      );
    },
    img: ({ src, alt }) => {
      const label = alt?.trim() ? alt.trim() : "image";
      const c = classifyHref(typeof src === "string" ? src : null);
      if (c.kind === "blocked") return <span className="text-muted-foreground">{label}</span>;
      return (
        <a href={c.href} target="_blank" rel="noopener noreferrer nofollow">
          {label}
        </a>
      );
    },
    table: ({ children }) => (
      <div className="overflow-x-auto">
        <table className="w-full border-collapse text-sm">{children}</table>
      </div>
    ),
    input: ({ checked, type }) =>
      type === "checkbox" ? (
        <Checkbox
          checked={Boolean(checked)}
          disabled
          aria-label={checked ? "Completed task" : "Unchecked task"}
          className="mr-1 align-middle"
        />
      ) : null,
    th: ({ children }) => <th className="border px-2 py-1 text-left font-semibold">{children}</th>,
    td: ({ children }) => <td className="border px-2 py-1 align-top">{children}</td>,
    pre: ({ children }) => <pre className="overflow-x-auto rounded bg-muted px-2 py-1 text-xs">{children}</pre>,
    h1: ({ children }) => <h1 className="text-lg font-semibold">{children}</h1>,
    h2: ({ children }) => <h2 className="text-base font-semibold">{children}</h2>,
    h3: ({ children }) => <h3 className="text-sm font-semibold">{children}</h3>,
    h4: ({ children }) => <h4 className="text-sm font-semibold">{children}</h4>,
    h5: ({ children }) => <h5 className="text-sm font-semibold">{children}</h5>,
    h6: ({ children }) => <h6 className="text-sm font-semibold">{children}</h6>,
    blockquote: ({ children }) => <blockquote className="border-l-2 pl-3">{children}</blockquote>,
  };

  return (
    <ReactMarkdown
      remarkPlugins={[remarkGfm, remarkIssueLinks(ws)]}
      urlTransform={internalUrl}
      components={components}
    >
      {text}
    </ReactMarkdown>
  );
}

/**
 * The issue description and comment Markdown (spec 14): react-markdown without raw HTML,
 * URLs outside http(s)/mailto/#anchor dropped, images shown as links so opening an issue
 * makes no request to another host, external links rel="noopener noreferrer nofollow", and
 * `EG-9` linked to the issue in one remark pass while `#9` and code stays text. A text
 * past the nesting and table limits is plain text with one sentence, and a render error
 * falls back to plain text instead of taking the page down.
 */
export function PlanMarkdown({
  text,
  ws,
  className,
}: {
  text: string;
  ws: string;
  className?: string;
}) {
  const limit = planMarkdownLimit(text);
  return (
    <div className={cn(ROOT_CLASS, className)}>
      {limit === "depth" ? (
        <PlainText
          text={text}
          note="This text is nested too deeply to show as formatted Markdown, so it is shown as plain text."
        />
      ) : limit === "cells" ? (
        <PlainText
          text={text}
          note="This text has too many table cells to show as formatted Markdown, so it is shown as plain text."
        />
      ) : (
        <MarkdownErrorBoundary key={text} text={text}>
          <MarkdownBody text={text} ws={ws} />
        </MarkdownErrorBoundary>
      )}
    </div>
  );
}
