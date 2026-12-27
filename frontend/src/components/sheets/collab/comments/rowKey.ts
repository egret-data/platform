import type { CommentAnchor, CommentThread, ThreadKey } from "@/api/generated/model";
import { columnTitle, type ViewColumn } from "../../doc/docOps";
import type { Cell } from "../../grid/source/CellSource";

/** Comments on rows of a connected table (spec §7.2): a row is named by its key, never by its number. */

export const MAX_KEY_COLUMNS = 4;
const MAX_KEY_CHARS = 256;

/** The rows a table has read. */
export interface LoadedRows {
  peek: (row: number, col: number) => Cell | undefined;
  loadedRows: () => Iterable<number>;
}

/** What can go into a key of one loaded row: column id to its text, null for an empty cell. */
export type RowValues = Readonly<Record<string, string | null>>;

/** Whole numbers, text, dates and uuids can be keys. The client cannot tell a whole number from a decimal: the server refuses that one. */
export const canBeKey = (c: ViewColumn): boolean => c.calc !== true && c.masked !== true && (c.type === "n" || c.type === "s" || c.type === "d");

function keyText(cell: Cell): string | null {
  return cell.t === "n" || cell.t === "s" || cell.t === "d" ? cell.v : null;
}

/** The key values a loaded row could have; null while the row is not loaded. */
export function rowValues(rows: LoadedRows, columns: readonly ViewColumn[], row: number): RowValues | null {
  const out: Record<string, string | null> = {};
  for (const c of columns) {
    if (!canBeKey(c)) continue;
    const cell = rows.peek(row, c.index);
    if (cell === undefined) return null;
    out[c.id] = keyText(cell);
  }
  return out;
}

export const EMPTY_KEY_TEXT = "This row has no value in its row key, so it cannot take a comment.";
const LONG_KEY_TEXT = "A row key value of this row is longer than 256 characters, so it cannot take a comment.";
const MASKED_KEY_TEXT = "You see a column of the row key masked, so you cannot comment on rows of this table.";
const LOST_KEY_TEXT = "The row key names a column this table does not have any more. Someone who can edit this workbook has to choose it again.";

/** Why this row cannot take a comment under this key, or null. */
export function keyProblem(key: readonly string[], columns: readonly ViewColumn[], values: RowValues): string | null {
  for (const id of key) {
    const column = columns.find(c => c.id === id);
    if (column === undefined) return LOST_KEY_TEXT;
    if (column.masked === true) return MASKED_KEY_TEXT;
    const value = values[id];
    if (value === undefined) return LOST_KEY_TEXT;
    if (value === null) return EMPTY_KEY_TEXT;
    if (Array.from(value).length > MAX_KEY_CHARS) return LONG_KEY_TEXT;
  }
  return null;
}

export function rowAnchor(object: string, session: string, key: readonly string[], values: RowValues): Extract<CommentAnchor, { kind: "table_row" }> {
  return { kind: "table_row", object, session, key: key.map(id => values[id] ?? null), column: null };
}

/** A column's name in the document; its id when the table does not have it any more. */
export function titleOf(columns: readonly ViewColumn[], id: string): string {
  const c = columns.find(x => x.id === id);
  return c === undefined ? id : columnTitle(c);
}

/** "Orders, order_id 1042": the table and the key as the reader sees it, with the document's column names. */
export function rowPlace(table: string, columns: readonly ViewColumn[], key: ThreadKey | undefined): string {
  if (key === undefined) return `${table}, row`;
  return `${table}, ${key.columns.map((id, i) => `${titleOf(columns, id)} ${key.values[i] ?? ""}`).join(", ")}`;
}

const joined = (values: readonly (string | null)[]) => JSON.stringify(values);

/** The threads of a table by the key they were made with; a table's key may have changed since, so there can be several sets of columns. */
export function rowMatcher(threads: readonly CommentThread[], columns: readonly ViewColumn[], rows: Pick<LoadedRows, "peek">): (row: number) => CommentThread[] {
  const sets = new Map<string, { at: number[]; by: Map<string, CommentThread[]> }>();
  for (const t of threads) {
    const key = t.anchor.key;
    if (t.anchor.kind !== "table_row" || key == null || key.columns.length === 0) continue;
    const at = key.columns.map(id => columns.find(c => c.id === id)?.index ?? -1);
    if (at.includes(-1)) continue;
    const name = joined(key.columns);
    const set = sets.get(name) ?? { at, by: new Map<string, CommentThread[]>() };
    sets.set(name, set);
    const value = joined(key.values);
    set.by.set(value, [...(set.by.get(value) ?? []), t]);
  }
  if (sets.size === 0) return () => [];
  return row => {
    const found: CommentThread[] = [];
    for (const { at, by } of sets.values()) {
      const values = at.map(col => {
        const cell = rows.peek(row, col);
        return cell === undefined ? null : keyText(cell);
      });
      if (!values.includes(null)) found.push(...(by.get(joined(values)) ?? []));
    }
    return found;
  };
}

/** The row of a thread among the rows read so far, else its place in the sort order when the server knows it, else null. */
export function findRow(thread: CommentThread, columns: readonly ViewColumn[], rows: LoadedRows): number | null {
  const match = rowMatcher([thread], columns, rows);
  for (const row of rows.loadedRows()) if (match(row).length > 0) return row;
  return thread.anchor.row;
}

const KEY_NAME = /(^|_)(id|key|uuid|code|no|number)$/i;
/** Loaded rows looked at to tell a column that repeats. */
const SAMPLE = 500;

export interface KeyChoice {
  column: ViewColumn;
  /** The source calls it a key, or it is named like one, and it does not repeat in the rows read so far. A hint, not a proof. */
  suggested: boolean;
}

/** The columns a row key can be made of, suggestions first, in the table's order otherwise. */
export function keyChoices(columns: readonly ViewColumn[], rows: LoadedRows, declared: ReadonlySet<string>): KeyChoice[] {
  const sample: number[] = [];
  for (const row of rows.loadedRows()) {
    if (sample.length >= SAMPLE) break;
    sample.push(row);
  }
  const repeats = (c: ViewColumn) => {
    const values = sample.map(row => rows.peek(row, c.index)).filter(cell => cell !== undefined).map(keyText);
    return values.includes(null) || new Set(values).size < values.length;
  };
  const choices = columns.filter(canBeKey).map(column => ({ column, suggested: (declared.has(column.id) || KEY_NAME.test(column.id)) && !repeats(column) }));
  return [...choices.filter(c => c.suggested), ...choices.filter(c => !c.suggested)];
}
