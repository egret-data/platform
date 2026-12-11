import { useState } from "react";
import { useMutation } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { dbtFreshnessSnippet } from "@/api/generated/dbt/dbt";
import type { DbtCatalogNode, DbtFreshnessMeasure, DbtFreshnessSnippet } from "@/api/generated/model";
import { ApiError } from "@/api/client";

const UNITS = { m: 60, h: 3600, d: 86400 } as const;
type Unit = keyof typeof UNITS;
const MEASURES: { value: DbtFreshnessMeasure; label: string }[] = [
  { value: "last_success", label: "Last successful build" },
  { value: "loaded_at_field", label: "A load-time column" },
  { value: "max_column", label: "The latest value of a column" },
];

/** Turns an amount and a unit into seconds; empty means "no limit", anything else that is not a positive whole number is refused. */
export function limitSeconds(amount: string, unit: Unit): number | null | "invalid" {
  const t = amount.trim();
  if (t === "") return null;
  if (!/^\d+$/.test(t) || Number(t) <= 0) return "invalid";
  return Number(t) * UNITS[unit];
}

function LimitField({ id, label, amount, unit, onAmount, onUnit }: { id: string; label: string; amount: string; unit: Unit; onAmount: (v: string) => void; onUnit: (u: Unit) => void }) {
  return (
    <div className="space-y-1">
      <Label htmlFor={id}>{label}</Label>
      <div className="flex gap-2">
        <Input id={id} inputMode="numeric" className="w-24" value={amount} onChange={(e) => onAmount(e.target.value)} />
        <Select value={unit} onValueChange={(v) => onUnit(v as Unit)}>
          <SelectTrigger aria-label={`${label} unit`} className="w-28">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="m">minutes</SelectItem>
            <SelectItem value="h">hours</SelectItem>
            <SelectItem value="d">days</SelectItem>
          </SelectContent>
        </Select>
      </div>
    </div>
  );
}

/**
 * "Add freshness policy": the policy lives in the project's YAML, so this does not save anything. It asks the server for
 * the exact lines to paste (and where) and shows them to copy. The server writes nothing either.
 */
export function FreshnessPolicyDialog({ ws, projectId, node, open, onOpenChange }: { ws: string; projectId: string; node: DbtCatalogNode; open: boolean; onOpenChange: (o: boolean) => void }) {
  const [warn, setWarn] = useState("6");
  const [warnUnit, setWarnUnit] = useState<Unit>("h");
  const [err, setErr] = useState("12");
  const [errUnit, setErrUnit] = useState<Unit>("h");
  const [measure, setMeasure] = useState<DbtFreshnessMeasure>(node.resource_type === "source" ? "loaded_at_field" : "last_success");
  const [column, setColumn] = useState("");
  const [snippet, setSnippet] = useState<DbtFreshnessSnippet | null>(null);

  const w = limitSeconds(warn, warnUnit);
  const e = limitSeconds(err, errUnit);
  const needsColumn = measure !== "last_success";
  const problem =
    w === "invalid" || e === "invalid"
      ? "A limit is a whole number above zero."
      : w === null && e === null
        ? "Set at least one limit."
        : w !== null && e !== null && w >= e
          ? "The warn limit must be shorter than the error limit."
          : needsColumn && !column.trim()
            ? "Name the column."
            : null;

  const m = useMutation({
    mutationFn: async (): Promise<DbtFreshnessSnippet> => {
      const r = await dbtFreshnessSnippet(ws, projectId, { node: node.unique_id, warn_after_s: w as number | null, error_after_s: e as number | null, measure, ...(needsColumn ? { column: column.trim() } : {}) });
      if (r.status !== 200) throw new ApiError(r.status, (r.data as { error?: string } | undefined)?.error ?? "Could not build the snippet.");
      return r.data;
    },
    onSuccess: setSnippet,
  });

  const copy = async () => {
    if (!snippet) return;
    try {
      await navigator.clipboard.writeText(snippet.yaml);
      toast.success("Copied.");
    } catch {
      toast.error("Could not copy. Select the text and copy it.");
    }
  };

  return (
    <Dialog
      open={open}
      onOpenChange={(o) => {
        if (!o) setSnippet(null);
        onOpenChange(o);
      }}
    >
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>{snippet ? "Paste this into your project" : "Freshness policy"}</DialogTitle>
          <DialogDescription>{snippet ? "Nothing was saved. The policy takes effect when this change is merged and deployed." : `How late ${node.name} may be before it warns or fails. The policy is written in the project's YAML.`}</DialogDescription>
        </DialogHeader>
        {snippet ? (
          <div className="space-y-2">
            <p className="text-sm">
              {snippet.action === "replace" ? "Replace" : "Add"} in <span className="font-mono text-xs">{snippet.path}</span>
              {snippet.line ? <span className="text-muted-foreground"> (line {snippet.line})</span> : null}
            </p>
            <pre className="max-h-64 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs" data-testid="snippet-yaml">
              {snippet.yaml}
            </pre>
          </div>
        ) : (
          <div className="space-y-4">
            <div className="grid grid-cols-2 gap-4">
              <LimitField id="fresh-warn" label="Warn after" amount={warn} unit={warnUnit} onAmount={setWarn} onUnit={setWarnUnit} />
              <LimitField id="fresh-error" label="Error after" amount={err} unit={errUnit} onAmount={setErr} onUnit={setErrUnit} />
            </div>
            <div className="space-y-1">
              <Label htmlFor="fresh-measure">Measured from</Label>
              <Select value={measure} onValueChange={(v) => setMeasure(v as DbtFreshnessMeasure)}>
                <SelectTrigger id="fresh-measure">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {MEASURES.map((o) => (
                    <SelectItem key={o.value} value={o.value}>
                      {o.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            {needsColumn ? (
              <div className="space-y-1">
                <Label htmlFor="fresh-column">Column</Label>
                <Input id="fresh-column" value={column} onChange={(ev) => setColumn(ev.target.value)} />
              </div>
            ) : null}
            {problem ? (
              <p className="text-sm text-destructive" role="alert">
                {problem}
              </p>
            ) : null}
            {m.isError ? (
              <Alert variant="destructive">
                <AlertDescription>{m.error instanceof ApiError && m.error.status === 501 ? "Freshness policies cannot be built on this server yet." : (m.error as Error).message}</AlertDescription>
              </Alert>
            ) : null}
          </div>
        )}
        <DialogFooter>
          {snippet ? (
            <>
              <Button variant="outline" onClick={() => setSnippet(null)}>
                Back
              </Button>
              <Button onClick={() => void copy()}>Copy</Button>
            </>
          ) : (
            <>
              <Button variant="outline" onClick={() => onOpenChange(false)}>
                Cancel
              </Button>
              <Button disabled={!!problem || m.isPending} onClick={() => m.mutate()}>
                Show the YAML
              </Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
