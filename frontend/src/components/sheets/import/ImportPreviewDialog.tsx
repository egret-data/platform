import { Loader2 } from "lucide-react";
import { useId, useState, type ReactNode } from "react";
import type { Cell, ImportColumnType, ImportDateOrder, ImportDecimalSep, ImportPreview, SheetTab } from "@/api/generated/model";
import { defaultTabName, validateTabName } from "@/components/sheets/doc/docOps";
import { columnLetter } from "@/components/sheets/grid/theme/sheetTheme";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { cn } from "@/lib/utils";
import { ColumnTypeSelect } from "./ColumnTypeSelect";
import { importNotices, keptText } from "./importNotices";
import type { ImportFlow } from "./useImport";

const DATE_ORDERS: { value: ImportDateOrder; label: string }[] = [
  { value: "dmy", label: "Day/Month/Year" },
  { value: "mdy", label: "Month/Day/Year" },
  { value: "ymd", label: "Year/Month/Day" },
];
const DECIMALS: { value: ImportDecimalSep; label: string }[] = [
  { value: ".", label: "Point (1,234.5)" },
  { value: ",", label: "Comma (1.234,5)" },
];
/** Encodings the server reads (spec §5.2: BOM, UTF-8, then the Vietnamese and Western Windows code pages). */
const ENCODINGS: { value: string; label: string }[] = [
  { value: "UTF-8", label: "UTF-8" },
  { value: "UTF-16LE", label: "UTF-16 LE" },
  { value: "UTF-16BE", label: "UTF-16 BE" },
  { value: "windows-1258", label: "Windows-1258 (Vietnamese)" },
  { value: "windows-1252", label: "Windows-1252 (Western)" },
];
const DELIMITERS: { value: string; label: string }[] = [
  { value: ",", label: "Comma ," },
  { value: ";", label: "Semicolon ;" },
  { value: "\t", label: "Tab" },
  { value: "|", label: "Pipe |" },
];

const count = (n: number) => n.toLocaleString("en-US");

function cellText(cell: Cell | undefined): string {
  if (cell === undefined || cell.t === "null") return "";
  if (cell.t === "b") return cell.v ? "TRUE" : "FALSE";
  return cell.v;
}

/** Whether a previewed cell holds a value of `type`; a blank fits every type. */
function fits(cell: Cell | undefined, type: ImportColumnType): boolean {
  if (cell === undefined || cell.t === "null" || type === "text") return true;
  switch (type) {
    case "number":
    case "percent":
      return cell.t === "n";
    case "date":
      return cell.t === "d";
    case "datetime":
      return cell.t === "ts" || cell.t === "d";
    case "boolean":
      return cell.t === "b";
  }
}

function fileBase(fileName: string): string {
  const dot = fileName.lastIndexOf(".");
  return dot > 0 ? fileName.slice(0, dot) : fileName;
}

/** Which column an edited type belongs to: the same index under the same name (a re-read may shift or rename columns). */
const columnId = (c: { index: number; name: string }) => `${c.index}\u0000${c.name}`;

/**
 * The import preview (S4 F4): uploading, then the file's columns with their detected types for the person to confirm,
 * and Import, which stores the file as a new sheet tab (the flow hands it over once the server stored it).
 */
export function ImportPreviewDialog({ flow, tabs }: { flow: ImportFlow; tabs: readonly Pick<SheetTab, "key" | "name">[] }) {
  const { state } = flow;
  const open = state.phase !== "idle";
  return (
    <Dialog open={open} onOpenChange={next => !next && flow.cancel()}>
      {open && (
        <DialogContent showCloseButton={false} className="max-w-5xl" bodyClassName="gap-3">
          <DialogHeader>
            <DialogTitle>Import {state.fileName}</DialogTitle>
            <DialogDescription>Check each column&apos;s type, then import the file as a new sheet tab.</DialogDescription>
          </DialogHeader>
          {state.phase === "uploading" && (
            <>
              <p role="status" className="flex items-center gap-2 text-sm">
                <Loader2 aria-hidden className="h-4 w-4 animate-spin" />
                Uploading {state.fileName}…
              </p>
              <DialogFooter>
                <Button type="button" variant="outline" onClick={flow.cancel}>
                  Cancel
                </Button>
              </DialogFooter>
            </>
          )}
          {state.phase === "failed" && (
            <>
              <p role="alert" className="text-sm text-destructive">
                {state.error}
              </p>
              <DialogFooter>
                <Button type="button" variant="outline" onClick={flow.cancel}>
                  Close
                </Button>
              </DialogFooter>
            </>
          )}
          {state.phase === "preview" && (
            <PreviewForm
              // One form per upload: a re-read for another sheet, encoding or delimiter keeps what the person edited.
              key={state.preview.id}
              flow={flow}
              fileName={state.fileName}
              preview={state.preview}
              busy={state.busy}
              error={state.error}
              tabs={tabs}
            />
          )}
        </DialogContent>
      )}
    </Dialog>
  );
}

function PreviewForm({
  flow,
  fileName,
  preview,
  busy,
  error,
  tabs,
}: {
  flow: ImportFlow;
  fileName: string;
  preview: ImportPreview;
  busy: "refetch" | "commit" | null;
  error: string | null;
  tabs: readonly Pick<SheetTab, "key" | "name">[];
}) {
  const ids = useId();
  // What the person set; until they do, each choice follows the preview (which a re-read replaces).
  const [headerSet, setHeader] = useState<boolean | null>(null);
  const [types, setTypes] = useState<Record<string, ImportColumnType>>({});
  const [dateOrderSet, setDateOrder] = useState<ImportDateOrder | null>(null);
  const [decimalSet, setDecimal] = useState<ImportDecimalSep | null>(null);
  const [keepFormats, setKeepFormats] = useState(true);
  const [tabNameSet, setTabName] = useState<string | null>(null);
  const header = headerSet ?? preview.header;
  const dateOrder = dateOrderSet ?? preview.date_order;
  const decimal = decimalSet ?? preview.decimal_sep;
  const tabName = tabNameSet ?? defaultTabName(preview.sheet ?? fileBase(fileName), tabs);
  const csv = preview.format !== "xlsx";
  const tooMany = preview.warnings.find(w => w.code === "too_many_cells") ?? null;
  const notices = importNotices(preview, keepFormats);
  const kept = csv || !keepFormats ? null : keptText(preview.formats);
  const nameError = validateTabName(tabName, tabs, null);
  const typeOf = (c: { index: number; name: string; detected: ImportColumnType }) => types[columnId(c)] ?? c.detected;
  const nameOf = (index: number, name: string) => (header && name.trim() !== "" ? name : columnLetter(index));
  const disabled = busy !== null;
  const encodings = preview.encoding !== null && !ENCODINGS.some(e => e.value === preview.encoding) ? [{ value: preview.encoding, label: preview.encoding }, ...ENCODINGS] : ENCODINGS;

  const submit = () =>
    flow.commit({
      sheet: preview.sheet,
      header,
      columns: preview.columns.map(c => ({ index: c.index, type: typeOf(c), name: nameOf(c.index, c.name) })),
      date_order: dateOrder,
      decimal_sep: decimal,
      tab_name: tabName.trim(),
      ...(csv ? {} : { keep_formats: keepFormats }),
    });

  return (
    <>
      <div className="flex flex-wrap items-end gap-4">
        {!csv && preview.sheets.length > 0 && (
          <Field label="Worksheet">
            <Select value={preview.sheet ?? undefined} disabled={disabled} onValueChange={sheet => flow.refetch({ sheet })}>
              <SelectTrigger size="sm" aria-label="Worksheet" className="w-44">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {preview.sheets.map(s => (
                  <SelectItem key={s.name} value={s.name}>
                    {s.hidden ? `${s.name} (hidden)` : s.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
        )}
        {csv && (
          <>
            <Field label="Encoding">
              <Select value={preview.encoding ?? undefined} disabled={disabled} onValueChange={encoding => flow.refetch({ encoding, delimiter: preview.delimiter ?? undefined })}>
                <SelectTrigger size="sm" aria-label="Encoding" className="w-52">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {encodings.map(e => (
                    <SelectItem key={e.value} value={e.value}>
                      {e.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
            <Field label="Delimiter">
              <Select value={preview.delimiter ?? undefined} disabled={disabled} onValueChange={delimiter => flow.refetch({ encoding: preview.encoding ?? undefined, delimiter })}>
                <SelectTrigger size="sm" aria-label="Delimiter" className="w-36">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {DELIMITERS.map(d => (
                    <SelectItem key={d.value} value={d.value}>
                      {d.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
          </>
        )}
        <Field label="Date order">
          <Select value={dateOrder} disabled={disabled} onValueChange={v => setDateOrder(v as ImportDateOrder)}>
            <SelectTrigger size="sm" aria-label="Date order" className="w-40">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {DATE_ORDERS.map(d => (
                <SelectItem key={d.value} value={d.value}>
                  {d.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <Field label="Decimal separator">
          <Select value={decimal} disabled={disabled} onValueChange={v => setDecimal(v as ImportDecimalSep)}>
            <SelectTrigger size="sm" aria-label="Decimal separator" className="w-40">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {DECIMALS.map(d => (
                <SelectItem key={d.value} value={d.value}>
                  {d.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <div className="flex h-8 items-center gap-2">
          <Switch id={`${ids}-header`} aria-label="First row is column names" checked={header} disabled={disabled} onCheckedChange={setHeader} />
          <Label htmlFor={`${ids}-header`} className="text-sm font-normal">
            First row is column names
          </Label>
        </div>
      </div>
      {!csv && (
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <Switch id={`${ids}-formats`} aria-label="Keep formatting" checked={keepFormats} disabled={disabled} onCheckedChange={setKeepFormats} />
          <Label htmlFor={`${ids}-formats`} className="shrink-0 text-sm font-normal">
            Keep formatting
          </Label>
          <p className="text-xs text-muted-foreground">{keepFormats ? kept : "Values only: no fonts, colours, number formats, merged cells or column widths."}</p>
        </div>
      )}
      {!header && <p className="text-xs text-muted-foreground">The first row is imported as data.</p>}

      <section aria-label="Preview" aria-busy={busy === "refetch"} className="max-h-80 overflow-x-auto overflow-y-auto rounded-md border">
        <table className="text-xs">
          <thead className="sticky top-0 bg-muted">
            <tr>
              {preview.columns.map(c => {
                const type = typeOf(c);
                const name = nameOf(c.index, c.name);
                return (
                  <th key={c.index} scope="col" className="min-w-32 space-y-1 border-b px-2 py-1.5 text-left align-top font-medium">
                    <div className="truncate" title={name}>
                      {name}
                    </div>
                    <ColumnTypeSelect column={name} detected={c.detected} value={type} disabled={disabled} onChange={t => setTypes(m => ({ ...m, [columnId(c)]: t }))} />
                    {type === c.detected && c.mismatches > 0 && (
                      <div className="font-normal text-destructive">{c.mismatches === 1 ? "1 cell does not fit" : `${count(c.mismatches)} cells do not fit`}</div>
                    )}
                    {type !== c.detected && <div className="font-normal text-muted-foreground">Cells that do not fit import as text</div>}
                  </th>
                );
              })}
            </tr>
          </thead>
          <tbody>
            {preview.rows.map((row, r) => (
              <tr key={r} className="border-b last:border-b-0">
                {preview.columns.map(c => {
                  const cell = row[c.index];
                  const bad = typeOf(c) === c.detected && !fits(cell, c.detected);
                  return (
                    <td key={c.index} className="max-w-60 truncate px-2 py-1">
                      <span data-mismatch={bad ? "true" : undefined} className={cn(bad && "text-destructive")}>
                        {cellText(cell)}
                      </span>
                    </td>
                  );
                })}
              </tr>
            ))}
          </tbody>
        </table>
      </section>

      <p className="text-xs text-muted-foreground">
        {count(preview.total_rows)} rows · {count(preview.cells)} filled cells
      </p>
      {notices.length > 0 && (
        <ul aria-label="What the import changes" className="list-disc space-y-0.5 pl-5 text-xs text-muted-foreground">
          {notices.map((text, i) => (
            <li key={i}>{text}</li>
          ))}
        </ul>
      )}
      {tooMany !== null && (
        <p role="alert" className="text-sm text-destructive">
          {tooMany.message}
        </p>
      )}
      {error !== null && (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      )}

      <div className="flex flex-wrap items-end justify-between gap-3">
        <div className="space-y-1">
          <Label htmlFor={`${ids}-tab`} className="text-xs">
            Tab name
          </Label>
          <Input
            id={`${ids}-tab`}
            value={tabName}
            disabled={disabled}
            aria-invalid={nameError !== null}
            aria-describedby={nameError !== null ? `${ids}-tab-error` : undefined}
            onChange={event => setTabName(event.target.value)}
            className="h-8 w-60"
          />
          {nameError !== null && (
            <p id={`${ids}-tab-error`} className="text-xs text-destructive">
              {nameError}
            </p>
          )}
        </div>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={flow.cancel}>
            Cancel
          </Button>
          <Button type="button" disabled={disabled || tooMany !== null || nameError !== null} onClick={() => void submit()}>
            {busy === "commit" && <Loader2 aria-hidden className="h-4 w-4 animate-spin" />}
            Import
          </Button>
        </DialogFooter>
      </div>
    </>
  );
}

function Field({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="space-y-1">
      <span className="block text-xs text-muted-foreground">{label}</span>
      {children}
    </div>
  );
}
