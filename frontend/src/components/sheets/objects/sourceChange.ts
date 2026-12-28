import { useCallback, useRef } from "react";
import { useQueryClient, type QueryClient } from "@tanstack/react-query";
import type { DatasetDetail } from "@/api/datasets";
import { datasetsDsGet } from "@/api/generated/datasets/datasets";
import type { CondRule, SheetColumnMeta, TabSource } from "@/api/generated/model";
import { fetchColumnsCached } from "@/api/sqllab";
import type { OnPicked } from "../dialogs/OpenSourceDialog";
import type { TableObject } from "../doc/objects";
import { tokenize } from "../formula/tokenize";

/** The names of this table's columns that a calculated column's formula reads, folded, as the server resolves them: any case, spaces around a name ignored. */
function namesIn(formula: string, tableName: string): string[] {
  const own = tableName.toLowerCase();
  return tokenize(formula).flatMap(({ ref }) => (ref?.kind === "structured" && ref.column !== null && (ref.tab === null || ref.tab.toLowerCase() === own) ? [ref.column.trim().toLowerCase()] : []));
}

/**
 * The source's columns whose settings this table holds: it sorts, filters, colours or calculates with them, or gave them a label or a format.
 * One the source of now lacks already is not among them, once its columns (`meta`) are known.
 */
export function usedColumns(table: TableObject, meta: readonly SheetColumnMeta[], rules: readonly CondRule[] = []): string[] {
  const calculated = table.calculated ?? [];
  const own = new Set(calculated.map(c => c.id));
  const known = new Set(meta.map(m => m.id));
  const used = new Set([...(table.sort ?? []), ...(table.filters ?? [])].map(x => x.column));
  for (const c of table.columns ?? []) if (c.label != null || c.format != null) used.add(c.id);
  for (const { target } of rules) if (target.kind === "columns") for (const column of target.columns) used.add(column);
  const read = new Set(calculated.flatMap(c => namesIn(c.formula, table.name)));
  for (const { id, title } of meta) if (read.has(title.toLowerCase())) used.add(id);
  return [...used].filter(id => !own.has(id) && (known.size === 0 || known.has(id)));
}

/** The columns a source will have, as far as anyone can say before it is read; null for a query, whose columns come with its rows. */
async function columnsOf(queryClient: QueryClient, ws: string, source: TabSource): Promise<string[] | null> {
  if (source.type === "table") return (await fetchColumnsCached(queryClient, ws, source.database_id, source.catalog, source.schema, source.table))?.map(c => c.name) ?? null;
  if (source.type !== "dataset") return null;
  try {
    return ((await datasetsDsGet(ws, source.dataset_id)).data as DatasetDetail).columns.map(c => c.column_name);
  } catch {
    return null;
  }
}

const listed = (names: readonly string[]) => (names.length < 2 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`);

/** What to say before a change that loses columns the table uses; null when it loses none. */
export function lossText(table: TableObject, meta: readonly SheetColumnMeta[], columns: readonly string[] | null, rules: readonly CondRule[] = []): string | null {
  const titles = new Map(meta.map(m => [m.id, m.title] as const));
  const used = usedColumns(table, meta, rules);
  if (columns === null) return used.length === 0 ? null : `The columns of the new source are not known until it is read. ${table.name} has settings on ${listed(used.map(id => titles.get(id) ?? id))}: what the new source lacks stops working.`;
  const has = new Set(columns);
  const lost = used.filter(id => !has.has(id)).map(id => titles.get(id) ?? id);
  return lost.length === 0 ? null : `The new source has no ${listed(lost)}. ${table.name} sorts, filters, formats or calculates with ${lost.length === 1 ? "it" : "them"}, and that stops working.`;
}

/** The answer of the source dialog for a table that is there already: the same source asked for a second time goes through. */
export function useChangeSource({ ws, table, meta, rules, send }: { ws: string; table: TableObject; meta: readonly SheetColumnMeta[]; rules?: readonly CondRule[]; send: (source: TabSource) => Promise<{ text: string; forbidden: string | null } | null> }): OnPicked {
  const queryClient = useQueryClient();
  const warned = useRef<string | null>(null);
  return useCallback(
    async source => {
      const asked = JSON.stringify(source);
      if (warned.current !== asked) {
        const text = lossText(table, meta, await columnsOf(queryClient, ws, source), rules);
        if (text !== null) {
          warned.current = asked;
          return { text, forbidden: null, again: "Change anyway" };
        }
      }
      return send(source);
    },
    [meta, queryClient, rules, send, table, ws],
  );
}
