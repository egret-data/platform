import { useState } from "react";
import { Bell, Boxes, Clock, Database, Globe, Layers, Terminal, type LucideIcon } from "lucide-react";
import type { DbtPipelineIssue, DbtStepKind } from "@/api/generated/model";
import { useControlPlaneStorageList } from "@/api/generated/control-plane-storage/control-plane-storage";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectGroup, SelectItem, SelectLabel, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { issueText } from "./editorModel";
import {
  KIND_LABEL,
  disabledText,
  durationText,
  groupTypes,
  integerProblem,
  intsFromText,
  linesToList,
  linesToMap,
  mapSeparator,
  mapToLines,
  schemaFields,
  TEMPLATE_VARS,
  type SchemaField,
  type TypeItem,
} from "./stepKinds";

const KIND_ICON: Record<DbtStepKind, LucideIcon> = { dbt: Boxes, sql: Database, http: Globe, wait: Clock, script: Terminal, notify: Bell, asset: Layers };

/** The icon and name of a step kind; the name is always in the text, so the icon never carries the meaning alone. */
export function KindBadge({ kind, className = "" }: { kind: DbtStepKind; className?: string }) {
  const Icon = KIND_ICON[kind];
  return (
    <span className={`inline-flex items-center gap-1 text-xs text-muted-foreground ${className}`} data-testid="step-kind" data-kind={kind}>
      <Icon aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />
      {KIND_LABEL[kind]}
    </span>
  );
}

/** The options of the type picker: groups by kind, a switched-off type listed with its reason and not selectable. */
export function TypeOptions({ items }: { items: TypeItem[] }) {
  return (
    <>
      {groupTypes(items).map((g) => (
        <SelectGroup key={g.kind}>
          <SelectLabel>{KIND_LABEL[g.kind]}</SelectLabel>
          {g.items.map((t) =>
            t.enabled === false ? (
              <SelectItem key={t.type} value={t.type} disabled description={disabledText(t.disabled_reason)}>
                {t.label}
              </SelectItem>
            ) : (
              <SelectItem key={t.type} value={t.type}>{t.label}</SelectItem>
            ),
          )}
        </SelectGroup>
      ))}
    </>
  );
}

interface FieldsProps {
  schema: unknown;
  params: Record<string, unknown>;
  locked: boolean;
  /** The server's findings of this step; each is shown at the field its path names. */
  issues: DbtPipelineIssue[];
  onParam: (key: string, value: unknown) => void;
}

/** The form of a step of an R1.5 kind, drawn from its `params_schema`. */
export function SchemaFields({ schema, params, locked, issues, onParam }: FieldsProps) {
  const prefix = typeof params.key === "string" && params.key.endsWith("/");
  return (
    <>
      {schemaFields(schema).map((f) => {
        const issue = issues.find((i) => i.path.endsWith(`params.${f.key}`));
        const sizeOnPrefix = f.key === "min_size_bytes" && prefix;
        if (sizeOnPrefix && params[f.key] === undefined) return null;
        return (
          <Field
            key={f.key}
            f={f}
            value={params[f.key]}
            locked={locked || sizeOnPrefix}
            issue={issue}
            hintOverride={sizeOnPrefix ? "A key ending in / is a prefix and has no size. Remove min_size_bytes." : undefined}
            onParam={onParam}
          />
        );
      })}
    </>
  );
}

function Field({
  f, value, locked, issue, hintOverride, onParam,
}: {
  f: SchemaField;
  value: unknown;
  locked: boolean;
  issue?: DbtPipelineIssue;
  hintOverride?: string;
  onParam: (key: string, value: unknown) => void;
}) {
  const id = `f-${f.key}`;
  const msgId = `${id}-msg`;
  const serverMsg = issue ? issueText(issue) : undefined;
  const hint = hintOverride ?? (f.description ? f.description.replace(/`/g, "") : undefined);
  const label = (
    <Label htmlFor={id}>
      {f.label}
      {f.required ? "" : <span className="font-normal text-muted-foreground"> (optional)</span>}
    </Label>
  );
  const message = (own?: string) => {
    const m = own ?? serverMsg;
    return m ? <p id={msgId} className="text-xs text-destructive" data-testid={`${f.key}-error`}>{m}</p> : hint ? <p id={msgId} className="text-xs text-muted-foreground">{hint}</p> : null;
  };

  if (f.kind === "integer") return <IntegerField f={f} value={value} locked={locked} serverMsg={serverMsg} hint={hint} onParam={onParam} />;
  if (f.kind === "boolean")
    return (
      <div className="space-y-1.5">
        <div className="flex items-center gap-2">
          <Checkbox
            id={id}
            checked={value === true}
            disabled={locked}
            aria-describedby={serverMsg || hint ? msgId : undefined}
            onCheckedChange={(on) => onParam(f.key, on === true ? true : undefined)}
          />
          <Label htmlFor={id}>{f.label}</Label>
        </div>
        {message()}
      </div>
    );
  if (f.key === "location") return <LocationField f={f} value={value} locked={locked} serverMsg={serverMsg} hint={hint} onParam={onParam} />;
  if (f.kind === "enum")
    return (
      <div className="space-y-1.5">
        {label}
        <Select value={typeof value === "string" ? value : (f.default as string | undefined) ?? ""} disabled={locked} onValueChange={(v) => onParam(f.key, v)}>
          <SelectTrigger id={id} aria-invalid={!!serverMsg} aria-describedby={serverMsg || hint ? msgId : undefined}><SelectValue placeholder="Choose" /></SelectTrigger>
          <SelectContent>{f.options?.map((o) => <SelectItem key={o} value={o}>{o}</SelectItem>)}</SelectContent>
        </Select>
        {message()}
      </div>
    );
  if (f.kind === "list" || f.kind === "map" || f.kind === "ints") return <TextBoxField f={f} value={value} locked={locked} serverMsg={serverMsg} hint={hint} onParam={onParam} />;
  const text = typeof value === "string" ? value : "";
  const common = { id, value: text, disabled: locked, "aria-invalid": !!serverMsg, "aria-describedby": serverMsg || hint ? msgId : undefined, onChange: (e: { target: { value: string } }) => onParam(f.key, e.target.value) };
  return (
    <div className="space-y-1.5">
      {label}
      {f.kind === "text" ? <Textarea {...common} spellCheck={false} className="min-h-24 font-mono text-xs" /> : <Input {...common} className="font-mono text-xs" />}
      {message()}
    </div>
  );
}

/** The storage location of a `wait.object` step: every platform storage connection, or free text when the list is refused. Connections not attached to a warehouse of the workspace are refused at validation. */
function LocationField({
  f, value, locked, serverMsg, hint, onParam,
}: {
  f: SchemaField;
  value: unknown;
  locked: boolean;
  serverMsg?: string;
  hint?: string;
  onParam: (key: string, value: unknown) => void;
}) {
  const q = useControlPlaneStorageList({ query: { retry: false } });
  const id = `f-${f.key}`;
  const msgId = `${id}-msg`;
  const current = typeof value === "string" ? value : "";
  const names = q.data?.status === 200 && Array.isArray(q.data.data) ? q.data.data.map((c) => c.name) : null;
  const freeText = (why: string) => (
    <div className="space-y-1.5">
      <Label htmlFor={id}>
        {f.label}
        {f.required ? "" : <span className="font-normal text-muted-foreground"> (optional)</span>}
      </Label>
      <Input
        id={id}
        value={current}
        disabled={locked}
        className="font-mono text-xs"
        aria-invalid={!!serverMsg}
        aria-describedby={serverMsg || hint ? msgId : undefined}
        onChange={(e) => onParam(f.key, e.target.value)}
      />
      <p id={msgId} className={`text-xs ${serverMsg ? "text-destructive" : "text-muted-foreground"}`} data-testid={`${f.key}-${serverMsg ? "error" : "hint"}`}>
        {serverMsg ?? why}
      </p>
    </div>
  );
  if (q.isError) return freeText("Could not load the storage connections. Type the name of the connection.");
  if (names === null) {
    return (
      <div className="space-y-1.5">
        <Label htmlFor={id}>{f.label}</Label>
        <Input id={id} value={current} disabled placeholder="Loading storage connections…" />
      </div>
    );
  }
  if (names.length === 0) return freeText("No storage connections are listed. Connections not attached to one of this workspace's warehouses are refused at validation. Type the name of the connection.");
  const missing = current !== "" && !names.includes(current);
  return (
    <div className="space-y-1.5">
      <Label htmlFor={id}>
        {f.label}
        {f.required ? "" : <span className="font-normal text-muted-foreground"> (optional)</span>}
      </Label>
      <Select value={current} disabled={locked} onValueChange={(v) => onParam(f.key, v)}>
        <SelectTrigger id={id} aria-invalid={!!serverMsg || missing} aria-describedby={serverMsg || missing || hint ? msgId : undefined}>
          <SelectValue placeholder="Choose a storage location" />
        </SelectTrigger>
        <SelectContent>
          {missing ? <SelectItem value={current}>{current}</SelectItem> : null}
          {names.map((n) => <SelectItem key={n} value={n}>{n}</SelectItem>)}
        </SelectContent>
      </Select>
      {missing ? (
        <p id={msgId} className="text-xs text-destructive" data-testid="location-missing">
          {current} is not in the listed storage connections. Connections not attached to one of this workspace's warehouses are refused at validation. Pick another, or check the name.
        </p>
      ) : (
        <p id={msgId} className={`text-xs ${serverMsg ? "text-destructive" : "text-muted-foreground"}`} data-testid={`${f.key}-${serverMsg ? "error" : "hint"}`}>
          {serverMsg ?? hint}
        </p>
      )}
    </div>
  );
}

/**
 * A whole number with bounds from the schema. You can type freely; a value out of range is held back (the step
 * keeps the last good value) and says why, and leaving the box shows the saved value again. For `timeout_s` the
 * message names the most the type allows and the box starts at its default.
 */
function IntegerField({ f, value, locked, serverMsg, hint, onParam }: { f: SchemaField; value: unknown; locked: boolean; serverMsg?: string; hint?: string; onParam: (key: string, v: unknown) => void }) {
  const [typed, setTyped] = useState<string | null>(null);
  const saved = typeof value === "number" ? String(value) : "";
  const shown = typed ?? saved;
  const min = f.min ?? 1;
  const bad = typed === null || typed === "" ? null : integerProblem(typed, min, f.max, f.key.endsWith("_s"));
  const msg = bad ?? serverMsg;
  const id = `f-${f.key}`;
  const limit = f.key === "timeout_s" && f.max !== undefined ? `Default ${f.default ?? "none"}${typeof f.default === "number" ? ` (${durationText(f.default)})` : ""}, at most ${f.max} (${durationText(f.max)}).` : hint;
  return (
    <div className="space-y-1.5">
      <Label htmlFor={id}>
        {f.label}
        {f.required ? "" : <span className="font-normal text-muted-foreground"> (optional)</span>}
      </Label>
      <Input
        id={id}
        type="number"
        inputMode="numeric"
        min={min}
        max={f.max}
        step={1}
        disabled={locked}
        value={shown}
        aria-invalid={!!msg}
        aria-describedby={`${id}-msg`}
        onChange={(e) => {
          setTyped(e.target.value);
          const raw = e.target.value;
          if (raw === "") return void onParam(f.key, undefined);
          const n = Number(raw);
          if (Number.isInteger(n) && n >= min && (f.max === undefined || n <= f.max)) onParam(f.key, n);
        }}
        onBlur={() => setTyped(null)}
      />
      <p id={`${id}-msg`} className={`text-xs ${msg ? "text-destructive" : "text-muted-foreground"}`} data-testid={`${f.key}-${msg ? "error" : "hint"}`}>{msg ?? limit}</p>
    </div>
  );
}

/** Lists and maps are typed one entry per line; the box keeps what you typed and the step gets what it parses to. */
function TextBoxField({ f, value, locked, serverMsg, hint, onParam }: { f: SchemaField; value: unknown; locked: boolean; serverMsg?: string; hint?: string; onParam: (key: string, v: unknown) => void }) {
  const sep = mapSeparator(f.key);
  const initial = f.kind === "list" ? (Array.isArray(value) ? value.join("\n") : "") : f.kind === "ints" ? (Array.isArray(value) ? value.join(", ") : "") : mapToLines(value, sep);
  const [text, setText] = useState(initial);
  const [syntax, setSyntax] = useState<string | undefined>();
  const id = `f-${f.key}`;
  const msg = syntax ?? serverMsg;
  return (
    <div className="space-y-1.5">
      <Label htmlFor={id}>
        {f.label}
        {f.required ? "" : <span className="font-normal text-muted-foreground"> (optional)</span>}
      </Label>
      <Textarea
        id={id}
        value={text}
        disabled={locked}
        spellCheck={false}
        rows={f.kind === "ints" ? 1 : 3}
        aria-invalid={!!msg}
        aria-describedby={`${id}-msg`}
        className="font-mono text-xs"
        placeholder={f.kind === "ints" ? "200, 204" : undefined}
        onChange={(e) => {
          const t = e.target.value;
          setText(t);
          setSyntax(undefined);
          if (f.kind === "list") onParam(f.key, linesToList(t).length ? linesToList(t) : undefined);
          else if (f.kind === "ints") {
            const n = intsFromText(t);
            if (n === null) setSyntax("Enter whole numbers separated by commas, such as 200, 204.");
            else onParam(f.key, n.length ? n : undefined);
          } else {
            const m = linesToMap(t, sep);
            onParam(f.key, Object.keys(m).length ? m : undefined);
          }
        }}
      />
      <p id={`${id}-msg`} className={`text-xs ${msg ? "text-destructive" : "text-muted-foreground"}`}>{msg ?? hint}</p>
    </div>
  );
}

/** What `{{ ... }}` can name in a step's text params. Plain words, closed by default. */
export function TemplateHelp({ type }: { type?: string }) {
  return (
    <details className="rounded-md border px-3 py-2 text-xs text-muted-foreground" data-testid="template-help">
      <summary className="cursor-pointer font-medium text-foreground">Variables you can use in text fields</summary>
      <p className="mt-2">Write a variable between double curly braces, for example <code className="font-mono">{"{{ ds }}"}</code>. It is filled in when the run is planned.</p>
      <dl className="mt-2 space-y-1">
        {TEMPLATE_VARS.map((v) => (
          <div key={v.name} className="grid grid-cols-[11rem_1fr] gap-2">
            <dt className="font-mono text-foreground">{`{{ ${v.name} }}`}</dt>
            <dd>{v.text}</dd>
          </div>
        ))}
      </dl>
      {type === "http.request" ? (
        <p className="mt-2" data-testid="template-help-http">
          In the <code className="font-mono">url</code> field, write the scheme, host and port as they are: a variable is for the path and the query only. The body takes variables too. Inside a list or an object, such as headers, env or commands, a variable is not filled in: only a secret is allowed. The url takes no secret. A secret is written <code className="font-mono">{"{{ secret('NAME') }}"}</code> in the file, never in a run input.
        </p>
      ) : null}
      {type === "wait.object" ? (
        <p className="mt-2" data-testid="template-help-wait-object">
          In the <code className="font-mono">key</code> field, a run variable such as <code className="font-mono">{"{{ ds }}"}</code> is filled in when the run is planned. The <code className="font-mono">location</code> field is written as it is: no variable or secret there. A key ending in <code className="font-mono">/</code> waits for a prefix.
        </p>
      ) : null}
    </details>
  );
}
