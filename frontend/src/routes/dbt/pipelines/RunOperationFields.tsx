import { useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import type { DbtPipelineIssue } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { issueText } from "./editorModel";
import { MAX_ARGS, MSG, argsFromRows, argsProblem, macroProblem, rowProblem, rowsFromArgs, type ArgKind, type ArgRow } from "./runOperationModel";

export interface RunOperationFieldsProps {
  params: Record<string, unknown>;
  locked: boolean;
  issues: DbtPipelineIssue[];
  /** `run_operations` of egret.yml, or null when the policy could not be read (then no warning). */
  allowedMacros: string[] | null;
  onParams: (next: Record<string, unknown>) => void;
}

const str = (v: unknown) => (typeof v === "string" ? v : "");
const KIND_LABEL: Record<Exclude<ArgKind, "raw">, string> = { string: "Text", integer: "Integer", boolean: "Boolean", list: "List" };

/** Value of a row after its type changes: keep what still makes sense. */
function convert(r: ArgRow, kind: ArgKind): ArgRow {
  const one = r.value.split("\n").join(",");
  if (kind === "boolean") return { ...r, kind, value: r.value === "true" ? "true" : "false" };
  if (kind === "integer") return { ...r, kind, value: /^-?\d+$/.test(r.value) ? r.value : "" };
  if (kind === "list") return { ...r, kind };
  return { ...r, kind, value: kind === "string" ? one : r.value };
}

/** The `dbt.run_operation` step's params: the macro and its args as typed rows. No nested objects. */
export function RunOperationFields({ params: p, locked, issues, allowedMacros, onParams }: RunOperationFieldsProps) {
  const macro = str(p.macro);
  const parsed = rowsFromArgs(p.args);
  const [rows, setRows] = useState<ArgRow[]>(parsed.rows);

  // Args changed from outside (the Code tab, another step): draw them again.
  const incoming = JSON.stringify(p.args ?? {});
  const [seen, setSeen] = useState(incoming);
  if (seen !== incoming) {
    setSeen(incoming);
    if (!parsed.problem && JSON.stringify(argsFromRows(rows)) !== incoming) setRows(parsed.rows);
  }

  const commitRows = (next: ArgRow[]) => {
    setRows(next);
    const built = argsFromRows(next);
    const out = { ...p };
    if (Object.keys(built).length === 0) delete out.args;
    else out.args = built;
    onParams(out);
  };
  const setMacro = (v: string) => {
    const out = { ...p };
    if (v === "") delete out.macro;
    else out.macro = v;
    onParams(out);
  };
  const patch = (i: number, next: Partial<ArgRow>) => commitRows(rows.map((r, j) => (j === i ? { ...r, ...next } : r)));

  const serverAt = (key: string) => issues.filter((i) => i.path.endsWith(`.params.${key}`) || i.path.includes(`.params.${key}.`) || i.path.includes(`.params.${key}[`)).map(issueText);
  const unique = (xs: (string | null)[]) => [...new Set(xs.filter((x): x is string => !!x))];
  const macroLocal = macroProblem(macro) === MSG.macroRequired && !issues.some((i) => i.path.endsWith(".params.macro")) ? null : macroProblem(macro);
  const macroLines = unique([macroLocal, ...serverAt("macro")]);
  const notAllowed = macro !== "" && macroProblem(macro) === null && allowedMacros !== null && !allowedMacros.includes(macro) && !macroLines.includes(MSG.macroNotAllowed);
  const argsLines = unique([parsed.problem, argsProblem(rows), ...serverAt("args")]);
  const otherLines = unique(issues.filter((i) => /\.params\.[^.[]+$/.test(i.path) && !/\.params\.(macro|args)$/.test(i.path)).map(issueText));
  const listId = "f-macro-options";

  return (
    <div className="space-y-4" data-testid="run-operation-fields">
      <div className="space-y-1.5">
        <Label htmlFor="f-macro">Macro</Label>
        <Input
          id="f-macro"
          value={macro}
          list={allowedMacros && allowedMacros.length > 0 ? listId : undefined}
          disabled={locked}
          placeholder="e.g. iceberg_maintenance"
          className="font-mono text-xs"
          autoComplete="off"
          aria-invalid={macroLines.length > 0 || undefined}
          aria-describedby={macroLines.length > 0 || notAllowed ? "f-macro-msg" : undefined}
          onChange={(e) => setMacro(e.target.value)}
        />
        {allowedMacros && allowedMacros.length > 0 ? <datalist id={listId}>{allowedMacros.map((m) => <option key={m} value={m} />)}</datalist> : null}
        <div id="f-macro-msg" className="space-y-0.5">
          {macroLines.map((l) => <p key={l} className="text-xs text-destructive" data-testid="macro-error">{l}</p>)}
          {notAllowed ? <p className="rounded-md border border-highlight/40 bg-highlight/10 px-2 py-1 text-xs font-medium text-highlight" role="status" data-testid="macro-not-allowed">{MSG.macroNotAllowed}</p> : null}
        </div>
      </div>

      <fieldset className="min-w-0 space-y-2" aria-describedby={argsLines.length > 0 ? "f-args-msg" : undefined}>
        <legend className="text-sm font-medium">Args</legend>
        {rows.map((r, i) => {
          const problem = rowProblem(r, rows);
          const label = r.name || `${i + 1}`;
          return (
            <div key={i} className="min-w-0 space-y-1" data-testid="arg-row">
              <div className="flex min-w-0 items-center gap-2">
                <Input aria-label={`Arg ${label} name`} value={r.name} disabled={locked} placeholder="name" className="min-w-0 flex-1 font-mono text-xs" aria-invalid={!!problem || undefined}
                  onChange={(e) => patch(i, { name: e.target.value })} />
                {r.kind !== "raw" ? (
                  <Select value={r.kind} disabled={locked} onValueChange={(k) => commitRows(rows.map((x, j) => (j === i ? convert(x, k as ArgKind) : x)))}>
                    <SelectTrigger className="w-24 shrink-0" aria-label={`Arg ${label} type`}><SelectValue /></SelectTrigger>
                    <SelectContent>
                      {(Object.keys(KIND_LABEL) as (keyof typeof KIND_LABEL)[]).map((k) => <SelectItem key={k} value={k}>{KIND_LABEL[k]}</SelectItem>)}
                    </SelectContent>
                  </Select>
                ) : null}
                {!locked ? (
                  <Button type="button" variant="ghost" size="icon" className="shrink-0" aria-label={`Remove arg ${label}`} onClick={() => commitRows(rows.filter((_, j) => j !== i))}>
                    <Trash2 className="h-4 w-4" />
                  </Button>
                ) : null}
              </div>
              <div className="min-w-0">
                {r.kind === "raw" ? (
                  <code className="block w-full min-w-0 break-all rounded bg-muted px-2 py-2 text-xs" data-testid="arg-raw">{JSON.stringify(r.raw) ?? "undefined"}</code>
                ) : r.kind === "boolean" ? (
                  <Select value={r.value} disabled={locked} onValueChange={(v) => patch(i, { value: v })}>
                    <SelectTrigger className="w-full min-w-0" aria-label={`Arg ${label} value`}><SelectValue /></SelectTrigger>
                    <SelectContent><SelectItem value="true">true</SelectItem><SelectItem value="false">false</SelectItem></SelectContent>
                  </Select>
                ) : r.kind === "list" ? (
                  <Textarea aria-label={`Arg ${label} value`} value={r.value} disabled={locked} rows={3} placeholder="one item per line" className="w-full min-w-0 font-mono text-xs" aria-invalid={!!problem || undefined}
                    onChange={(e) => patch(i, { value: e.target.value })} />
                ) : (
                  <Input aria-label={`Arg ${label} value`} value={r.value} disabled={locked} inputMode={r.kind === "integer" ? "numeric" : undefined} className="w-full min-w-0 font-mono text-xs" aria-invalid={!!problem || undefined}
                    onChange={(e) => patch(i, { value: e.target.value })} />
                )}
              </div>
              {r.kind === "raw" ? <p className="text-xs text-muted-foreground">The form cannot draw this value. Change it in Code.</p> : null}
              {problem ? <p className="text-xs text-destructive" data-testid="arg-error">{problem}</p> : null}
            </div>
          );
        })}
        {rows.length === 0 && !parsed.problem ? <p className="text-xs text-muted-foreground">No args. The macro runs with its defaults.</p> : null}
        <div id="f-args-msg" className="space-y-0.5">
          {argsLines.map((l) => <p key={l} className="text-xs text-destructive" data-testid="args-error">{l}</p>)}
        </div>
        {!locked && !parsed.problem ? (
          <Button type="button" variant="outline" size="sm" disabled={rows.length >= MAX_ARGS} onClick={() => setRows([...rows, { name: "", kind: "string", value: "" }])}>
            <Plus className="mr-1 h-4 w-4" />Add arg
          </Button>
        ) : null}
      </fieldset>

      {otherLines.map((l) => <p key={l} className="text-xs text-destructive" data-testid="params-error">{l}</p>)}
    </div>
  );
}
