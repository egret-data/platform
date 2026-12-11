import { useState } from "react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ScrollX } from "@/components/ui/scroll-cue";
import { useDbtPreviewChangeRequest } from "@/api/generated/dbt/dbt";
import type { DbtCrPreviewDto, DbtPlanDto } from "@/api/generated/model";
import { Input } from "@/components/ui/input";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { dbtErrorKind, dbtErrorMessage, isPreviewSwitchedOff, PREVIEW_LIMIT_MESSAGE, PREVIEW_MAX_ROWS } from "@/components/dbt/dbtErrors";

const MASKED_HINT = "A column mask applies to you, so every value in this column shows as null. The stored data is not changed.";

const cell = (v: unknown) => (v === null || v === undefined ? "null" : typeof v === "object" ? JSON.stringify(v) : String(v));

/**
 * First rows of a model built in the change request's CI schema. Shown only to who the server says may
 * preview (`viewer_can.preview`); a refusal (`preview_forbidden`) says why in the server's words.
 */
export function PreviewPanel({ ws, projectId, n, plan, onSwitchedOff, initialModel }: { ws: string; projectId: string; n: number; plan: DbtPlanDto | undefined; onSwitchedOff?: () => void; initialModel?: string }) {
  const preview = useDbtPreviewChangeRequest();
  const models = (plan?.models ?? []).filter((m) => m.change !== "removed" && m.resource_type === "model");
  const [model, setModel] = useState<string>("");
  const chosen = model || (initialModel && models.some((m) => m.name === initialModel) ? initialModel : "") || models[0]?.name || "";
  const [result, setResult] = useState<DbtCrPreviewDto | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [rows, setRows] = useState("20");
  const maskedNames = result?.columns.filter((c) => c.masked).map((c) => c.name) ?? [];
  const limit = Number(rows);
  const limitOk = Number.isInteger(limit) && limit >= 1 && limit <= PREVIEW_MAX_ROWS;

  async function run() {
    setError(null);
    setResult(null);
    if (!limitOk) return;
    try {
      const r = await preview.mutateAsync({ workspace: ws, id: projectId, n, data: { model: chosen, limit } });
      if (r.status !== 200) throw new Error("Unexpected answer from the server.");
      setResult(r.data);
    } catch (e) {
      // Switched off on the server: the tab goes away, nothing is reported.
      if (isPreviewSwitchedOff(e)) onSwitchedOff?.();
      else setError(e);
    }
  }

  return (
    <section aria-labelledby="cr-preview" className="space-y-3" data-testid="cr-preview">
      <h2 id="cr-preview" className="text-base font-semibold">
        Preview
      </h2>
      {models.length === 0 ? (
        <p className="text-sm text-muted-foreground">There is no changed model to preview.</p>
      ) : (
        <div className="flex flex-wrap items-end gap-3">
          <div className="space-y-1">
            <Label htmlFor="cr-preview-model" className="text-xs text-muted-foreground">
              Model
            </Label>
            <Select value={chosen} onValueChange={(v) => v && setModel(v)}>
              <SelectTrigger id="cr-preview-model" className="w-64 font-mono">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {models.map((m) => (
                  <SelectItem key={m.unique_id} value={m.name}>
                    {m.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div className="space-y-1">
            <Label htmlFor="cr-preview-rows" className="text-xs text-muted-foreground">
              Rows
            </Label>
            <Input id="cr-preview-rows" type="number" inputMode="numeric" min={1} max={PREVIEW_MAX_ROWS} className="w-24" value={rows} onChange={(e) => setRows(e.target.value)} aria-invalid={!limitOk} aria-describedby={limitOk ? undefined : "cr-preview-rows-hint"} />
          </div>
          <Button variant="outline" size="sm" disabled={preview.isPending || !chosen || !limitOk} onClick={() => void run()}>
            {preview.isPending ? "Loading…" : "Show first rows"}
          </Button>
        </div>
      )}
      {!limitOk ? (
        <p id="cr-preview-rows-hint" className="text-xs text-destructive" data-testid="preview-limit-hint">
          {PREVIEW_LIMIT_MESSAGE}
        </p>
      ) : null}
      {error ? (
        <Alert variant="destructive" role="alert" data-testid="preview-error">
          <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
            <span>{dbtErrorMessage(error, "Could not load the preview.")}</span>
            {/* Trying again cannot fix a refusal, only a failure or a timeout. */}
            {dbtErrorKind(error) !== "preview_forbidden" ? (
              <Button variant="outline" size="sm" disabled={preview.isPending || !limitOk} onClick={() => void run()}>
                Try again
              </Button>
            ) : null}
          </AlertDescription>
        </Alert>
      ) : null}
      {result ? (
        <div className="space-y-2">
          <p className="text-sm text-muted-foreground">
            From schema <span className="font-mono">{result.schema}</span>
            {result.truncated ? `, first ${result.rows.length} rows` : `, ${result.rows.length} rows`}.
          </p>
          {maskedNames.length > 0 ? (
            <p className="text-sm text-muted-foreground" data-testid="preview-masked-note">
              {maskedNames.length === 1 ? `${maskedNames[0]} is masked for you` : `${maskedNames.join(", ")} are masked for you`}. {maskedNames.length === 1 ? "Its" : "Their"} values show as null.
            </p>
          ) : null}
          <ScrollX>
            <Table>
              <TableHeader>
                <TableRow>
                  {result.columns.map((c) => (
                    <TableHead key={c.name} title={c.type}>
                      {c.name}
                      {c.masked ? (
                        <Tooltip>
                          <TooltipTrigger asChild>
                            <button type="button" className="ml-2 rounded-sm border px-1.5 py-0.5 text-xs font-normal text-muted-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring" data-testid={`masked-${c.name}`} aria-label={`${c.name} is masked. ${MASKED_HINT}`}>
                              masked
                            </button>
                          </TooltipTrigger>
                          <TooltipContent className="max-w-xs">{MASKED_HINT}</TooltipContent>
                        </Tooltip>
                      ) : null}
                    </TableHead>
                  ))}
                </TableRow>
              </TableHeader>
              <TableBody>
                {result.rows.map((r, i) => (
                  <TableRow key={i}>
                    {r.map((v, j) => (
                      <TableCell key={j} className={`font-mono text-xs ${result.columns[j]?.masked ? "text-muted-foreground" : ""}`}>
                        {cell(v)}
                      </TableCell>
                    ))}
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </ScrollX>
        </div>
      ) : null}
    </section>
  );
}
