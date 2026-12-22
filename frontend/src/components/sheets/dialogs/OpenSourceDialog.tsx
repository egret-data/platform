import { useId, useState } from "react";
import { toast } from "sonner";

import { useDatabases } from "@/api/databases";
import { useDatasets } from "@/api/datasets";
import type { TabSource } from "@/api/generated/model";
import { sourceForbiddenObject, useWorkbookMutations } from "@/api/sheets";
import { useSavedQueries } from "@/api/sqllab";
import { defaultTabName, validateTabName } from "@/components/sheets/doc/docOps";
import { SourceForbidden } from "@/components/sheets/SourceForbidden";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { errorText } from "@/lib/errorText";

export type SourceType = TabSource["type"];

/** What the dialog opens with: a source type and, for a table, the three-part name a catalog page knows. */
export interface OpenSourceInitial {
  type?: SourceType;
  catalog?: string;
  schema?: string;
  table?: string;
}

const SOURCE_TABS: { type: SourceType; label: string }[] = [
  { type: "table", label: "Table" },
  { type: "dataset", label: "Dataset" },
  { type: "saved_query", label: "Saved query" },
  { type: "sql", label: "SQL" },
];

const FIELD = "flex flex-col gap-1 text-xs text-muted-foreground";

/** One labelled picker: the label names the combobox, an empty value shows the placeholder. */
function Picker({ label, placeholder, value, onChange, options }: {
  label: string; placeholder: string; value: string; onChange: (v: string) => void; options: { id: string; name: string }[];
}) {
  return (
    <div className={FIELD}>
      <span aria-hidden>{label}</span>
      <Select value={value || undefined} onValueChange={onChange}>
        <SelectTrigger aria-label={label} className="w-full"><SelectValue placeholder={placeholder} /></SelectTrigger>
        <SelectContent>
          {options.length === 0
            ? <div className="px-2 py-1.5 text-sm text-muted-foreground">Nothing to choose from.</div>
            : options.map((o) => <SelectItem key={o.id} value={o.id}>{o.name}</SelectItem>)}
        </SelectContent>
      </Select>
    </div>
  );
}

function SourceForm({
  ws,
  onOpenChange,
  onCreated,
  onPicked,
  tabs,
  initial,
}: {
  ws: string;
  onOpenChange: (open: boolean) => void;
  onCreated: (id: string) => void;
  onPicked?: (source: TabSource, name: string) => void;
  tabs: readonly { key: string; name: string }[];
  initial?: OpenSourceInitial;
}) {
  const nameErrorId = useId();
  const [type, setType] = useState<SourceType>(initial?.type ?? "table");
  const [databaseId, setDatabaseId] = useState("");
  const [catalog, setCatalog] = useState(initial?.catalog ?? "");
  const [schema, setSchema] = useState(initial?.schema ?? "");
  const [table, setTable] = useState(initial?.table ?? "");
  const [datasetId, setDatasetId] = useState("");
  const [queryId, setQueryId] = useState("");
  const [sql, setSql] = useState("");
  const [typedName, setTypedName] = useState<string | null>(null);
  const [forbidden, setForbidden] = useState<string | null>(null);

  // Mounted only while the dialog is open (Radix unmounts the content), so a closed one costs no request and a reopened one starts clean.
  const databases = useDatabases(ws);
  const datasets = useDatasets(ws);
  const queries = useSavedQueries(ws);
  const { create } = useWorkbookMutations(ws);

  const dbList = databases.data ?? [];
  const datasetName = datasets.data?.find((d) => d.id === datasetId)?.name;
  const queryName = queries.data?.find((q) => q.id === queryId)?.name;
  const suggested =
    type === "table" ? table.trim() : type === "dataset" ? (datasetName ?? "") : type === "saved_query" ? (queryName ?? "") : "";
  // A new tab's name follows spec §4.1: a suggestion the user did not type is made valid and unique here, a typed one
  // is checked as a rename is.
  const fallback = type === "sql" ? (onPicked ? defaultTabName("SQL query", tabs) : "SQL query") : "";
  const shownName = typedName ?? (onPicked && suggested !== "" ? defaultTabName(suggested, tabs) : suggested);
  // A SQL statement has no name of its own, so an empty field falls back to the placeholder.
  const name = shownName || fallback;
  const nameError = onPicked && typedName !== null && typedName.trim() !== "" ? validateTabName(typedName, tabs, null) : null;

  const source: TabSource | null =
    type === "table"
      ? databaseId && catalog.trim() && schema.trim() && table.trim()
        ? { type: "table", database_id: databaseId, catalog: catalog.trim(), schema: schema.trim(), table: table.trim() }
        : null
      : type === "dataset"
        ? datasetId ? { type: "dataset", dataset_id: datasetId } : null
        : type === "saved_query"
          ? queryId ? { type: "saved_query", query_id: queryId } : null
          : databaseId && sql.trim() ? { type: "sql", database_id: databaseId, sql: sql.trim() } : null;

  async function submit() {
    if (!source || !name.trim() || nameError !== null) return;
    setForbidden(null);
    if (onPicked) {
      // A new data tab: the workbook's own save checks the source, so nothing is created here.
      onOpenChange(false);
      onPicked(source, name.trim());
      return;
    }
    try {
      const w = await create.mutateAsync({ name: name.trim(), source });
      onOpenChange(false);
      onCreated(w.id);
    } catch (e) {
      const object = sourceForbiddenObject(e);
      if (object) setForbidden(object);
      else toast.error(errorText(e));
    }
  }

  const databasePicker = <Picker label="Database" placeholder="Choose a database…" value={databaseId} onChange={setDatabaseId} options={dbList} />;

  return (
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => { e.preventDefault(); void submit(); }}
        >
          <Tabs value={type} onValueChange={(v) => { setType(v as SourceType); setForbidden(null); }}>
            <TabsList aria-label="Source type">
              {SOURCE_TABS.map((t) => <TabsTrigger key={t.type} value={t.type}>{t.label}</TabsTrigger>)}
            </TabsList>
          </Tabs>

          {type === "table" && (
            <div className="flex flex-col gap-3">
              {databasePicker}
              <div className="grid gap-3 sm:grid-cols-3">
                <label className={FIELD}>Catalog<Input value={catalog} onChange={(e) => setCatalog(e.target.value)} /></label>
                <label className={FIELD}>Schema<Input value={schema} onChange={(e) => setSchema(e.target.value)} /></label>
                <label className={FIELD}>Table<Input value={table} onChange={(e) => setTable(e.target.value)} /></label>
              </div>
            </div>
          )}
          {type === "dataset" && (
            <Picker label="Dataset" placeholder="Choose a dataset…" value={datasetId} onChange={setDatasetId} options={datasets.data ?? []} />
          )}
          {type === "saved_query" && (
            <Picker label="Saved query" placeholder="Choose a saved query…" value={queryId} onChange={setQueryId} options={queries.data ?? []} />
          )}
          {type === "sql" && (
            <div className="flex flex-col gap-3">
              {databasePicker}
              <label className={FIELD}>
                SQL
                <textarea
                  className="h-28 w-full resize-none rounded-md border border-input bg-transparent px-3 py-2 font-mono text-sm text-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset dark:bg-input/30"
                  spellCheck={false}
                  value={sql}
                  onChange={(e) => setSql(e.target.value)}
                />
              </label>
            </div>
          )}

          <label className={FIELD}>
            {onPicked ? "Tab name" : "Workbook name"}
            <Input
              value={shownName}
              placeholder={fallback || undefined}
              aria-invalid={onPicked ? nameError !== null : undefined}
              aria-describedby={nameError !== null ? nameErrorId : undefined}
              onChange={(e) => setTypedName(e.target.value)}
            />
          </label>
          {nameError !== null && (
            <p id={nameErrorId} role="alert" className="-mt-2 text-xs text-destructive">
              {nameError}
            </p>
          )}

          {forbidden && <SourceForbidden ws={ws} object={forbidden} />}

          <div className="flex justify-end gap-2">
            <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>Cancel</Button>
            <Button type="submit" disabled={!source || !name.trim() || nameError !== null || create.isPending}>
              {onPicked ? "Add tab" : create.isPending ? "Creating…" : "Create"}
            </Button>
          </div>
        </form>
  );
}

/**
 * "New workbook" (spec §7): pick what the first data tab reads — a catalog table, a dataset, a saved
 * query or a SQL statement — name the workbook, and create it. The name follows the source until the
 * person types their own. A `403 source_forbidden` stays in the dialog as words with the Access
 * requests link, because closing on it would hide the one thing they can act on.
 */
export function OpenSourceDialog({
  ws,
  open,
  onOpenChange,
  onCreated,
  onPicked,
  tabs = [],
  initial,
}: {
  ws: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (id: string) => void;
  /** Given: the dialog picks a source for a new data tab of an open workbook (S2 + menu) instead of creating a workbook. */
  onPicked?: (source: TabSource, name: string) => void;
  /** The open workbook's tabs, which a new data tab's name must not repeat (with `onPicked`). */
  tabs?: readonly { key: string; name: string }[];
  initial?: OpenSourceInitial;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{onPicked ? "New data tab" : "New workbook"}</DialogTitle>
          <DialogDescription>
            {onPicked ? "Choose the data the new tab shows." : "Choose the data the first tab shows."} It stays read-only and follows its source.
          </DialogDescription>
        </DialogHeader>
        <SourceForm ws={ws} onOpenChange={onOpenChange} onCreated={onCreated} onPicked={onPicked} tabs={tabs} initial={initial} />
      </DialogContent>
    </Dialog>
  );
}
