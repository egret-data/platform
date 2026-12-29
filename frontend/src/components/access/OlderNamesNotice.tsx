import { AlertTriangle } from "lucide-react";

import type { OlderName, OlderNameOutcome } from "@/api/generated/model";

/*
 * Kept snapshots of a table are read under the names its columns had. A grant,
 * rule or classification written, changed or removed on a column answers what
 * became of it on those names (`older_names`); this is how every screen says it.
 */

/** What the `id` of an entry names. A classification's removal gives none. */
export type OlderNameKind = "grant" | "rule";

/** An outcome, or `kept` on a name that a column of the table has today. */
type Line = OlderNameOutcome | "kept_in_use";

const lineOf = (n: OlderName): Line => (n.outcome === "kept" && n.column_in_use ? "kept_in_use" : n.outcome);

/** In the order they are said. `asks`: the reader has something to check. */
const OUTCOMES: Record<Line, { asks: boolean; say: (names: string, many: boolean, preview: boolean) => string }> = {
  differs: {
    asks: true,
    say: (n, many, preview) =>
      `${preview ? "Will not be changed" : "Not changed"} on ${n}. Check what restricts ${many ? "them" : "it"}.`,
  },
  in_use: {
    asks: true,
    say: (n, many, preview) =>
      `${preview ? "Will be left" : "Left"} as it is on ${n}: ${
        many ? "other columns have these names" : "another column has this name"
      } today, and what is on ${many ? "them" : "it"} is not as strict.`,
  },
  other_mask: {
    asks: true,
    say: (n, many, preview) =>
      `Another mask ${preview ? "will stay" : "stays"} on ${n}. Older versions are read under ${many ? "those" : "that one"}.`,
  },
  kept: {
    asks: true,
    say: (n, _many, preview) =>
      `${preview ? "Will stay" : "Still"} restricted on ${n}. Remove it there too if you mean to.`,
  },
  // Never advise removing this one: it is today's column that would lose it.
  kept_in_use: {
    asks: true,
    say: (n, many, preview) => {
      const those = many ? "those columns" : "that column";
      return `${preview ? "Will stay" : "Still"} restricted on ${n}. ${
        many ? "Columns of the table have these names" : "A column of the table has this name"
      } today, and the restriction protects ${those}. Leave it unless you mean to unprotect ${those}.`;
    },
  },
  unknown: {
    asks: true,
    say: (n, many) =>
      `egret cannot tell what other names older versions of the table have for ${n}. Check what restricts ${many ? "them" : "it"}.`,
  },
  covered: { asks: false, say: (n, _many, preview) => `${preview ? "Will also be" : "Also"} restricted on ${n}.` },
  updated: { asks: false, say: (n, _many, preview) => `${preview ? "Will also be" : "Also"} changed on ${n}.` },
};

/** Whether any of them is for the reader to check. */
export const olderNamesAsk = (names: OlderName[]): boolean => names.some((n) => OUTCOMES[lineOf(n)].asks);

const PAGE: Record<OlderNameKind, string> = { grant: "/governance/grants/", rule: "/governance/rules/" };

/**
 * One line per outcome, however many columns have it. Links open in a new tab:
 * the message is shown outside the router, and must not be lost by following
 * one. `preview`: nothing is written yet, so a copy to be made has no page.
 */
export function OlderNamesNotice({
  names,
  kind,
  preview = false,
}: {
  names?: OlderName[];
  kind?: OlderNameKind;
  preview?: boolean;
}) {
  if (!names?.length) return null;
  const asks = olderNamesAsk(names);
  return (
    <div
      role="group"
      aria-label="Older names"
      className={`space-y-1 rounded-md border p-3 text-left text-sm text-foreground ${asks ? "border-destructive/50" : ""}`}
    >
      <p className="flex items-start gap-1.5 font-medium">
        {asks ? <AlertTriangle aria-hidden className="mt-0.5 size-4 shrink-0 text-destructive" /> : null}
        <span>Older versions of the table</span>
      </p>
      {(Object.keys(OUTCOMES) as Line[]).map((outcome) => {
        const entries = names.filter((n) => lineOf(n) === outcome);
        if (entries.length === 0) return null;
        const columns = [...new Set(entries.map((n) => n.column))];
        const linked = kind && !(preview && outcome === "covered") ? entries.filter((n) => n.id) : [];
        return (
          <div key={outcome} className="break-words">
            <p>{OUTCOMES[outcome].say(columns.join(", "), columns.length > 1, preview)}</p>
            {linked.length > 0 ? (
              <ul className="flex max-h-32 flex-wrap gap-x-3 overflow-y-auto">
                {linked.map((n, i) => {
                  const nth = linked.slice(0, i).filter((m) => m.column === n.column).length;
                  return (
                    <li key={n.id}>
                      <a
                        href={`${PAGE[kind!]}${encodeURIComponent(n.id!)}`}
                        target="_blank"
                        rel="noreferrer"
                        className="break-all font-medium text-primary underline"
                      >
                        {`Open the ${kind} on ${n.column}${nth ? ` (${nth + 1})` : ""} (new tab)`}
                      </a>
                    </li>
                  );
                })}
              </ul>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}
