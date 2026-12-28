import { useId, useRef, useState } from "react";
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
  databaseId?: string;
  datasetId?: string;
  queryId?: string;
  sql?: string;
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
  onAsking,
  words,
  tabs,
  initial,
  folderId,
}: {
  ws: string;
  onOpenChange: (open: boolean) => void;
  onCreated: (id: string) => void;
  onPicked?: OnPicked;
  onAsking: (asking: boolean) => void;
  words: PickWords;
  tabs: readonly { key: string; name: string }[];
  initial?: OpenSourceInitial;
  /** The sheet folder the new workbook is created in, when the dialog was opened from a folder. */
  folderId?: string | null;
}) {
  const nameErrorId = useId();
  const [type, setType] = useState<SourceType>(initial?.type ?? "table");
  const [databaseId, setDatabaseId] = useState(initial?.databaseId ?? "");
  const [catalog, setCatalog] = useState(initial?.catalog ?? "");
  const [schema, setSchema] = useState(initial?.schema ?? "");
  const [table, setTable] = useState(initial?.table ?? "");
  const [datasetId, setDatasetId] = useState(initial?.datasetId ?? "");
  const [queryId, setQueryId] = useState(initial?.queryId ?? "");
  const [sql, setSql] = useState(initial?.sql ?? "");
  const [typedName, setTypedName] = useState<string | null>(null);
  const [forbidden, setForbidden] = useState<string | null>(null);
  const [refused, setRefused] = useState<string | null>(null);
  /** Said before a change that loses something; the same form sent again makes it. */
  const [warning, setWarning] = useState<{ asked: string; text: string; again: string } | null>(null);
  const [asking, setAsking] = useState(false);
  // Read by the second of two quick clicks, before React has drawn the first.
  const asked = useRef(false);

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
  const nameError = onPicked && typedName !== null && typedName.trim() !== "" ? validateTabName(typedName, tabs, null, words.noun) : null;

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

  // Something that is there already keeps its name.
  const named = !onPicked || words.nameLabel !== null;
  const ready = source !== null && (!named || (name.trim() !== "" && nameError === null));
  const warned = warning !== null && warning.asked === JSON.stringify(source) ? warning : null;

  async function submit() {
    if (source === null || !ready) return;
    setForbidden(null);
    if (onPicked) {
      if (asked.current) return;
      const answer = onPicked(source, name.trim());
      // A new data tab: the workbook's own save checks the source, so there is nothing to wait for.
      if (answer === undefined) return onOpenChange(false);
      asked.current = true;
      onAsking(true);
      setAsking(true);
      setRefused(null);
      setWarning(null);
      const refusal = await answer;
      asked.current = false;
      onAsking(false);
      setAsking(false);
      if (refusal === null) onOpenChange(false);
      else if (refusal.forbidden !== null) setForbidden(refusal.forbidden);
      else if (refusal.again !== undefined) setWarning({ asked: JSON.stringify(source), text: refusal.text, again: refusal.again });
      else setRefused(refusal.text);
      return;
    }
    try {
      const w = await create.mutateAsync({ name: name.trim(), source, folder_id: folderId ?? null });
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
          <Tabs value={type} onValueChange={(v) => { setType(v as SourceType); setForbidden(null); setRefused(null); }}>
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

          {named && <label className={FIELD}>
            {onPicked ? words.nameLabel : "Workbook name"}
            <Input
              value={shownName}
              placeholder={fallback || undefined}
              aria-invalid={onPicked ? nameError !== null : undefined}
              aria-describedby={nameError !== null ? nameErrorId : undefined}
              onChange={(e) => setTypedName(e.target.value)}
            />
          </label>}
          {nameError !== null && (
            <p id={nameErrorId} role="alert" className="-mt-2 text-xs text-destructive">
              {nameError}
            </p>
          )}

          {forbidden && <SourceForbidden ws={ws} object={forbidden} />}
          {warned !== null && (
            <p role="alert" className="text-sm">
              {warned.text}
            </p>
          )}
          {refused !== null && (
            <p role="alert" className="text-sm text-destructive">
              {refused}
            </p>
          )}

          <div className="flex justify-end gap-2">
            <Button type="button" variant="outline" disabled={asking} onClick={() => onOpenChange(false)}>Cancel</Button>
            <Button type="submit" disabled={!ready || create.isPending || asking}>
              {onPicked ? (asking ? words.submitting : (warned?.again ?? words.submit)) : create.isPending ? "Creating…" : "Create"}
            </Button>
          </div>
        </form>
  );
}

/**
 * What a pick was answered: nothing to wait for, or a promise of the refusal (null: done). The dialog stays open, as filled in, until then
 * and after a refusal. `again`: not a refusal but a warning; the button says this, and the same source sent again is meant.
 */
export type OnPicked = (source: TabSource, name: string) => void | Promise<{ text: string; forbidden: string | null; again?: string } | null>;

/** The dialog's words for what it adds to an open workbook. */
export interface PickWords {
  title: string;
  description: string;
  noun: "tab" | "table";
  /** Null: what the source is picked for has a name already, so none is asked. */
  nameLabel: string | null;
  submit: string;
  submitting: string;
}

const NEW_TAB: PickWords = { title: "New data tab", description: "Choose the data the new tab shows. It stays read-only and follows its source.", noun: "tab", nameLabel: "Tab name", submit: "Add tab", submitting: "Adding…" };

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
  onCloseAutoFocus,
  words = NEW_TAB,
  tabs = [],
  initial,
  folderId,
}: {
  ws: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (id: string) => void;
  /** Given: the dialog picks a source for a new data tab of an open workbook (S2 + menu) instead of creating a workbook. */
  onPicked?: OnPicked;
  words?: PickWords;
  /** Where the focus goes after closing; prevented when the caller sends it elsewhere itself. */
  onCloseAutoFocus?: (event: Event) => void;
  /** The open workbook's tabs (and tables), whose names a new one must not repeat (with `onPicked`). */
  tabs?: readonly { key: string; name: string }[];
  initial?: OpenSourceInitial;
  /** The sheet folder the new workbook is created in, when the dialog was opened from a folder. */
  folderId?: string | null;
}) {
  // While the server is asked, Escape and a press outside do not close: a refusal would be lost, and the form with it.
  const [asking, setAsking] = useState(false);
  return (
    <Dialog open={open} onOpenChange={next => (next || !asking) && onOpenChange(next)}>
      <DialogContent className="sm:max-w-lg" onCloseAutoFocus={onCloseAutoFocus}>
        <DialogHeader>
          <DialogTitle>{onPicked ? words.title : "New workbook"}</DialogTitle>
          <DialogDescription>
            {onPicked ? words.description : "Choose the data the first tab shows. It stays read-only and follows its source."}
          </DialogDescription>
        </DialogHeader>
        <SourceForm ws={ws} onOpenChange={onOpenChange} onCreated={onCreated} onPicked={onPicked} onAsking={setAsking} words={words} tabs={tabs} initial={initial} folderId={folderId} />
      </DialogContent>
    </Dialog>
  );
}
