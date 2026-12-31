import { Component, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { Link } from "react-router-dom";
import type { DbtPlanningPerson } from "@/api/generated/model";
import { classifyHref, safeUrlTransform } from "@/components/dbt/markdownSafe";
import { Checkbox } from "@/components/ui/checkbox";
import { cn } from "@/lib/utils";
import { FORMER_MEMBER } from "./mentions";
import { issuePath } from "./planUi";

const ISSUE_REF = /(?<![A-Za-z0-9])EG-([1-9]\d*)(?![0-9])/gi;

export const MAX_MARKDOWN_DEPTH = 30;
export const MAX_MARKDOWN_CELLS = 1000;
export const MAX_MARKDOWN_NODES = 20000;

type MarkdownLimitKind = "depth" | "cells" | "nodes";

class MarkdownLimitError extends Error {
  readonly kind: MarkdownLimitKind;
  constructor(kind: MarkdownLimitKind) {
    super(`Markdown ${kind} limit reached`);
    this.kind = kind;
  }
}

type MdNode = {
  type?: string;
  value?: string;
  url?: string;
  children?: MdNode[];
  data?: Record<string, unknown>;
};

/**
 * The nesting a single source line opens: quote, list and indentation markers stripped in one
 * alternating loop, stopping once the limit is passed.
 */
function lineDepth(line: string): number {
  let depth = 0;
  let i = 0;
  const n = line.length;
  while (i < n) {
    let ws = 0;
    let j = i;
    while (j < n && (line[j] === " " || line[j] === "\t")) {
      ws += line[j] === "\t" ? 4 : 1;
      j += 1;
    }
    if (ws > 0) {
      depth += Math.floor(ws / 2);
      if (depth > MAX_MARKDOWN_DEPTH) return depth;
      i = j;
    }
    if (i >= n) break;
    const ch = line[i]!;
    if (ch === ">") {
      i += 1;
      if (i < n && (line[i] === " " || line[i] === "\t")) i += 1;
      depth += 1;
      if (depth > MAX_MARKDOWN_DEPTH) return depth;
      continue;
    }
    let after = -1;
    if ((ch === "-" || ch === "+" || ch === "*") && i + 1 < n && (line[i + 1] === " " || line[i + 1] === "\t")) {
      after = i + 2;
    } else if (ch >= "0" && ch <= "9") {
      let k = i;
      let digits = 0;
      while (k < n && line[k]! >= "0" && line[k]! <= "9" && digits < 9) {
        k += 1;
        digits += 1;
      }
      if (
        digits > 0 &&
        k < n &&
        (line[k] === "." || line[k] === ")") &&
        k + 1 < n &&
        (line[k + 1] === " " || line[k + 1] === "\t")
      ) {
        after = k + 2;
      }
    }
    if (after !== -1) {
      i = after;
      depth += 1;
      if (depth > MAX_MARKDOWN_DEPTH) return depth;
      continue;
    }
    break;
  }
  return depth;
}

/** Columns a pipe-separated line shows before the parser trims or pads it; 0 when it has no pipe. */
function rowColumns(line: string): number {
  const trimmed = line.trim();
  if (!trimmed.includes("|")) return 0;
  let pipes = 0;
  for (let i = 0; i < trimmed.length; i++) if (trimmed[i] === "|") pipes += 1;
  let cells = pipes + 1;
  if (trimmed.startsWith("|")) cells -= 1;
  if (trimmed.endsWith("|")) cells -= 1;
  return Math.max(1, cells);
}

/** More emphasis marks than this, or a run of 100, is shown as plain text. */
const MAX_EMPHASIS_MARKS = 8000;
const EMPHASIS_RUN = /\*{100}|_{100}|~{100}/;
/** A thematic break line of `*` or `_` (at least three, spaces allowed) is an ordinary rule.
 *  Spaces are matched in one place only: two neighbouring runs of them cost quadratic time. */
const THEMATIC_BREAK = /^[ \t]{0,3}([*_])(?:[ \t]*\1){2,}[ \t]*$/;

/** Columns of a GFM delimiter row such as `|---|---|`, or 0 when the line is not one. */
function delimiterColumns(line: string): number {
  const trimmed = line.trim();
  if (!trimmed.includes("|")) return 0;
  const body = trimmed.startsWith("|") ? trimmed.slice(1) : trimmed;
  const withoutTrail = body.endsWith("|") ? body.slice(0, -1) : body;
  const parts = withoutTrail.split("|");
  if (parts.length === 0 || !parts.every((part) => /^[ \t]*:?-+:?[ \t]*$/.test(part))) return 0;
  return parts.length;
}

/**
 * Whether a text goes past what the screen renders as Markdown: nesting depth or table cells.
 * Runs over the source before the parser sees it: never skips a line because it believes a fence
 * is open, counts a table's cells as its delimiter row's columns times its following non-blank
 * rows (the parser pads every row to that width), and falls back when unsure.
 */
export function planMarkdownLimit(text: string): "depth" | "cells" | null {
  const lines = text.split(/\r\n|\r|\n/);
  // Emphasis marks cost the parser quadratic time, before any tree exists to measure.
  let emphasis = 0;
  for (const line of lines) {
    if (THEMATIC_BREAK.test(line)) continue;
    if (EMPHASIS_RUN.test(line)) return "depth";
    emphasis += line.match(/[*_~]/g)?.length ?? 0;
    if (emphasis > MAX_EMPHASIS_MARKS) return "depth";
  }
  let cells = 0;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]!;
    if (THEMATIC_BREAK.test(line)) continue;
    if (lineDepth(line) > MAX_MARKDOWN_DEPTH) return "depth";
    const columns = delimiterColumns(line);
    if (columns === 0) continue;
    const header = i > 0 && lines[i - 1]!.trim() !== "" ? Math.max(columns, rowColumns(lines[i - 1]!)) : columns;
    cells += header;
    if (cells > MAX_MARKDOWN_CELLS) return "cells";
    let j = i + 1;
    while (j < lines.length && lines[j]!.trim() !== "") {
      cells += Math.max(columns, rowColumns(lines[j]!));
      if (cells > MAX_MARKDOWN_CELLS) return "cells";
      j += 1;
    }
  }
  return null;
}

/** The parsed tree's own limits: depth, table cells (including the parser's padded cells), node count. */
export function markdownTreeLimit(tree: unknown): MarkdownLimitKind | null {
  let nodes = 0;
  let cells = 0;
  const stack: { node: MdNode; depth: number }[] = [{ node: tree as MdNode, depth: -1 }];
  while (stack.length > 0) {
    const { node, depth } = stack.pop()!;
    nodes += 1;
    if (nodes > MAX_MARKDOWN_NODES) return "nodes";
    if (depth > MAX_MARKDOWN_DEPTH) return "depth";
    if (node.type === "table") {
      // mdast-to-hast pads every row to the delimiter row's width.
      cells += ((node as { align?: unknown[] }).align?.length ?? node.children?.[0]?.children?.length ?? 0) * (node.children?.length ?? 0);
      if (cells > MAX_MARKDOWN_CELLS) return "cells";
    }
    const children = node.children;
    if (Array.isArray(children)) {
      for (let i = children.length - 1; i >= 0; i--) {
        const child = children[i];
        if (child !== undefined) stack.push({ node: child, depth: depth + 1 });
      }
    }
  }
  return null;
}

/** Runs on the parsed mdast before mdast-to-hast, so a padded table or a deep tree never reaches the renderer. */
function remarkMarkdownLimits() {
  return (tree: unknown) => {
    const limit = markdownTreeLimit(tree);
    if (limit !== null) throw new MarkdownLimitError(limit);
  };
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

const MENTION = /@\[([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})\]/g;
/** Where a mark is only text, as the server reads it (`mentions_in_text`): it tells nobody, so nothing is drawn. */
const NO_MENTIONS = new Set(["code", "inlineCode", "html", "image", "definition", "blockquote", "footnoteDefinition"]);
const RAW_CODE = /^<(\/?)(?:code|pre)(?=[\s/>])/i;

/**
 * `@[<user id>]` becomes "@Name", for the people the server named and only where a mention counts. A person who has left
 * reads "@Former member" as plain text.
 */
function remarkMentions(people: readonly DbtPlanningPerson[]) {
  const names = new Map(people.map((p) => [p.id.toLowerCase(), p.display_name]));
  const split = (value: string): MdNode[] => {
    const parts: MdNode[] = [];
    let last = 0;
    for (const match of value.matchAll(MENTION)) {
      const id = match[1]!.toLowerCase();
      const name = names.get(id);
      if (name === undefined) continue;
      if (match.index > last) parts.push({ type: "text", value: value.slice(last, match.index) });
      const text = { type: "text", value: `@${name}` };
      parts.push(
        name === FORMER_MEMBER
          ? text
          : {
              type: "mention",
              data: { hName: "span", hProperties: { className: "font-medium text-primary", "data-mention": id }, hChildren: [text] },
            },
      );
      last = match.index + match[0].length;
    }
    if (parts.length === 0) return [{ type: "text", value }];
    if (last < value.length) parts.push({ type: "text", value: value.slice(last) });
    return parts;
  };
  const walk = (node: MdNode) => {
    if (!Array.isArray(node.children)) return;
    const next: MdNode[] = [];
    // Inside an HTML `<code>` or `<pre>` of the same block the text is not a mention either.
    let raw = 0;
    for (const child of node.children) {
      if (child.type === "html") {
        const tag = RAW_CODE.exec(child.value ?? "");
        if (tag) raw = tag[1] ? Math.max(0, raw - 1) : raw + 1;
      }
      if (raw === 0 && child.type === "text" && typeof child.value === "string") {
        next.push(...split(child.value));
        continue;
      }
      if (raw === 0 && child.type && !NO_MENTIONS.has(child.type)) walk(child);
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

function limitNote(kind: MarkdownLimitKind | null): string {
  switch (kind) {
    case "depth":
      return "This text is nested too deeply to show as formatted Markdown, so it is shown as plain text.";
    case "cells":
      return "This text has too many table cells to show as formatted Markdown, so it is shown as plain text.";
    case "nodes":
      return "This text has too much content to show as formatted Markdown, so it is shown as plain text.";
    default:
      return "This text could not be shown as formatted Markdown, so it is shown as plain text.";
  }
}

export class MarkdownErrorBoundary extends Component<
  { text: string; children: ReactNode },
  { failed: boolean; kind: MarkdownLimitKind | null }
> {
  state = { failed: false, kind: null as MarkdownLimitKind | null };

  static getDerivedStateFromError(error: unknown): { failed: boolean; kind: MarkdownLimitKind | null } {
    return { failed: true, kind: error instanceof MarkdownLimitError ? error.kind : null };
  }

  render() {
    if (this.state.failed) {
      return <PlainText text={this.props.text} note={limitNote(this.state.kind)} />;
    }
    return this.props.children;
  }
}

const ROOT_CLASS =
  "min-w-0 break-words text-sm leading-relaxed [&>*+*]:mt-4 [&_blockquote>*+*]:mt-4 [&_li>*+*]:mt-4 [&_a]:text-primary [&_a]:underline [&_code]:rounded [&_code]:bg-muted [&_code]:px-1 [&_pre_code]:bg-transparent [&_pre_code]:p-0";

function MarkdownBody({ text, ws, mentions }: { text: string; ws: string; mentions: readonly DbtPlanningPerson[] }) {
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
    ul: ({ children, className }) => (
      <ul className={cn(className, className?.includes("contains-task-list") ? "list-none pl-0" : "list-disc pl-5")}>
        {children}
      </ul>
    ),
    ol: ({ children }) => <ol className="list-decimal pl-5">{children}</ol>,
    li: ({ children, className }) => (
      <li className={cn(className, className?.includes("task-list-item") && "list-none")}>{children}</li>
    ),
  };

  return (
    <ReactMarkdown
      remarkPlugins={[remarkGfm, remarkMarkdownLimits, remarkIssueLinks(ws), remarkMentions(mentions)]}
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
  mentions,
}: {
  text: string;
  ws: string;
  /** The people the server says this text mentions. */
  mentions?: readonly DbtPlanningPerson[] | null;
  className?: string;
}) {
  const limit = planMarkdownLimit(text);
  return (
    <div className={cn(ROOT_CLASS, className)}>
      {limit !== null ? (
        <PlainText text={text} note={limitNote(limit)} />
      ) : (
        <MarkdownErrorBoundary key={text} text={text}>
          <MarkdownBody text={text} ws={ws} mentions={mentions ?? []} />
        </MarkdownErrorBoundary>
      )}
    </div>
  );
}
