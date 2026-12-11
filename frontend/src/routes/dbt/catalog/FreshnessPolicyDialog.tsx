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
// The server writes a rule for a source measured from its load-time column only (`loaded_at_field`).
const MEASURE: DbtFreshnessMeasure = "loaded_at_field";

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
  const isSource = node.resource_type === "source";
  const measure = MEASURE;
  const [column, setColumn] = useState("");
  const [snippet, setSnippet] = useState<DbtFreshnessSnippet | null>(null);

  const w = limitSeconds(warn, warnUnit);
  const e = limitSeconds(err, errUnit);
  // Optional: the server uses the source's own `loaded_at_field` when it has one, and says so when it has none.
  const hasColumn = column.trim() !== "";
  const problem =
    w === "invalid" || e === "invalid"
      ? "A limit is a whole number above zero."
      : w === null && e === null
        ? "Set at least one limit."
        : w !== null && e !== null && w >= e
          ? "The warn limit must be shorter than the error limit."
          : null;

  const m = useMutation({
    mutationFn: async (): Promise<DbtFreshnessSnippet> => {
      const r = await dbtFreshnessSnippet(ws, projectId, { node: node.unique_id, warn_after_s: w as number | null, error_after_s: e as number | null, measure, ...(hasColumn ? { column: column.trim() } : {}) });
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
          <DialogDescription>{!isSource ? `Where a freshness rule can be set.` : snippet ? "Nothing was saved. The policy takes effect when this change is merged and deployed." : `How late ${node.name} may be before it warns or fails. The policy is written in the project's YAML.`}</DialogDescription>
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
        ) : !isSource ? (
          <p className="text-sm" data-testid="freshness-source-only">
            A freshness rule can be written for a source only, because it measures how late the data arrived from a load-time column. {node.name} is not a source. To get a warning when its data is late, set the rule on the source it reads from.
          </p>
        ) : (
          <div className="space-y-4">
            <div className="grid grid-cols-2 gap-4">
              <LimitField id="fresh-warn" label="Warn after" amount={warn} unit={warnUnit} onAmount={setWarn} onUnit={setWarnUnit} />
              <LimitField id="fresh-error" label="Error after" amount={err} unit={errUnit} onAmount={setErr} onUnit={setErrUnit} />
            </div>
            <div className="space-y-1">
              <Label htmlFor="fresh-column">Load-time column (optional)</Label>
              <Input id="fresh-column" value={column} onChange={(ev) => setColumn(ev.target.value)} />
              <p className="text-xs text-muted-foreground">How late is measured: from the newest value of this column. Leave it empty to use the column the source already names as its loaded_at_field.</p>
            </div>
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
              <Button disabled={!isSource || !!problem || m.isPending} onClick={() => m.mutate()}>
                Show the YAML
              </Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
