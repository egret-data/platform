import { useEffect, useMemo, useState } from "react";
import { useParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { Copy, Plus, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { StatusBadge } from "@/components/ui/status-badge";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Textarea } from "@/components/ui/textarea";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { PageContainer } from "@/components/layout/PageContainer";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import {
  dbtConvertPipeline,
  dbtSelectorPreview,
  dbtValidatePipeline,
  useDbtGetPipeline,
  useDbtListStepTypes,
} from "@/api/generated/dbt/dbt";
import type { DbtPipelineIssue, DbtPipelineSpec, DbtStepType, DbtValidatePipelineResponse } from "@/api/generated/model";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import {
  STEP_LABEL,
  isDbtStep,
  issueStepIndex,
  issueWhere,
  newStep,
  problemsText,
  removeStep,
  setParam,
  setStep,
  stepRows,
  stepSummary,
  triggersText,
} from "./editorModel";

const DEBOUNCE_MS = 400;
const FALLBACK_TYPES = Object.keys(STEP_LABEL) as DbtStepType[];

function useDebounced<T>(value: T, ms = DEBOUNCE_MS): T {
  const [v, setV] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => setV(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

/**
 * The pipeline editor (`dbt:develop` to change, `dbt:read` to look): Design (steps, one form per step)
 * and Code (the YAML). Every change is checked by `validate` after a short pause; the problems list
 * names the step or the line. It does not save yet: the write path (branch + change request) is the
 * next step, so the buttons here are Copy YAML only. The P4.4 routes are 501 stubs; this runs on the mock.
 */
export default function PipelineEditorPage() {
  const { workspace: ws = "", projectId = "", name = "" } = useParams();
  const can = useWorkspacePermission();
  const canEdit = can("dbt:develop");
  const loaded = useDbtGetPipeline(ws, projectId, name, undefined, { query: { retry: false } });
  const types = useDbtListStepTypes(ws, projectId, { query: { retry: false, staleTime: 60_000 } });
  const detail = loaded.data?.status === 200 ? loaded.data.data : undefined;

  const [tab, setTab] = useState<"design" | "code">("design");
  // Your edits; until you make one the form and the code show what the server sent.
  const [draft, setSpec] = useState<DbtPipelineSpec | null>(null);
  const [yamlDraft, setYaml] = useState<string | null>(null);
  const spec = draft ?? detail?.spec ?? null;
  const yaml = yamlDraft ?? detail?.source_yaml ?? "";
  const [yamlEdited, setYamlEdited] = useState(false);
  const [selected, setSelected] = useState(0);
  const [syntax, setSyntax] = useState<string | null>(null);

  const locked = !canEdit || !!detail?.has_comments;
  // What `validate` checks: the YAML while you type in Code, the form otherwise.
  const body = useMemo(() => (tab === "code" && yamlEdited ? { yaml } : spec ? { spec } : null), [tab, yamlEdited, yaml, spec]);
  const settled = useDebounced(body);
  const validate = useQuery({
    queryKey: ["dbt", "pipeline-validate", ws, projectId, settled],
    enabled: canEdit && !!settled,
    retry: false,
    queryFn: async () => {
      const r = await dbtValidatePipeline(ws, projectId, settled!);
      if (r.status !== 200) throw new Error("validate failed");
      return r.data as DbtValidatePipelineResponse;
    },
  });
  const result = validate.data;
  const errors = result?.errors ?? [];
  const warnings = result?.warnings ?? [];
  const pending = body !== settled || validate.isFetching;
  const step = spec?.steps[selected];

  const preview = useDebounced(step && isDbtStep(step.type) ? { select: String(step.params?.select ?? ""), exclude: String(step.params?.exclude ?? "") } : null);
  const matches = useQuery({
    queryKey: ["dbt", "pipeline-selector", ws, projectId, preview],
    enabled: !!preview && (canEdit || can("dbt:read")),
    retry: false,
    queryFn: async () => {
      const r = await dbtSelectorPreview(ws, projectId, { select: preview!.select || undefined, exclude: preview!.exclude || undefined });
      if (r.status !== 200) throw new Error("preview failed");
      return r.data;
    },
  });

  async function toCode() {
    if (!spec) return;
    if (!yamlEdited) {
      const r = await dbtConvertPipeline(ws, projectId, { spec });
      if (r.status === 200 && r.data.yaml) setYaml(r.data.yaml);
    }
    setTab("code");
  }
  /** Back to Design: a YAML you changed is read into the form first; a syntax error keeps you in Code. */
  async function toDesign() {
    if (yamlEdited) {
      const r = await dbtConvertPipeline(ws, projectId, { yaml }).catch(() => null);
      if (!r || r.status !== 200 || !r.data.spec) {
        setSyntax("The code has a syntax error. Fix it to go back to Design.");
        return;
      }
      setSpec(r.data.spec);
      setSelected(0);
      setYamlEdited(false);
    }
    setSyntax(null);
    setTab("design");
  }
  async function copy() {
    try {
      let text = yaml;
      if (tab === "design" && spec) {
        const r = await dbtConvertPipeline(ws, projectId, { spec });
        if (r.status === 200 && r.data.yaml) text = r.data.yaml;
      }
      await navigator.clipboard.writeText(text);
      toast.success("YAML copied");
    } catch {
      toast.error("Could not copy the YAML.");
    }
  }
  function jump(issue: DbtPipelineIssue) {
    if (issue.line) return void setTab("code");
    const i = spec ? issueStepIndex(issue, spec) : -1;
    if (i >= 0) {
      setTab("design");
      setSelected(i);
    }
  }

  if (loaded.isLoading) {
    return (
      <PageContainer>
        <ListSkeleton rows={6} cols={2} />
      </PageContainer>
    );
  }
  if (loaded.isError && isForbidden(loaded.error)) {
    return <Forbidden reason={refusalReason(loaded.error, "You need the dbt:read permission to see this pipeline.")} />;
  }
  const back = { to: `/explore/${ws}/dbt`, label: "Develop" };
  if (loaded.isError || !detail || !spec) {
    const kind = dbtErrorKind(loaded.error);
    return (
      <PageContainer>
        <DetailHeader back={back} title={name || "Pipeline"} />
        <Alert variant="destructive" data-testid="pipeline-error">
          <AlertDescription>
            {kind === "not_implemented"
              ? "Pipelines are not available on this server yet."
              : kind === "not_found" || (loaded.data && loaded.data.status === 404)
                ? "This pipeline does not exist."
                : "Could not load this pipeline."}
          </AlertDescription>
        </Alert>
      </PageContainer>
    );
  }

  const typeList: { type: DbtStepType; label: string }[] =
    types.data?.status === 200 ? types.data.data.items.map((t) => ({ type: t.type, label: t.label })) : FALLBACK_TYPES.map((t) => ({ type: t, label: STEP_LABEL[t] }));
  const update = (next: DbtPipelineSpec) => setSpec(next);
  const shown = result ? errors.length : 0;
  const rows = stepRows(spec.steps);

  return (
    <PageContainer>
      <DetailHeader
        back={back}
        title={spec.name}
        description={spec.description ?? undefined}
        status={
          canEdit ? (
            <span data-testid="validation">
              <StatusBadge tone={pending ? "neutral" : shown ? "destructive" : "success"}>{pending ? "Checking" : problemsText(shown)}</StatusBadge>
            </span>
          ) : undefined
        }
        actions={
          <Button variant="outline" size="sm" onClick={() => void copy()} disabled={canEdit && shown > 0}>
            <Copy className="mr-1 h-4 w-4" /> Copy YAML
          </Button>
        }
        meta={<span className="text-muted-foreground">Not saved anywhere yet. Copy the YAML into <span className="font-mono text-xs">{detail.path}</span> in Studio.</span>}
      />
      {!canEdit ? (
        <Alert className="mb-4" data-testid="pipeline-readonly">
          <AlertDescription>You can look at this pipeline. To change it you need the dbt:develop permission.</AlertDescription>
        </Alert>
      ) : detail.has_comments ? (
        <Alert className="mb-4" data-testid="pipeline-comments">
          <AlertDescription>This file has comments, and the form would drop them. Change it in Code.</AlertDescription>
        </Alert>
      ) : null}

      <Tabs value={tab} onValueChange={(v) => void (v === "code" ? toCode() : toDesign())}>
        <TabsList variant="underline">
          <TabsTrigger value="design">Design</TabsTrigger>
          <TabsTrigger value="code">Code</TabsTrigger>
        </TabsList>

        <TabsContent value="design" className="mt-4">
          <div className="grid gap-4 lg:grid-cols-[minmax(0,1fr)_22rem]">
            <div className="space-y-4">
              <section className="rounded-lg border bg-card" aria-label="Steps">
                <div className="flex items-center justify-between gap-2 border-b px-4 py-3">
                  <h2 className="text-sm font-semibold">Steps</h2>
                  <span className="text-xs text-muted-foreground">Steps in a row run in parallel</span>
                </div>
                <ol className="space-y-3 p-4" data-testid="step-list">
                  {rows.map((row) => (
                    <li key={row.join("-")} className="flex flex-wrap justify-center gap-3">
                      {row.map((i) => {
                        const s = spec.steps[i];
                        const bad = errors.some((e) => issueStepIndex(e, spec) === i);
                        return (
                          <button
                            key={s.id + i}
                            type="button"
                            aria-pressed={selected === i}
                            onClick={() => setSelected(i)}
                            className={`w-64 rounded-md border bg-background p-3 text-left text-sm hover:bg-accent ${selected === i ? "ring-2 ring-primary" : ""} ${bad ? "border-destructive" : ""}`}
                          >
                            <span className="block text-xs text-muted-foreground">{STEP_LABEL[s.type] ?? s.type}</span>
                            <span className="block truncate font-mono font-semibold">{s.id}</span>
                            <span className="block truncate text-xs text-muted-foreground">{stepSummary(s)}</span>
                          </button>
                        );
                      })}
                    </li>
                  ))}
                </ol>
                {canEdit ? (
                  <div className="border-t p-3">
                    <Select
                      value=""
                      disabled={locked || spec.steps.length >= 30}
                      onValueChange={(t) => {
                        update({ ...spec, steps: [...spec.steps, newStep(t as DbtStepType, spec.steps)] });
                        setSelected(spec.steps.length);
                      }}
                    >
                      <SelectTrigger className="w-48" aria-label="Add step">
                        <Plus className="mr-1 h-4 w-4" />
                        <SelectValue placeholder="Add step" />
                      </SelectTrigger>
                      <SelectContent>
                        {typeList.map((t) => (
                          <SelectItem key={t.type} value={t.type}>{t.label}</SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                ) : null}
              </section>

              <section className="rounded-lg border bg-card" aria-label="Triggers and partition">
                <div className="border-b px-4 py-3">
                  <h2 className="text-sm font-semibold">Triggers and partition</h2>
                  <p className="text-xs text-muted-foreground">Change these in Code.</p>
                </div>
                <dl className="divide-y text-sm">
                  {triggersText(spec).map((r, i) => (
                    <div key={r.label + i} className="grid grid-cols-[9rem_1fr] gap-2 px-4 py-2">
                      <dt className="text-muted-foreground">{r.label}</dt>
                      <dd className="font-mono text-xs leading-5">{r.value}</dd>
                    </div>
                  ))}
                </dl>
              </section>
            </div>

            <section className="h-fit rounded-lg border bg-card" aria-label="Step">
              {step ? (
                <StepForm
                  key={selected}
                  spec={spec}
                  index={selected}
                  locked={locked}
                  typeList={typeList}
                  issues={errors.filter((e) => issueStepIndex(e, spec) === selected)}
                  matches={matches}
                  onChange={update}
                  onRemove={() => {
                    update(removeStep(spec, selected));
                    setSelected(Math.max(0, selected - 1));
                  }}
                />
              ) : (
                <p className="p-4 text-sm text-muted-foreground" data-testid="no-steps">Add the first step.</p>
              )}
            </section>
          </div>
        </TabsContent>

        <TabsContent value="code" className="mt-4">
          <Textarea
            aria-label="Pipeline YAML"
            value={yaml}
            readOnly={!canEdit}
            spellCheck={false}
            onChange={(e) => {
              setYaml(e.target.value);
              setYamlEdited(true);
              setSyntax(null);
            }}
            className="min-h-[24rem] font-mono text-xs"
          />
          {syntax ? <p className="mt-2 text-sm text-destructive" role="alert">{syntax}</p> : null}
        </TabsContent>
      </Tabs>

      {canEdit && (errors.length > 0 || warnings.length > 0) ? (
        <section className="mt-4 rounded-lg border bg-card" aria-label="Problems" data-testid="problems">
          <h2 className="border-b px-4 py-3 text-sm font-semibold">{errors.length ? problemsText(errors.length) : "Notes"}</h2>
          <ul className="divide-y text-sm">
            {[...errors.map((e) => ({ e, warn: false })), ...warnings.map((e) => ({ e, warn: true }))].map(({ e, warn }, i) => (
              <li key={`${e.code}-${e.path}-${i}`}>
                <button type="button" onClick={() => jump(e)} className="flex w-full items-baseline gap-3 px-4 py-2 text-left hover:bg-accent">
                  <span className={`shrink-0 text-xs font-medium ${warn ? "text-muted-foreground" : "text-destructive"}`}>{warn ? "Note" : "Problem"}</span>
                  <span className="flex-1">{e.message}</span>
                  <span className="shrink-0 text-xs text-muted-foreground">{issueWhere(e, spec)}</span>
                </button>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
    </PageContainer>
  );
}

function StepForm({
  spec, index, locked, typeList, issues, matches, onChange, onRemove,
}: {
  spec: DbtPipelineSpec;
  index: number;
  locked: boolean;
  typeList: { type: DbtStepType; label: string }[];
  issues: DbtPipelineIssue[];
  matches: { data?: { count: number; models: { name: string }[]; truncated: boolean }; isError: boolean; isFetching: boolean };
  onChange: (s: DbtPipelineSpec) => void;
  onRemove: () => void;
}) {
  const s = spec.steps[index];
  const p = s.params ?? {};
  const field = (key: string) => issues.find((i) => i.path.endsWith(`.params.${key}`));
  const text = (key: string, label: string, hint?: string, placeholder?: string) => (
    <div className="space-y-1.5">
      <Label htmlFor={`f-${key}`}>{label}</Label>
      <Input id={`f-${key}`} value={String(p[key] ?? "")} disabled={locked} placeholder={placeholder} className="font-mono text-xs"
        aria-invalid={!!field(key)} onChange={(e) => onChange(setParam(spec, index, key, e.target.value))} />
      {field(key) ? <p className="text-xs text-destructive">{field(key)!.message}</p> : hint ? <p className="text-xs text-muted-foreground">{hint}</p> : null}
    </div>
  );
  const others = spec.steps.filter((_, i) => i !== index);
  const idIssue = issues.find((i) => i.path.endsWith(".id"));
  const afterIssue = issues.find((i) => i.path.endsWith(".after"));
  const m = matches.data;

  return (
    <div className="space-y-4 p-4">
      <div className="flex items-center justify-between gap-2">
        <h2 className="truncate font-mono text-sm font-semibold">{s.id}</h2>
        <span className="text-xs text-muted-foreground">{STEP_LABEL[s.type] ?? s.type}</span>
      </div>
      <div className="space-y-1.5">
        <Label htmlFor="f-id">Name</Label>
        <Input id="f-id" value={s.id} disabled={locked} className="font-mono text-xs" aria-invalid={!!idIssue}
          onChange={(e) => onChange(setStep(spec, index, { id: e.target.value }))} />
        {idIssue ? <p className="text-xs text-destructive">{idIssue.message}</p> : null}
      </div>
      <div className="space-y-1.5">
        <Label htmlFor="f-type">Command</Label>
        <Select value={s.type} disabled={locked} onValueChange={(t) => onChange(setStep(spec, index, { type: t as DbtStepType, params: {} }))}>
          <SelectTrigger id="f-type"><SelectValue /></SelectTrigger>
          <SelectContent>
            {typeList.map((t) => (<SelectItem key={t.type} value={t.type}>{t.label}</SelectItem>))}
          </SelectContent>
        </Select>
      </div>

      {isDbtStep(s.type) ? (
        <>
          {text("select", "Select", undefined, "e.g. tag:marts+")}
          <p className="-mt-2 text-xs text-muted-foreground" data-testid="selector-matches">
            {matches.isError ? "Cannot count the models yet." : m ? `Matches ${m.count} ${m.count === 1 ? "model" : "models"}${m.truncated ? " or more" : ""}.` : "Counting…"}
          </p>
          {m && m.models.length > 0 ? (
            <div className="-mt-2 flex flex-wrap gap-1">
              {m.models.slice(0, 6).map((x) => (<span key={x.name} className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs">{x.name}</span>))}
              {m.count > 6 ? <span className="px-1 text-xs text-muted-foreground">+{m.count - 6} more</span> : null}
            </div>
          ) : null}
          {text("exclude", "Exclude", undefined, "e.g. tag:slow")}
        </>
      ) : null}
      {s.type === "wait_asset" ? (
        <>
          {text("asset", "Asset", "The step starts when this asset is ready.", "e.g. raw_orders")}
          <div className="space-y-1.5">
            <Label htmlFor="f-timeout">Wait up to (hours)</Label>
            <Input id="f-timeout" type="number" min={1} max={48} disabled={locked} value={Math.round(Number(p.timeout_s ?? 3600) / 3600)}
              onChange={(e) => onChange(setParam(spec, index, "timeout_s", Math.max(1, Number(e.target.value) || 1) * 3600))} />
          </div>
        </>
      ) : null}
      {s.type === "notify" ? (
        <>
          {text("channel", "Channel", undefined, "e.g. #data-alerts")}
          {text("message", "Message")}
        </>
      ) : null}

      {others.length > 0 ? (
        <fieldset className="space-y-1.5">
          <legend className="text-sm font-medium">Runs after</legend>
          {others.map((o) => (
            <label key={o.id} className="flex items-center gap-2 text-sm">
              <Checkbox
                checked={s.after?.includes(o.id) ?? false}
                disabled={locked}
                onCheckedChange={(on) => {
                  const cur = s.after ?? [];
                  const after = on ? [...cur, o.id] : cur.filter((a) => a !== o.id);
                  onChange(setStep(spec, index, { after }));
                }}
              />
              <span className="font-mono text-xs">{o.id}</span>
            </label>
          ))}
          {afterIssue ? <p className="text-xs text-destructive">{afterIssue.message}</p> : <p className="text-xs text-muted-foreground">None ticked: it starts with the first steps.</p>}
        </fieldset>
      ) : null}

      {!locked ? (
        <Button variant="outline" size="sm" onClick={onRemove}>
          <Trash2 className="mr-1 h-4 w-4" /> Remove step
        </Button>
      ) : null}
    </div>
  );
}
