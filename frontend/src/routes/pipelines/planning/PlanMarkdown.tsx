import { cloneElement, isValidElement, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { Link } from "react-router-dom";
import { classifyHref, safeUrlTransform } from "@/components/dbt/markdownSafe";
import { Checkbox } from "@/components/ui/checkbox";
import { cn } from "@/lib/utils";
import { issuePath } from "./planUi";

const ISSUE_REF = /(?<![A-Za-z0-9])EG-([1-9]\d*)(?![0-9])/gi;

function linkify(children: ReactNode, ws: string): ReactNode {
  if (typeof children === "string") {
    const parts: ReactNode[] = [];
    let last = 0;
    const re = new RegExp(ISSUE_REF.source, ISSUE_REF.flags);
    let match: RegExpExecArray | null;
    while ((match = re.exec(children)) !== null) {
      if (match.index > last) parts.push(children.slice(last, match.index));
      const number = Number(match[1]);
      parts.push(
        <Link key={`${match.index}-${match[0]}`} to={issuePath(ws, number)} className="text-primary underline">
          {match[0]}
        </Link>,
      );
      last = match.index + match[0].length;
    }
    if (parts.length === 0) return children;
    if (last < children.length) parts.push(children.slice(last));
    return parts;
  }
  if (Array.isArray(children)) {
    return children.map((child) => linkify(child, ws));
  }
  if (isValidElement<{ children?: ReactNode }>(children)) {
    const type = children.type;
    if (type === "code" || type === "pre" || type === "a" || type === "img" || type === "input" || type === "button") {
      return children;
    }
    if (children.props.children === undefined) return children;
    return cloneElement(children, { ...children.props, children: linkify(children.props.children, ws) });
  }
  return children;
}

/**
 * The issue description and comment Markdown (spec 14): react-markdown without raw HTML,
 * URLs outside http(s)/mailto/#anchor dropped, images shown as links so opening an issue
 * makes no request to another host, external links rel="noopener noreferrer nofollow", and
 * `EG-9` linked to the issue while `#9` and code stays text.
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
  const block = (children: ReactNode) => linkify(children, ws);
  const components: Components = {
    a: ({ href, children }) => {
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
    th: ({ children }) => <th className="border px-2 py-1 text-left font-semibold">{block(children)}</th>,
    td: ({ children }) => <td className="border px-2 py-1 align-top">{block(children)}</td>,
    pre: ({ children }) => <pre className="overflow-x-auto rounded bg-muted p-2 text-xs">{children}</pre>,
    p: ({ children }) => <p>{block(children)}</p>,
    li: ({ children }) => <li>{block(children)}</li>,
    h1: ({ children }) => <h1 className="text-lg font-semibold">{block(children)}</h1>,
    h2: ({ children }) => <h2 className="text-base font-semibold">{block(children)}</h2>,
    h3: ({ children }) => <h3 className="text-sm font-semibold">{block(children)}</h3>,
    h4: ({ children }) => <h4 className="text-sm font-semibold">{block(children)}</h4>,
    h5: ({ children }) => <h5 className="text-sm font-semibold">{block(children)}</h5>,
    h6: ({ children }) => <h6 className="text-sm font-semibold">{block(children)}</h6>,
    blockquote: ({ children }) => <blockquote className="border-l-2 pl-3">{block(children)}</blockquote>,
  };

  return (
    <div
      className={cn(
        "min-w-0 break-words text-sm leading-relaxed",
        "[&_a]:text-primary [&_a]:underline",
        "[&_code]:rounded [&_code]:bg-muted [&_code]:px-1",
        "[&_ol]:list-decimal [&_ol]:pl-5 [&_ul]:list-disc [&_ul]:pl-5",
        "[&_pre_code]:bg-transparent [&_pre_code]:p-0",
        className,
      )}
    >
      <ReactMarkdown remarkPlugins={[remarkGfm]} urlTransform={safeUrlTransform} components={components}>
        {text}
      </ReactMarkdown>
    </div>
  );
}
