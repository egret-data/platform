import { useMemo } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { parseCsvPreview } from "../csvPreview";
import { classifyHref, safeUrlTransform } from "../markdownSafe";

export const CSV_PREVIEW_ROWS = 200;

/** A seed (`.csv`) as a table: the first rows only, and the reader is told when there are more. */
export function CsvPreviewTable({ text }: { text: string }) {
  const csv = useMemo(() => parseCsvPreview(text, { maxRows: CSV_PREVIEW_ROWS }), [text]);
  if (csv.header.length === 0) {
    return <p className="p-4 text-sm text-muted-foreground">This file is empty.</p>;
  }
  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="dbt-csv-preview">
      <div className="shrink-0 border-b px-3 py-1 text-xs text-muted-foreground" role="status">
        {csv.moreRows
          ? `Showing the first ${csv.rows.length} rows. The file has more: open the Source tab to see all of it.`
          : `${csv.rows.length} ${csv.rows.length === 1 ? "row" : "rows"}`}
        {csv.moreColumns ? " · Extra columns are not shown." : ""}
      </div>
      <div className="min-h-0 flex-1 overflow-auto">
        <Table aria-label="CSV preview">
          <TableHeader>
            <TableRow>
              <TableHead className="w-10 text-right text-muted-foreground">#</TableHead>
              {csv.header.map((h, i) => (
                <TableHead key={i} className="whitespace-nowrap">
                  {h}
                </TableHead>
              ))}
            </TableRow>
          </TableHeader>
          <TableBody>
            {csv.rows.map((r, ri) => (
              <TableRow key={ri}>
                <TableCell className="text-right text-xs text-muted-foreground">{ri + 1}</TableCell>
                {r.map((c, ci) => (
                  <TableCell key={ci} className="max-w-xs truncate whitespace-nowrap" title={c}>
                    {c}
                  </TableCell>
                ))}
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
    </div>
  );
}

/**
 * A `.md` file rendered. No raw HTML is ever turned into elements (react-markdown without
 * `rehype-raw`: a `<script>` is shown as text), URLs outside http(s)/mailto/#anchor are dropped,
 * images are not loaded (an `<img>` would call out from the developer's browser), and an external
 * link opens in a new tab with `rel="noopener noreferrer"`.
 */
export function MarkdownPreview({ text }: { text: string }) {
  return (
    <div
      className="h-full space-y-3 overflow-auto p-4 text-sm [&_a]:text-primary [&_a]:underline [&_blockquote]:border-l-2 [&_blockquote]:pl-3 [&_code]:rounded [&_code]:bg-muted [&_code]:px-1 [&_h1]:text-xl [&_h1]:font-semibold [&_h2]:text-lg [&_h2]:font-semibold [&_h3]:font-semibold [&_ol]:list-decimal [&_ol]:pl-5 [&_pre]:overflow-x-auto [&_pre]:rounded [&_pre]:bg-muted [&_pre]:p-2 [&_table]:border-collapse [&_td]:border [&_td]:px-2 [&_td]:py-1 [&_th]:border [&_th]:px-2 [&_th]:py-1 [&_ul]:list-disc [&_ul]:pl-5"
      data-testid="dbt-md-preview"
    >
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        urlTransform={safeUrlTransform}
        components={{
          a: ({ href, children }) => {
            const c = classifyHref(href);
            if (c.kind === "blocked") return <span>{children}</span>;
            if (c.kind === "anchor") return <a href={c.href}>{children}</a>;
            return (
              <a href={c.href} target="_blank" rel="noopener noreferrer">
                {children}
              </a>
            );
          },
          img: ({ alt }) => <span className="text-muted-foreground">[image{alt ? `: ${alt}` : ""}]</span>,
        }}
      >
        {text}
      </ReactMarkdown>
    </div>
  );
}
