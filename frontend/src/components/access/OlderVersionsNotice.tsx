import { AlertTriangle } from "lucide-react";

import type { OlderVersionColumn, OlderVersions } from "@/api/generated/model";

/*
 * A renamed column keeps its classifications, masks and denies on its old name:
 * kept snapshots of the table are read under it. Taking such a restriction away
 * leaves those snapshots readable, which every screen that does it says here.
 */

/** egret could not look: an empty list then proves nothing. */
export const OLDER_VERSIONS_UNKNOWN: OlderVersions = { checked: false, total: 0, columns: [] };

/** Whether there is something to say: a column to list, or that egret could not tell. */
export function hasOlderVersions(older: OlderVersions | null | undefined): older is OlderVersions {
  return !!older && (!older.checked || older.total > 0 || older.columns.length > 0);
}

/**
 * What removing a column's classification would open to older versions, as the
 * warehouse's resource-tags list says it. `checked: false` is the server saying
 * it could not tell; that list always sends the key, so nothing else is "not known".
 */
export function olderOfAssignment(a?: {
  checked?: boolean;
  older_version?: OlderVersionColumn | null;
}): OlderVersions | undefined {
  const columns = a?.older_version ? [a.older_version] : [];
  const checked = a?.checked !== false;
  if (checked && columns.length === 0) return undefined;
  return { checked, total: columns.length, columns };
}

const opensToday = (c: OlderVersionColumn) => c.reason === "restricted" && c.same_column_now;

function ColumnLine({ column: c }: { column: OlderVersionColumn }) {
  const count = `${c.snapshots} kept ${c.snapshots === 1 ? "snapshot" : "snapshots"}`;
  return (
    <li className="break-words">
      <span className="break-all font-mono text-xs font-medium">{`${c.catalog}.${c.schema}.${c.table}.${c.column}`}</span>
      {`: ${count}, the newest of ${new Date(c.newest_snapshot_at).toLocaleDateString()}. `}
      {c.reason === "named_in_expression" ? (
        <span>{`A rule's expression names it, and in those versions it is another column${
          c.renamed_to ? ` (named ${c.renamed_to} today)` : ""
        }.`}</span>
      ) : c.same_column_now ? (
        <strong>Still the same column today: its current data is shown too.</strong>
      ) : (
        <>
          <span>{c.renamed_to ? `Named ${c.renamed_to} today. ` : "Not in the table today under this name. "}</span>
          <strong>Nothing on today&apos;s table shows that this name still protects them.</strong>
        </>
      )}
    </li>
  );
}

/**
 * What kept snapshots lose, before a change (`after` false) or once it is
 * made. Nothing to say renders nothing.
 */
export function OlderVersionsNotice({ older, after = false }: { older?: OlderVersions | null; after?: boolean }) {
  if (!hasOlderVersions(older)) return null;
  const { columns, total, checked } = older;
  const rest = total - columns.length;
  let lead: string | null = null;
  if (columns.some(opensToday)) {
    lead = after
      ? "Today's data is shown too, not only older versions."
      : "After this, today's data is shown too, not only older versions.";
  } else if (columns.some((c) => c.reason === "restricted")) {
    lead = after
      ? "Older versions of the table are no longer restricted by it."
      : "After this, older versions of the table are no longer restricted by it.";
  }
  return (
    <div
      role="group"
      aria-label="Older versions"
      className="space-y-1 rounded-md border border-destructive/50 p-3 text-left text-sm text-foreground"
    >
      <p className="flex items-start gap-1.5 font-medium">
        <AlertTriangle aria-hidden className="mt-0.5 size-4 shrink-0 text-destructive" />
        <span>{lead ?? "Older versions of the table"}</span>
      </p>
      {columns.length > 0 ? (
        <ul className="max-h-48 list-disc space-y-1 overflow-y-auto pl-5">
          {columns.map((c) => (
            <ColumnLine key={`${c.catalog}.${c.schema}.${c.table}.${c.column}.${c.reason}`} column={c} />
          ))}
        </ul>
      ) : null}
      {rest > 0 ? <p>{`${rest} more ${rest === 1 ? "is" : "are"} not listed.`}</p> : null}
      {checked ? null : (
        <p>
          egret cannot tell whether kept snapshots of every table still have these column names. Older versions may be
          readable without this restriction.
        </p>
      )}
    </div>
  );
}
