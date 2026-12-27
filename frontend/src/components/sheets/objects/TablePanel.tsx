import { useId, useState, type ReactNode } from "react";
import type { CondRule, SheetColumnMeta, TabSource } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { ColumnsPanel, FilterChips } from "../ColumnsPanel";
import { OpenSourceDialog, type OpenSourceInitial, type PickWords } from "../dialogs/OpenSourceDialog";
import { columnTitle, removeFilter, viewColumns } from "../doc/docOps";
import { editTable, tableTab, type TableObject as TableObjectDoc } from "../doc/objects";
import { useLiveTable, type LiveTables } from "./liveTables";
import { sourceLabel } from "./TableCaption";
import { useChangeSource } from "./sourceChange";
import { tableActions } from "./tableActions";

export interface TablePanelProps {
  ws: string;
  table: TableObjectDoc;
  /** The columns the source has for this viewer; null until they are known. */
  meta: readonly SheetColumnMeta[] | null;
  /** Its conditional formatting rules: they name columns of the source too. */
  rules?: readonly CondRule[];
  canWrite: boolean;
  /** One change, made on the newest table; a refusal is said by the screen. */
  onChange: (fn: (table: TableObjectDoc) => TableObjectDoc) => void;
  /** Answers why the name was refused, or null. */
  onRename: (name: string) => Promise<string | null>;
  onChangeSource: (source: TabSource) => Promise<{ text: string; forbidden: string | null } | null>;
  /** The workbook's refresh, or nothing where the server has none. */
  refresh: ReactNode;
}

const SOURCE_WORDS: PickWords = {
  title: "Change the table's source",
  description: "The table keeps its place, its columns' settings and its filters. Formulas and pivots that name a column the new source lacks show an error.",
  noun: "table",
  nameLabel: null,
  submit: "Change source",
  submitting: "Changing…",
};

const initialOf = (source: TabSource): OpenSourceInitial =>
  source.type === "table"
    ? { type: "table", databaseId: source.database_id, catalog: source.catalog, schema: source.schema, table: source.table }
    : source.type === "dataset"
      ? { type: "dataset", datasetId: source.dataset_id }
      : source.type === "saved_query"
        ? { type: "saved_query", queryId: source.query_id }
        : { type: "sql", databaseId: source.database_id, sql: source.sql };

function Section({ title, children }: { title: string; children: ReactNode }) {
  const id = useId();
  return (
    <section aria-labelledby={id} className="grid gap-2 border-b px-3 py-3 last:border-b-0">
      <h3 id={id} className="text-sm font-semibold">
        {title}
      </h3>
      {children}
    </section>
  );
}

function NameForm({ name, onRename }: { name: string; onRename: TablePanelProps["onRename"] }) {
  const id = useId();
  // Null follows the document's name, also when someone else changes it.
  const [draft, setDraft] = useState<string | null>(null);
  const [refused, setRefused] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);
  const next = (draft ?? name).trim();
  const submit = async () => {
    if (asking || next === name) return;
    setAsking(true);
    const why = await onRename(next);
    setAsking(false);
    setRefused(why);
    if (why === null) setDraft(null);
  };
  return (
    <form
      className="grid gap-1.5"
      onSubmit={event => {
        event.preventDefault();
        void submit();
      }}
    >
      <Label htmlFor={id} className="sr-only">
        Name
      </Label>
      <div className="flex gap-2">
        <Input
          id={id}
          value={draft ?? name}
          autoComplete="off"
          spellCheck={false}
          aria-invalid={refused !== null ? true : undefined}
          aria-describedby={refused !== null ? `${id}-error` : undefined}
          onChange={event => {
            setDraft(event.target.value);
            setRefused(null);
          }}
          className="h-8 min-w-0 flex-1"
        />
        <Button type="submit" size="sm" variant="outline" disabled={asking || next === name}>
          {asking ? "Renaming…" : "Rename"}
        </Button>
      </div>
      {refused !== null && (
        <p id={`${id}-error`} role="alert" className="text-sm text-destructive">
          {refused}
        </p>
      )}
    </form>
  );
}

/** The side pane of one connected table: its name and source, its columns and filters, and the workbook's refresh. Read-only for a viewer. */
export function TablePanel({ ws, table, meta, rules, canWrite, onChange, onRename, onChangeSource, refresh }: TablePanelProps) {
  const [openColumn, setOpenColumn] = useState<string | null>(null);
  const [picking, setPicking] = useState(false);
  const known = meta ?? [];
  const columns = viewColumns(tableTab(table), known);
  const titles = new Map(columns.map(c => [c.id, columnTitle(c)]));
  const filters = table.filters ?? [];
  const onPicked = useChangeSource({ ws, table, meta: known, rules, send: onChangeSource });
  return (
    <div data-name="table-panel">
      {!canWrite && <p className="border-b px-3 py-2 text-xs text-muted-foreground">View only: you can read this table&apos;s settings but not change them.</p>}
      <Section title={table.name}>
        {canWrite && <NameForm name={table.name} onRename={onRename} />}
      </Section>
      <Section title="Source">
        <p className="text-sm break-words">{sourceLabel(table.source)}</p>
        {canWrite && (
          <Button type="button" size="sm" variant="outline" className="justify-self-start" onClick={() => setPicking(true)}>
            Change source…
          </Button>
        )}
      </Section>
      <Section title="Columns">
        {meta === null ? (
          <p className="text-sm text-muted-foreground">The columns show once the table has been read.</p>
        ) : (
          <div className="-mx-3 -mb-3 border-t">
            <ColumnsPanel columns={columns} sort={table.sort?.[0]} actions={tableActions({ meta: known, table, change: onChange })} canWrite={canWrite} openId={openColumn} onOpenChange={setOpenColumn} />
          </div>
        )}
      </Section>
      <Section title="Filters">
        {filters.length === 0 ? (
          <p className="text-sm text-muted-foreground">{canWrite ? "No filters. Open a column above to add one." : "No filters."}</p>
        ) : (
          <FilterChips filters={filters} titles={titles} canWrite={canWrite} onRemove={column => onChange(t => editTable(t, tab => removeFilter(tab, column)))} />
        )}
      </Section>
      {refresh !== null && <Section title="Refresh">{refresh}</Section>}
      {picking && (
        <OpenSourceDialog ws={ws} open onOpenChange={setPicking} onCreated={() => undefined} words={SOURCE_WORDS} initial={initialOf(table.source)} onPicked={onPicked} />
      )}
    </div>
  );
}

/** The pane of a table on screen: its columns come from what the table itself has read, unless given. */
export function TablePane({ live, meta, ...rest }: Omit<TablePanelProps, "meta" | "rules"> & { live: LiveTables; meta?: TablePanelProps["meta"] }) {
  const read = useLiveTable(live, rest.table.id);
  return <TablePanel {...rest} rules={read?.rules} meta={meta === undefined ? (read?.meta ?? null) : meta} />;
}
