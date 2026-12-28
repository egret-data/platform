import { closestCenter, DndContext, PointerSensor, useSensor, useSensors, type DragEndEvent } from "@dnd-kit/core";
import { SortableContext, verticalListSortingStrategy } from "@dnd-kit/sortable";
import { ArrowDown, ArrowUp, GripVertical, Pencil, Plus, Trash2 } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import type { CellRange } from "@/api/generated/model";
import { SortableRow } from "@/components/chart/config/SortableRow";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import type { SheetOps } from "../grid/sheet/useSheetOps";
import type { OpenDraft } from "./condDrafts";
import { deleteOp, draftOf, insertOp, moveOp, newDraft, newRuleId, refusalOf, ruleOf, updateOp, type Place, type Refusal } from "./condModel";
import { CondRuleForm } from "./CondRuleForm";
import { OWN_VALUES_TEXT, RULES_VISIBLE_TEXT, ruleText, skipText } from "./condText";
import type { CondRule, CondSkip } from "./condTypes";
import { StyleSample } from "./StyleSample";

export interface CondPanelProps {
  places: readonly (Place & { name: string })[];
  place: Place;
  onPlace: (place: Place) => void;
  /** The list of `place`, first rule first. */
  rules: readonly CondRule[];
  /** Rules that set no colours for this viewer. */
  skipped: readonly CondSkip[];
  /** The columns of the table, by the names on screen. */
  columns: readonly { id: string; title: string }[];
  /** This viewer may not read the table's source, so the server does not say its rules. */
  hidden: boolean;
  /** Why nothing can be changed here, or null. */
  readOnly: string | null;
  /** The colours could not be read. */
  failed: boolean;
  onRetry: () => void;
  change: SheetOps["change"];
  /** Why someone else has control, for a refusal. */
  control: () => string | null;
  draft: OpenDraft | null;
  setDraft: (draft: OpenDraft | null) => void;
  sheet: { rows: number; cols: number };
  selected: () => CellRange | null;
}

const keyOf = (p: Place) => (p.kind === "table" ? `table:${p.id}` : "cells");
/** The library would read out rule ids; what a drop did is said in the panel's own status line. */
const silent = () => undefined;
const SILENT = { onDragStart: silent, onDragOver: silent, onDragEnd: silent, onDragCancel: silent };
type Focus = { rule: string; button: "edit" | "up" | "down" } | "add";

/** The place in the list a dragged rule was dropped on; null when that is its own. */
export function dropTo(rules: readonly CondRule[], active: string, over: string | undefined): number | null {
  const to = rules.findIndex(r => r.id === over);
  return over === undefined || over === active || to === -1 || !rules.some(r => r.id === active) ? null : to;
}

/** The conditional formatting rules of the sheet's cells or of one of its tables: first rule first, each as a sentence. */
export function CondPanel({ places, place, onPlace, rules, skipped, columns, hidden, readOnly, failed, onRetry, change, control, draft, setDraft, sheet, selected }: CondPanelProps) {
  const id = useId();
  const root = useRef<HTMLDivElement | null>(null);
  const [refusal, setRefusal] = useState<Refusal | null>(null);
  const [said, setSaid] = useState<{ text: string; back?: { rule: CondRule; at: number } } | null>(null);
  const [sending, setSending] = useState(false);
  const busy = useRef(false);
  // The control that did something may be gone after it: the focus goes to its successor once the list is drawn.
  const focusNext = useRef<Focus | null>(null);
  useEffect(() => {
    const to = focusNext.current;
    if (to === null || draft !== null || sending) return;
    focusNext.current = null;
    const find = (name: string) => root.current?.querySelector<HTMLElement>(`[data-focus="${CSS.escape(name)}"]:not(:disabled)`);
    const wanted = to === "add" ? null : (find(`${to.rule}:${to.button}`) ?? find(`${to.rule}:${to.button === "up" ? "down" : "up"}`) ?? find(`${to.rule}:edit`));
    (wanted ?? find("add"))?.focus();
  });

  const titles = new Map(columns.map(c => [c.id, c.title]));
  const titleOf = (column: string) => titles.get(column) ?? column;
  const reasons = new Map(skipped.map(s => [s.rule, s.reason]));
  const can = readOnly === null && !hidden;

  /** Sends one change; true when it is made. */
  const send = async (op: Parameters<SheetOps["change"]>[0][number]): Promise<boolean> => {
    if (busy.current) return false;
    busy.current = true;
    setSending(true);
    setRefusal(null);
    setSaid(null);
    try {
      await change([op]);
      return true;
    } catch (error) {
      setRefusal(refusalOf(error, control()));
      return false;
    } finally {
      busy.current = false;
      setSending(false);
    }
  };
  const move = async (rule: CondRule, to: number, button: "up" | "down" | null) => {
    if (button !== null) focusNext.current = { rule: rule.id, button };
    if (await send(moveOp(place, rule.id, to))) setSaid({ text: `Moved to place ${to + 1} of ${rules.length}.` });
  };
  const remove = async (rule: CondRule, at: number) => {
    const next = rules[at + 1] ?? rules[at - 1];
    focusNext.current = next === undefined ? "add" : { rule: next.id, button: "edit" };
    if (await send(deleteOp(place, rule.id))) setSaid({ text: "Rule deleted.", back: { rule, at } });
  };
  /** Puts back this very rule: the sheet's own undo would take back whatever was done last. */
  const putBack = async ({ rule, at }: { rule: CondRule; at: number }) => {
    focusNext.current = { rule: rule.id, button: "edit" };
    if (await send(insertOp(place, rule, Math.min(at, rules.length)))) setSaid({ text: "Rule restored." });
  };
  const start = (rule: CondRule | null) => {
    const range = selected();
    const from = rule === null ? newDraft(range === null ? [] : [range], columns.length === 1 ? [columns[0]!.id] : []) : draftOf(rule);
    setRefusal(null);
    setSaid(null);
    setDraft({ place, id: rule?.id ?? null, draft: from, from });
  };
  const leaveForm = (to: Focus) => {
    focusNext.current = to;
    setRefusal(null);
    setDraft(null);
  };
  const save = async () => {
    if (draft === null) return;
    const old = draft.id !== null && rules.some(r => r.id === draft.id) ? draft.id : null;
    const made = ruleOf(draft.draft, old ?? newRuleId(rules), place, sheet);
    if ("refusal" in made) return setRefusal(made.refusal);
    // A new rule goes last, where it takes nothing from the rules before it.
    if (await send(old === null ? insertOp(place, made.rule, rules.length) : updateOp(place, made.rule))) {
      leaveForm({ rule: made.rule.id, button: "edit" });
      setSaid({ text: old === null ? "Rule added." : "Rule saved." });
    }
  };
  const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 4 } }));
  const onDragEnd = ({ active, over }: DragEndEvent) => {
    const rule = rules.find(r => r.id === active.id);
    const to = dropTo(rules, String(active.id), over === null ? undefined : String(over.id));
    if (rule !== undefined && to !== null) void move(rule, to, null);
  };

  const notes = (
    <div className="space-y-1 text-xs text-muted-foreground">
      <p>{RULES_VISIBLE_TEXT}</p>
      <p>{OWN_VALUES_TEXT}</p>
    </div>
  );
  const why = readOnly !== null && <p className="text-sm text-muted-foreground">{readOnly}</p>;

  return (
    <div ref={root} data-name="cond-panel" className="space-y-3 p-3">
      {draft !== null ? (
        <>
          {why}
          <CondRuleForm
            key={`${keyOf(draft.place)}:${draft.id ?? "new"}`}
            title={draft.id === null ? "New rule" : "Edit rule"}
            gone={draft.id !== null && !rules.some(r => r.id === draft.id)}
            open={draft}
            onChange={next => {
              setRefusal(null);
              setDraft({ ...draft, draft: next });
            }}
            place={place}
            columns={columns}
            refusal={refusal}
            sending={sending}
            disabled={!can}
            onSave={() => void save()}
            onCancel={() => leaveForm(draft.id === null ? "add" : { rule: draft.id, button: "edit" })}
          />
          {notes}
        </>
      ) : (
        <>
          {places.length > 1 && (
            <div className="space-y-1.5">
              <Label htmlFor={`${id}-place`}>Rules for</Label>
              <Select
                value={keyOf(place)}
                onValueChange={next => {
                  setRefusal(null);
                  setSaid(null);
                  const to = places.find(p => keyOf(p) === next);
                  if (to !== undefined) onPlace(to.kind === "table" ? { kind: "table", id: to.id } : { kind: "cells" });
                }}
              >
                <SelectTrigger id={`${id}-place`} className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {places.map(p => (
                    <SelectItem key={keyOf(p)} value={keyOf(p)}>
                      {p.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          )}
          {why}
          {failed && rules.length > 0 && (
            <Alert variant="destructive">
              <AlertDescription className="flex flex-wrap items-center gap-2">
                <span className="min-w-0 flex-1">The colours could not be read. The values are not affected.</span>
                <Button type="button" size="sm" variant="outline" onClick={onRetry}>
                  Retry
                </Button>
              </AlertDescription>
            </Alert>
          )}
          {refusal !== null && (
            <Alert variant="destructive">
              <AlertDescription>{refusal.text}</AlertDescription>
            </Alert>
          )}
          {hidden ? (
            <p className="text-sm text-muted-foreground">You do not have access to this table's source, so its rules are not shown.</p>
          ) : rules.length === 0 ? (
            <p className="text-sm text-muted-foreground">{place.kind === "table" ? "This table has no rules." : "The cells of this sheet have no rules."}</p>
          ) : (
            <DndContext sensors={sensors} collisionDetection={closestCenter} accessibility={{ announcements: SILENT }} onDragEnd={onDragEnd}>
              <SortableContext items={rules.map(r => r.id)} strategy={verticalListSortingStrategy} disabled={!can || sending}>
                <ol role="list" aria-label="Rules, first one wins" className="space-y-2">
                  {rules.map((rule, at) => {
                    const text = ruleText(rule, titleOf);
                    const reason = reasons.get(rule.id);
                    return (
                      <li key={rule.id} data-rule={rule.id}>
                        <SortableRow id={rule.id} className="rounded-md border bg-background p-2">
                          {({ listeners }) => (
                            <div className="flex items-start gap-2">
                              {can && (
                                <span {...listeners} aria-hidden title="Drag to reorder" data-name="rule-grip" className="mt-0.5 shrink-0 cursor-grab touch-none text-muted-foreground">
                                  <GripVertical className="h-4 w-4" />
                                </span>
                              )}
                              <div className="min-w-0 flex-1 space-y-1">
                                <p className="break-words text-sm">{text}</p>
                                <div className="flex items-center gap-2 text-xs text-muted-foreground">
                                  <StyleSample rule={rule} />
                                  {rule.stop === true && <span>Later rules stop here</span>}
                                </div>
                                {reason !== undefined && <p className="text-xs text-muted-foreground">{skipText(reason, place.kind === "table")}</p>}
                                {can && (
                                  <div className="flex gap-1">
                                    <RuleButton focus={`${rule.id}:edit`} label={`Edit rule: ${text}`} off={sending} onClick={() => start(rule)}>
                                      <Pencil aria-hidden className="h-4 w-4" />
                                    </RuleButton>
                                    <RuleButton focus={`${rule.id}:up`} label={`Move up: ${text}`} off={sending || at === 0} onClick={() => void move(rule, at - 1, "up")}>
                                      <ArrowUp aria-hidden className="h-4 w-4" />
                                    </RuleButton>
                                    <RuleButton focus={`${rule.id}:down`} label={`Move down: ${text}`} off={sending || at === rules.length - 1} onClick={() => void move(rule, at + 1, "down")}>
                                      <ArrowDown aria-hidden className="h-4 w-4" />
                                    </RuleButton>
                                    <RuleButton focus={`${rule.id}:delete`} label={`Delete rule: ${text}`} off={sending} onClick={() => void remove(rule, at)}>
                                      <Trash2 aria-hidden className="h-4 w-4" />
                                    </RuleButton>
                                  </div>
                                )}
                              </div>
                            </div>
                          )}
                        </SortableRow>
                      </li>
                    );
                  })}
                </ol>
              </SortableContext>
            </DndContext>
          )}
          {can && (
            <Button type="button" size="sm" variant="outline" data-focus="add" disabled={sending} onClick={() => start(null)}>
              <Plus aria-hidden className="mr-1 h-4 w-4" />
              Add rule
            </Button>
          )}
          {!hidden && notes}
        </>
      )}
      <div role="status" data-name="cond-said" className="flex items-center gap-2 text-sm">
        {said !== null && draft === null && (
          <>
            <span>{said.text}</span>
            {said.back !== undefined && can && (
              <Button
                type="button"
                size="sm"
                variant="link"
                disabled={sending}
                onClick={() => said.back !== undefined && void putBack(said.back)}
              >
                Undo
              </Button>
            )}
          </>
        )}
      </div>
    </div>
  );
}

function RuleButton({ focus, label, off, onClick, children }: { focus: string; label: string; off: boolean; onClick: () => void; children: React.ReactNode }) {
  return (
    <Button type="button" variant="ghost" size="icon" className="h-7 w-7" data-focus={focus} aria-label={label} title={label.slice(0, label.indexOf(":"))} disabled={off} onClick={onClick}>
      {children}
    </Button>
  );
}
