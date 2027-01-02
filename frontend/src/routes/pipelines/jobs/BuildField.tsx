import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { CircleCheck, TriangleAlert } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { ConfirmActionDialog } from "@/components/explore/ConfirmActionDialog";
import { dbtSelectorPreview } from "@/api/generated/dbt/dbt";
import { ApiError } from "@/api/client";
import { FieldIssue } from "./FieldIssue";
import { countText } from "./jobForm";
import { TEXTS } from "./jobTexts";

const DELAY_MS = 400;

function useSettled(value: string): string {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), DELAY_MS);
    return () => clearTimeout(timer);
  }, [value]);
  return settled;
}

async function count(ws: string, projectId: string, select?: string, exclude?: string) {
  const r = await dbtSelectorPreview(ws, projectId, { select, exclude });
  if (r.status !== 200) throw new ApiError(r.status, "Could not count the models.");
  return r.data;
}

/** "What to build": the selection, its count from the newest release, and "All models". */
export function BuildField({ ws, projectId, select, exclude, allModels, issue, onSelect, onAllModels, onLeave }: {
  ws: string;
  projectId: string;
  select: string;
  exclude: string;
  allModels: boolean;
  issue: string | undefined;
  onSelect: (select: string) => void;
  onAllModels: (all: boolean) => void;
  onLeave: () => void;
}) {
  const asked = useSettled(JSON.stringify([allModels ? "" : select.trim(), exclude.trim()]));
  const [askedSelect, askedExclude] = JSON.parse(asked) as [string, string];
  const matches = useQuery({
    queryKey: ["dbt", ws, "job-count", projectId, asked],
    enabled: !allModels && askedSelect !== "",
    retry: false,
    queryFn: () => count(ws, projectId, askedSelect, askedExclude || undefined),
  });
  const [confirm, setConfirm] = useState<{ total: number | null } | null>(null);

  async function askForAll() {
    const total = await count(ws, projectId).then((r) => r.count, () => null);
    setConfirm({ total });
  }

  const noRelease = matches.error instanceof ApiError && matches.error.status === 409;
  const shown = !allModels && askedSelect !== "" && select.trim() !== "";

  return (
    <div className="space-y-1.5">
      {allModels ? (
        <p className="text-sm font-medium">What to build</p>
      ) : (
        <Label htmlFor="job-select">What to build</Label>
      )}
      {allModels ? (
        <div className="flex flex-wrap items-center gap-2 text-sm">
          <span>All models. {TEXTS.seeds}</span>
          <Button type="button" variant="link" size="sm" className="h-auto p-0" onClick={() => onAllModels(false)}>
            Choose models instead
          </Button>
        </div>
      ) : (
        <div className="flex gap-2">
          <Input
            id="job-select"
            value={select}
            className="font-mono"
            autoComplete="off"
            spellCheck={false}
            onChange={(e) => onSelect(e.target.value)}
            onBlur={onLeave}
            aria-invalid={issue ? true : undefined}
            aria-describedby={issue ? "job-select-issue job-select-hint" : "job-select-hint"}
          />
          <Button type="button" variant="outline" onClick={() => void askForAll()}>
            All models
          </Button>
        </div>
      )}
      <FieldIssue id="job-select-issue" message={issue} />
      {!allModels && (
        <p id="job-select-hint" className="text-sm text-muted-foreground">
          {TEXTS.buildHint}
        </p>
      )}
      <div aria-live="polite" className="text-sm text-muted-foreground">
        {shown && matches.data && matches.data.count > 0 && (
          <p className="flex items-start gap-1.5">
            <CircleCheck className="mt-0.5 h-4 w-4 shrink-0 text-success" aria-hidden />
            <span className="min-w-0 break-all">{countText(matches.data)}</span>
          </p>
        )}
        {shown && matches.data?.count === 0 && (
          <p className="flex items-start gap-1.5 text-foreground">
            <TriangleAlert className="mt-0.5 h-4 w-4 shrink-0 text-highlight" aria-hidden />
            {countText(matches.data)}
          </p>
        )}
        {shown && noRelease && <p>{TEXTS.noRelease}</p>}
      </div>
      <ConfirmActionDialog
        open={confirm !== null}
        onOpenChange={(open) => { if (!open) setConfirm(null); }}
        title={confirm?.total == null ? "Build all models?" : `Build all ${confirm.total} models?`}
        description={TEXTS.seeds}
        confirmLabel="Build all"
        onConfirm={() => { setConfirm(null); onAllModels(true); }}
      />
    </div>
  );
}
