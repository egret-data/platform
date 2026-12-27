import { Ban, Bold, Italic, Strikethrough, Underline } from "lucide-react";
import { useEffect, useId, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Select, SelectContent, SelectGroup, SelectItem, SelectLabel, SelectTrigger, SelectValue } from "@/components/ui/select";
import { ColorPicker } from "../shell/format/ColorPicker";
import { isDirty, type OpenDraft } from "./condDrafts";
import { newMid, type Field, type Place, type PointDraft, type Refusal, type RuleDraft, type When } from "./condModel";
import { NUMBER_OPS, POINTS, TEXT_OPS } from "./condText";
import type { CondPointKind, CondStyle } from "./condTypes";
import { StyleSample } from "./StyleSample";

export interface CondRuleFormProps {
  title: string;
  /** The rule being changed is not in the list any more. */
  gone: boolean;
  open: OpenDraft;
  onChange: (draft: RuleDraft) => void;
  place: Place;
  columns: readonly { id: string; title: string }[];
  refusal: Refusal | null;
  sending: boolean;
  /** Control went to someone else: what is typed stays, and cannot be saved now. */
  disabled: boolean;
  onSave: () => void;
  onCancel: () => void;
}

const capital = (s: string) => `${s[0]!.toUpperCase()}${s.slice(1)}`;
const STYLES = [
  ["b", "Bold", Bold],
  ["i", "Italic", Italic],
  ["u", "Underline", Underline],
  ["strike", "Strikethrough", Strikethrough],
] as const;
const POINT_KINDS: Record<"min" | "mid" | "max", readonly CondPointKind[]> = { min: ["min", "number", "percent", "percentile"], mid: ["number", "percent", "percentile"], max: ["max", "number", "percent", "percentile"] };
const POINT_LABELS = { min: "First colour", mid: "Middle colour", max: "Last colour" } as const;

/** One rule, as typed. Nothing is checked while typing; a refusal stands beside the field it is about and changes nothing. */
export function CondRuleForm({ title, gone, open, onChange, place, columns, refusal, sending, disabled, onSave, onCancel }: CondRuleFormProps) {
  const id = useId();
  const form = useRef<HTMLFormElement | null>(null);
  const { draft: d } = open;
  const [asking, setAsking] = useState(false);
  const set = (patch: Partial<RuleDraft>) => onChange({ ...d, ...patch });
  const onTable = place.kind === "table";
  const two = d.when === "number.between" || d.when === "number.not_between";

  useEffect(() => {
    form.current?.querySelector<HTMLElement>("[data-first]")?.focus();
  }, []);
  // The refused field is where the person goes on.
  useEffect(() => {
    if (refusal !== null && refusal.field !== "form") form.current?.querySelector<HTMLElement>(`[data-field="${refusal.field}"]`)?.focus();
  }, [refusal]);

  const errorOf = (field: Field) => (refusal?.field === field ? refusal.text : null);
  const noteId = (field: Field) => `${id}-${field}-note`;
  const tied = (field: Field) => ({ "data-field": field, "aria-invalid": errorOf(field) !== null, "aria-describedby": errorOf(field) === null ? undefined : noteId(field) });
  const note = (field: Field) =>
    errorOf(field) !== null && (
      <p id={noteId(field)} role="alert" className="text-sm text-destructive">
        {errorOf(field)}
      </p>
    );
  const text = (field: Field & keyof RuleDraft, label: string, more: { help?: string; first?: boolean } = {}) => (
    <div className="space-y-1.5">
      <Label htmlFor={`${id}-${field}`}>{label}</Label>
      <Input id={`${id}-${field}`} {...tied(field)} value={d[field] as string} autoComplete="off" spellCheck={false} onChange={e => set({ [field]: e.target.value })} />
      {more.help !== undefined && <p className="text-xs text-muted-foreground">{more.help}</p>}
      {note(field)}
    </div>
  );
  const pointOf = (field: "min" | "mid" | "max", p: PointDraft) => {
    const put = (patch: Partial<PointDraft>) => set({ [field]: { ...p, ...patch } });
    const label = POINT_LABELS[field];
    const kinds = POINT_KINDS[field].filter(k => !onTable || k !== "percentile");
    const typed = p.kind !== "min" && p.kind !== "max";
    return (
      <div className="space-y-1.5">
        <Label htmlFor={`${id}-${field}`}>{label}</Label>
        <div className="flex items-center gap-2">
          <Select value={p.kind} onValueChange={kind => put({ kind: kind as CondPointKind })}>
            <SelectTrigger id={`${id}-${field}`} {...(typed ? {} : tied(field))} className="min-w-0 flex-1">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {kinds.map(k => (
                <SelectItem key={k} value={k}>
                  {POINTS[k]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {typed && <Input {...tied(field)} className="w-24" aria-label={`${label}: value`} value={p.value} autoComplete="off" onChange={e => put({ value: e.target.value })} />}
          <ColorButton label={label} value={p.color} onPick={c => put({ color: c ?? "#ffffff" })} />
        </div>
        {note(field)}
      </div>
    );
  };

  return (
    <form
      ref={form}
      aria-label={title}
      className="space-y-3"
      onSubmit={(event: FormEvent) => {
        event.preventDefault();
        if (!sending && !disabled) onSave();
      }}
    >
      <h3 className="text-sm font-semibold">{title}</h3>
      {gone && <p className="text-sm text-muted-foreground">This rule was deleted meanwhile. Save adds it again.</p>}
      {onTable ? (
        <fieldset className="space-y-1.5">
          <legend className="text-sm font-medium">Columns</legend>
          <div className="max-h-40 space-y-1 overflow-y-auto rounded-md border p-2">
            {columns.map((c, i) => (
              <div key={c.id} className="flex items-center gap-2">
                <Checkbox
                  id={`${id}-column-${i}`}
                  {...(i === 0 ? { ...tied("target"), "data-first": "" } : {})}
                  checked={d.columns.includes(c.id)}
                  onCheckedChange={on => set({ columns: on === true ? columns.filter(x => x.id === c.id || d.columns.includes(x.id)).map(x => x.id) : d.columns.filter(x => x !== c.id) })}
                />
                <Label htmlFor={`${id}-column-${i}`} className="font-normal">
                  {c.title}
                </Label>
              </div>
            ))}
          </div>
          {note("target")}
        </fieldset>
      ) : (
        <div className="space-y-1.5">
          <Label htmlFor={`${id}-target`}>Cells</Label>
          <Input id={`${id}-target`} {...tied("target")} data-first="" value={d.ranges} autoComplete="off" spellCheck={false} onChange={e => set({ ranges: e.target.value })} />
          {note("target")}
        </div>
      )}
      <div className="space-y-1.5">
        <Label htmlFor={`${id}-when`}>Condition</Label>
        <Select value={d.when} onValueChange={when => set({ when: when as When })}>
          <SelectTrigger id={`${id}-when`} {...tied("when")} className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              <SelectLabel>Numbers and dates</SelectLabel>
              {Object.entries(NUMBER_OPS).map(([op, label]) => (
                <SelectItem key={op} value={`number.${op}`}>
                  {`Number ${label}`}
                </SelectItem>
              ))}
            </SelectGroup>
            <SelectGroup>
              <SelectLabel>Text</SelectLabel>
              {Object.entries(TEXT_OPS).map(([op, label]) => (
                <SelectItem key={op} value={`text.${op}`}>
                  {`Text ${label}`}
                </SelectItem>
              ))}
            </SelectGroup>
            <SelectGroup>
              <SelectLabel>Other</SelectLabel>
              <SelectItem value="empty">Is empty</SelectItem>
              <SelectItem value="not_empty">Is not empty</SelectItem>
              {!onTable && <SelectItem value="formula">Custom formula</SelectItem>}
              <SelectItem value="scale">Colour scale</SelectItem>
            </SelectGroup>
          </SelectContent>
        </Select>
        {note("when")}
      </div>
      {onTable && <p className="text-xs text-muted-foreground">For a formula or a percentile, use a calculated column, then colour that column.</p>}
      {d.when.startsWith("number.") && text("a", two ? "From" : "Value")}
      {two && text("b", "To")}
      {d.when.startsWith("text.") && text("text", "Text")}
      {d.when === "formula" && text("formula", "Formula", { help: "Written for the first cell, such as =$A1>100. It moves along for the other cells, as a copied formula does." })}
      {d.when === "scale" ? (
        <>
          {pointOf("min", d.min)}
          {d.mid !== null && pointOf("mid", d.mid)}
          <div className="flex items-center gap-2">
            <Checkbox id={`${id}-has-mid`} checked={d.mid !== null} onCheckedChange={on => set({ mid: on === true ? (d.mid ?? newMid()) : null })} />
            <Label htmlFor={`${id}-has-mid`} className="font-normal">
              Use a middle colour
            </Label>
          </div>
          {pointOf("max", d.max)}
        </>
      ) : (
        <fieldset className="space-y-1.5">
          <legend className="text-sm font-medium">Format</legend>
          <div className="flex flex-wrap items-center gap-1">
            {STYLES.map(([key, label, Icon], i) => (
              <Button key={key} type="button" variant="ghost" size="icon" className="h-7 w-7 aria-pressed:bg-muted" {...(i === 0 ? tied("style") : {})} aria-label={label} title={label} aria-pressed={d.style[key] === true} onClick={() => set({ style: { ...d.style, [key]: d.style[key] === true ? null : true } })}>
                <Icon aria-hidden className="h-4 w-4" />
              </Button>
            ))}
            {(["color", "fill"] as const).map(key => (
              <ColorButton key={key} text={key === "color" ? "Text" : "Fill"} label={key === "color" ? "Text colour" : "Fill colour"} value={d.style[key] ?? null} onPick={c => set({ style: { ...d.style, [key]: c } satisfies CondStyle })} />
            ))}
            <StyleSample rule={{ when: { kind: "empty" }, style: d.style }} />
          </div>
          {note("style")}
        </fieldset>
      )}
      <div className="flex items-start gap-2">
        <Checkbox id={`${id}-stop`} checked={d.stop} onCheckedChange={on => set({ stop: on === true })} />
        <Label htmlFor={`${id}-stop`} className="font-normal">
          Stop here: later rules skip the cells this one matches
        </Label>
      </div>
      {refusal?.field === "form" && (
        <Alert variant="destructive">
          <AlertDescription>{refusal.text}</AlertDescription>
        </Alert>
      )}
      <div className="flex justify-end gap-2">
        <Button type="button" size="sm" variant="ghost" disabled={sending} onClick={() => (isDirty(open) ? setAsking(true) : onCancel())}>
          Cancel
        </Button>
        <Button type="submit" size="sm" disabled={sending || disabled}>
          {sending ? "Saving…" : "Save rule"}
        </Button>
      </div>
      <AlertDialog open={asking} onOpenChange={setAsking}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Discard this rule?</AlertDialogTitle>
            <AlertDialogDescription>What you typed is not saved yet.</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Keep editing</AlertDialogCancel>
            <AlertDialogAction onClick={onCancel}>Discard</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </form>
  );
}

function ColorButton({ label, text, value, onPick }: { label: string; text?: string; value: string | null; onPick: (color: string | null) => void }): ReactNode {
  const [open, setOpen] = useState(false);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button type="button" size="sm" variant="outline" className="h-7 gap-1 px-2" aria-label={`${capital(label)}: ${value ?? "none"}`}>
          {text}
          {value === null ? (
            <Ban aria-hidden className="h-4 w-4 text-muted-foreground" />
          ) : (
            <span aria-hidden className="inline-block h-4 w-4 rounded-sm border" style={{ backgroundColor: value }} />
          )}
        </Button>
      </PopoverTrigger>
      <PopoverContent className="w-auto p-3">
        <ColorPicker
          label={label}
          value={value}
          onPick={color => {
            onPick(color);
            setOpen(false);
          }}
        />
      </PopoverContent>
    </Popover>
  );
}
