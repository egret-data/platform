import { useEffect, useMemo, useState } from "react";
import { useParams, useSearchParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { Copy, Plus, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectTrigger, SelectValue } from "@/components/ui/select";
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
  useDbtGetPolicy,
  useDbtListStepTypes,
} from "@/api/generated/dbt/dbt";
import type { DbtPipelineIssue, DbtPipelineRetry, DbtPipelineSpec, DbtPipelineStepDto, DbtStepType, DbtValidatePipelineResponse } from "@/api/generated/model";
import { dbtErrorKind, selectorPreviewProblem } from "@/components/dbt/dbtErrors";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { useUnsavedChangesWarning } from "@/lib/useUnsavedChangesWarning";
import { ApiError } from "@/api/client";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import {
  MAX_STEPS,
  STEP_LABEL,
  callProblem,
  takesSelector,
  keptParams,
  issueStepIndex,
  issueText,
  issueWhere,
  newStep,
  problemsText,
  syntaxPlace,
  removeStep,
  setParam,
  setStep,
  setStepRetry,
  stepRows,
  stepSummary,
  timeoutMinutes,
  triggersText,
  MIN_WAIT_MIN,
  MAX_WAIT_MIN,
} from "./editorModel";
import { RunOperationFields } from "./RunOperationFields";
import { RUN_OPERATION_PERMISSION, RUN_OPERATION_TYPE } from "./runOperationModel";
import { KindBadge, SchemaFields, TemplateHelp, TypeOptions } from "./StepKindParts";
import { NotifyFields } from "./NotifyFields";
import { defaultParams, kindOfType, rendersTemplates, type TypeItem } from "./stepKinds";

const DEBOUNCE_MS = 400;
const FALLBACK_TYPES: TypeItem[] = (["dbt.build", "dbt.run", "dbt.test", "dbt.seed", "dbt.snapshot", "dbt.source_freshness", "wait_asset", "notify"] as DbtStepType[]).map((type) => ({
  type,
  label: STEP_LABEL[type],
  kind: kindOfType(type)!,
  enabled: true,
}));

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
 * next step, so the buttons here are Copy YAML only. The count under Select is the real selector preview.
 */
export default function PipelineEditorPage() {
  const { workspace: ws = "", projectId = "", name = "" } = useParams();
  const can = useWorkspacePermission();
  const canEdit = can("dbt:develop");
  const loaded = useDbtGetPipeline(ws, projectId, name, undefined, { query: { retry: false } });
  const types = useDbtListStepTypes(ws, projectId, { query: { retry: false, staleTime: 60_000 } });
  const detail = loaded.data?.status === 200 ? loaded.data.data : undefined;

  // The tab and the step you are on live in the URL, so a reload or a shared link lands in the same place.
  const [sp, setSp] = useSearchParams();
  const tab: "design" | "code" = sp.get("tab") === "code" ? "code" : "design";
  const stepParam = sp.get("step");
  const setView = (next: { tab?: "design" | "code"; step?: string | null }) =>
    setSp(
      (prev) => {
        const q = new URLSearchParams(prev);
        if (next.tab === "code") q.set("tab", "code");
        else if (next.tab) q.delete("tab");
        if (next.step) q.set("step", next.step);
        else if (next.step === null) q.delete("step");
        return q;
      },
      { replace: true },
    );
  // Your edits; until you make one the form and the code show what the server sent.
  const [draft, setSpec] = useState<DbtPipelineSpec | null>(null);
  const [yamlDraft, setYaml] = useState<string | null>(null);
  const spec = draft ?? detail?.spec ?? null;
  const yaml = yamlDraft ?? detail?.source_yaml ?? "";
  const [yamlEdited, setYamlEdited] = useState(false);
  const selected = Math.max(0, spec?.steps.findIndex((s) => s.id === stepParam) ?? 0);
  /** A sentence about the last switch or copy that did not work; shown where you are looking. */
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useUnsavedChangesWarning(draft !== null || yamlEdited);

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
  const checkFailed = validate.isError;
  const result = checkFailed ? undefined : validate.data;
  const errors = result?.errors ?? [];
  const warnings = result?.warnings ?? [];
  const pending = body !== settled || validate.isFetching;
  const step = spec?.steps[selected];

  const policy = useDbtGetPolicy(ws, projectId, { query: { retry: false, staleTime: 60_000, enabled: step?.type === RUN_OPERATION_TYPE } });
  const allowedMacros = policy.data?.status === 200 ? policy.data.data.effective.run_operations ?? [] : null;
  const preview = useDebounced(step && takesSelector(step.type) ? { select: String(step.params?.select ?? ""), exclude: String(step.params?.exclude ?? "") } : null);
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
    if (!spec || busy) return;
    setNotice(null);
    if (!yamlEdited && draft) {
      setBusy(true);
      try {
        const r = await dbtConvertPipeline(ws, projectId, { spec });
        if (r.status !== 200 || !r.data.yaml) throw new Error("no yaml");
        setYaml(r.data.yaml);
      } catch (e) {
        setNotice(`${callProblem(e, "turn the form into code")} You are still in Design.`);
        return;
      } finally {
        setBusy(false);
      }
    }
    setView({ tab: "code" });
  }
  /** Back to Design: a YAML you changed is read into the form first; a syntax error keeps you in Code. */
  async function toDesign() {
    if (busy) return;
    setNotice(null);
    if (yamlEdited) {
      setBusy(true);
      try {
        const r = await dbtConvertPipeline(ws, projectId, { yaml });
        if (r.status !== 200 || !r.data.spec) throw new ApiError(422, "syntax");
        setSpec(r.data.spec);
        setYamlEdited(false);
        setView({ tab: "design", step: null });
      } catch (e) {
        const syntax = e instanceof ApiError && (e.status === 400 || e.status === 422);
        setNotice(syntax ? `The code has a syntax error${syntaxPlace(e.message)}. Fix it to go back to Design.` : `${callProblem(e, "read the code")} You are still in Code.`);
      } finally {
        setBusy(false);
      }
      return;
    }
    setView({ tab: "design" });
  }
  async function copy() {
    let text = yaml;
    if (tab === "design" && draft) {
      try {
        const r = await dbtConvertPipeline(ws, projectId, { spec: draft });
        if (r.status !== 200 || !r.data.yaml) throw new Error("no yaml");
        text = r.data.yaml;
      } catch (e) {
        setNotice(`${callProblem(e, "turn the form into YAML")} Nothing was copied.`);
        return;
      }
    }
    try {
      await navigator.clipboard.writeText(text);
      setNotice(null);
      toast.success("YAML copied");
    } catch {
      setNotice("Could not copy the YAML. Select it in Code and copy it by hand.");
    }
  }
  function jump(issue: DbtPipelineIssue) {
    if (issue.line) return void setView({ tab: "code" });
    const i = spec ? issueStepIndex(issue, spec) : -1;
    if (i >= 0 && spec) setView({ tab: "design", step: spec.steps[i].id });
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
  const back = { to: `/pipelines/${ws}/projects`, label: "Develop" };
  if (loaded.isError || !detail || !spec) {
    const kind = dbtErrorKind(loaded.error);
    return (
      <PageContainer>
        <DetailHeader back={back} title={name || "Pipeline"} />
        <Alert variant="destructive" data-testid="pipeline-error">
          <AlertDescription>
            {kind === "not_implemented"
              ? "Pipelines are not available on this server yet."
              : kind === "not_found"
                ? "This pipeline does not exist."
                : "Could not load this pipeline."}
          </AlertDescription>
        </Alert>
      </PageContainer>
    );
  }

  // Every type the server lists, switched-off ones too: the picker shows them with their reason.
  const typeList: TypeItem[] = types.data?.status === 200 ? types.data.data.items : FALLBACK_TYPES;
  // A person without the permission does not see the command to add; a step that is already there stays readable.
  const pickable = typeList.filter((t) => t.type !== RUN_OPERATION_TYPE || can(RUN_OPERATION_PERMISSION));
  /** A change from the form; `at` is the step to stay on (a rename moves the step's name in the URL). */
  const update = (next: DbtPipelineSpec, at = selected) => {
    setSpec(next);
    setNotice(null);
    const id = next.steps[at]?.id;
    if (id && id !== stepParam && (at > 0 || stepParam)) setView({ step: id });
  };
  const shown = result ? errors.length : 0;
  const rows = stepRows(spec.steps);
  const atMax = spec.steps.length >= MAX_STEPS;
  const copyWhy = !canEdit ? null : checkFailed ? "The check did not run, so the YAML is not ready to copy. Try again." : shown > 0 ? "Fix the problems first, then copy the YAML." : null;
  const dirty = draft !== null || yamlEdited;

  return (
    <PageContainer>
      <DetailHeader
        back={back}
        title={spec.name}
        description={spec.description ?? undefined}
        status={
          canEdit ? (
            <span data-testid="validation">
              <StatusBadge tone={pending ? "neutral" : checkFailed ? "highlight" : shown ? "destructive" : "success"}>
                {pending ? "Checking" : checkFailed ? "Could not check" : problemsText(shown)}
              </StatusBadge>
            </span>
          ) : undefined
        }
        actions={
          <span title={copyWhy ?? undefined} className="inline-block">
            <Button variant="outline" size="sm" onClick={() => void copy()} disabled={!!copyWhy} aria-describedby={copyWhy ? "copy-why" : undefined}>
              <Copy className="mr-1 h-4 w-4" /> Copy YAML
            </Button>
          </span>
        }
        meta={
          <span className="text-muted-foreground">
            {dirty ? "Your changes are only on this page. " : "Not saved anywhere yet. "}Copy the YAML into <span className="font-mono text-xs">{detail.path}</span> in Studio.
          </span>
        }
      />
      {copyWhy ? <p id="copy-why" className="mb-3 text-sm text-muted-foreground" data-testid="copy-why">{copyWhy}</p> : null}
      {notice ? <p className="mb-3 text-sm text-destructive" role="alert" data-testid="editor-problem">{notice}</p> : null}
      {!canEdit ? (
        <Alert className="mb-4" data-testid="pipeline-readonly">
          <AlertDescription>You can look at this pipeline. To change it you need the dbt:develop permission.</AlertDescription>
        </Alert>
      ) : detail.has_comments ? (
        <Alert className="mb-4" data-testid="pipeline-comments">
          <AlertDescription>This file has comments, and the form would drop them. Change it in Code.</AlertDescription>
        </Alert>
      ) : null}

      <Tabs value={tab} aria-busy={busy} onValueChange={(v) => { if (v !== tab) void (v === "code" ? toCode() : toDesign()); }}>
        <TabsList variant="underline">
          <TabsTrigger value="design" disabled={busy}>Design</TabsTrigger>
          <TabsTrigger value="code" disabled={busy}>{busy && tab === "design" ? "Preparing the code…" : "Code"}</TabsTrigger>
        </TabsList>

        <TabsContent value="design" className="mt-4">
          <div className="grid gap-4 lg:grid-cols-[minmax(0,1fr)_22rem]">
            <div className="space-y-4">
              <section className="rounded-lg border bg-card" aria-label="Steps">
                <div className="flex items-center justify-between gap-2 border-b px-4 py-3">
                  <h2 className="text-sm font-semibold">Steps</h2>
                  <span className="text-xs text-muted-foreground">Steps in a row do not wait for each other. For now they run one at a time.</span>
                </div>
                <ol className="space-y-3 p-4" data-testid="step-list">
                  {rows.map((row) => (
                    <li key={row.join("-")} className="flex flex-wrap justify-center gap-3">
                      {row.length > 1 ? <span className="sr-only">These steps do not wait for each other: {row.map((i) => spec.steps[i].id).join(", ")}.</span> : null}
                      {row.map((i) => {
                        const s = spec.steps[i];
                        const bad = errors.some((e) => issueStepIndex(e, spec) === i);
                        return (
                          <button
                            key={s.id + i}
                            type="button"
                            aria-pressed={selected === i}
                            onClick={() => setView({ step: s.id })}
                            className={`w-64 rounded-md border bg-background p-3 text-left text-sm hover:bg-accent ${selected === i ? "ring-2 ring-primary" : ""} ${bad ? "border-destructive" : ""}`}
                          >
                            <span className="flex items-center justify-between gap-2 text-xs text-muted-foreground">
                              <span className="truncate">{typeList.find((t) => t.type === s.type)?.label ?? STEP_LABEL[s.type] ?? s.type}</span>
                              {kindOfType(s.type) ? <KindBadge kind={kindOfType(s.type)!} /> : null}
                            </span>
                            <span className="block truncate font-mono font-semibold">{s.id}</span>
                            <span className="block truncate text-xs text-muted-foreground">{stepSummary(s)}</span>
                          </button>
                        );
                      })}
                    </li>
                  ))}
                </ol>
                {canEdit ? (
                  <div className="flex flex-wrap items-center gap-3 border-t p-3">
                    <span title={locked ? "This file has comments, and the form would drop them. Change it in Code." : atMax ? `A pipeline can have up to ${MAX_STEPS} steps.` : undefined}>
                    <Select
                      value=""
                      disabled={locked || atMax}
                      onValueChange={(t) => update({ ...spec, steps: [...spec.steps, newStep(t as DbtStepType, spec.steps, typeList.find((x) => x.type === t)?.params_schema)] }, spec.steps.length)}
                    >
                      <SelectTrigger className="w-48" aria-label="Add step">
                        <Plus className="mr-1 h-4 w-4" />
                        <SelectValue placeholder="Add step" />
                      </SelectTrigger>
                      <SelectContent>
                        <TypeOptions items={pickable} />
                      </SelectContent>
                    </Select>
                    </span>
                    {atMax ? <span className="text-xs text-muted-foreground" data-testid="max-steps">A pipeline can have up to {MAX_STEPS} steps.</span> : null}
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
                      <dd className="font-mono text-xs leading-5" title={r.title}>{r.value}</dd>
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
                  ws={ws}
                  pickable={pickable}
                  allowedMacros={allowedMacros}
                  issues={[...errors, ...warnings].filter((e) => issueStepIndex(e, spec) === selected)}
                  matches={matches}
                  onChange={(next) => update(next)}
                  onRemove={() => update(removeStep(spec, selected), Math.max(0, selected - 1))}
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
              setNotice(null);
            }}
            className="min-h-[24rem] font-mono text-xs"
          />
        </TabsContent>
      </Tabs>

      {canEdit && checkFailed && !pending ? (
        <p className="mt-4 rounded-lg border bg-card px-4 py-3 text-sm" role="alert" data-testid="check-problem">
          {callProblem(validate.error, "check the pipeline")}{" "}
          <button type="button" className="underline underline-offset-2" onClick={() => void validate.refetch()}>Try again</button>
        </p>
      ) : null}
      {canEdit && (errors.length > 0 || warnings.length > 0) ? (
        <section className="mt-4 rounded-lg border bg-card" aria-label="Problems" data-testid="problems">
          <h2 className="border-b px-4 py-3 text-sm font-semibold">{errors.length ? problemsText(errors.length) : "Notes"}</h2>
          <ul className="divide-y text-sm">
            {[...errors.map((e) => ({ e, warn: false })), ...warnings.map((e) => ({ e, warn: true }))].map(({ e, warn }, i) => (
              <li key={`${e.code}-${e.path}-${i}`}>
                <button type="button" onClick={() => jump(e)} className="flex w-full items-baseline gap-3 px-4 py-2 text-left hover:bg-accent">
                  <span className={`shrink-0 text-xs font-medium ${warn ? "text-muted-foreground" : "text-destructive"}`}>{warn ? "Note" : "Problem"}</span>
                  <span className="flex-1">{issueText(e)}</span>
                  {(() => {
                    const where = issueWhere(e, spec);
                    return where ? (
                      <span className="max-w-72 shrink-0 truncate text-xs text-muted-foreground" title={where}>
                        {where}
                      </span>
                    ) : null;
                  })()}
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
  spec, index, locked, typeList, ws, pickable, allowedMacros, issues, matches, onChange, onRemove,
}: {
  spec: DbtPipelineSpec;
  index: number;
  locked: boolean;
  typeList: TypeItem[];
  ws: string;
  pickable: TypeItem[];
  allowedMacros: string[] | null;
  issues: DbtPipelineIssue[];
  matches: { data?: { count: number; models: { name: string }[]; truncated: boolean }; isError: boolean; isFetching: boolean; error?: unknown };
  onChange: (s: DbtPipelineSpec) => void;
  onRemove: () => void;
}) {
  const s = spec.steps[index];
  const p = s.params ?? {};
  const field = (key: string) => issues.find((i) => i.path.endsWith(`.params.${key}`));
  // The command you picked and have not confirmed yet, when switching would clear settings you filled in.
  const [switchTo, setSwitchTo] = useState<DbtStepType | null>(null);
  const text = (key: string, label: string, hint?: string, placeholder?: string, serverMessage?: string) => (
    <div className="space-y-1.5">
      <Label htmlFor={`f-${key}`}>{label}</Label>
      <Input id={`f-${key}`} value={String(p[key] ?? "")} disabled={locked} placeholder={placeholder} className="font-mono text-xs"
        aria-invalid={!!field(key) || !!serverMessage} aria-describedby={field(key) || serverMessage || hint ? `f-${key}-msg` : undefined}
        onChange={(e) => onChange(setParam(spec, index, key, e.target.value))} />
      {field(key) ? <p id={`f-${key}-msg`} className="text-xs text-destructive">{issueText(field(key)!)}</p> : serverMessage ? <p id={`f-${key}-msg`} className="text-xs text-destructive" data-testid={`${key}-selector-error`}>{serverMessage}</p> : hint ? <p id={`f-${key}-msg`} className="text-xs text-muted-foreground">{hint}</p> : null}
    </div>
  );
  function pickType(t: DbtStepType) {
    if (t === s.type) return;
    const kept = keptParams(s.type, t, p);
    const lost = Object.keys(p).filter((k) => !(k in kept));
    if (lost.length > 0) setSwitchTo(t);
    else onChange(setStep(spec, index, { type: t, params: { ...defaultParams(schemaOf(t)), ...kept } }));
  }
  const schemaOf = (t: string) => typeList.find((x) => x.type === t)?.params_schema;
  const typeIssue = issues.find((i) => i.path === "type" || i.path.endsWith(".type"));
  const generated = /^(sql|http|wait|script)\./.test(s.type);
  const others = spec.steps.filter((_, i) => i !== index);
  const idIssue = issues.find((i) => i.path.endsWith(".id"));
  const afterIssue = issues.find((i) => i.path.endsWith(".after"));
  const m = matches.data;
  // A refused preview: a 422 that names Select or Exclude goes next to that box, every other refusal on the count line.
  const problem = matches.isError ? selectorPreviewProblem(matches.error, (e) => callProblem(e, "count the models")) : null;
  const loading = matches.isFetching || (!m && !problem);

  return (
    <div className="space-y-4 p-4">
      <div className="flex items-center justify-between gap-2">
        <h2 className="truncate font-mono text-sm font-semibold">{s.id}</h2>
        {kindOfType(s.type) ? <KindBadge kind={kindOfType(s.type)!} /> : <span className="text-xs text-muted-foreground">{STEP_LABEL[s.type] ?? s.type}</span>}
      </div>
      <div className="space-y-1.5">
        <Label htmlFor="f-id">Name</Label>
        <Input id="f-id" value={s.id} disabled={locked} className="font-mono text-xs" aria-invalid={!!idIssue} aria-describedby={idIssue ? "f-id-msg" : undefined}
          onChange={(e) => onChange(setStep(spec, index, { id: e.target.value }))} />
        {idIssue ? <p id="f-id-msg" className="text-xs text-destructive">{issueText(idIssue)}</p> : null}
      </div>
      <div className="space-y-1.5">
        <Label htmlFor="f-type">Command</Label>
        <Select value={s.type} disabled={locked} onValueChange={(t) => pickType(t as DbtStepType)}>
          <SelectTrigger id="f-type" aria-invalid={!!typeIssue} aria-describedby={typeIssue ? "f-type-msg" : undefined}><SelectValue /></SelectTrigger>
          <SelectContent>
            <TypeOptions items={typeList.filter((t) => pickable.includes(t) || t.type === s.type)} />
          </SelectContent>
        </Select>
        {typeIssue ? <p id="f-type-msg" className="text-xs text-destructive" data-testid="type-error">{issueText(typeIssue)}</p> : null}
        {switchTo ? (
          <div className="space-y-2 rounded-md border border-destructive/50 p-2 text-xs" role="alert" data-testid="switch-type">
            <p>Changing to {STEP_LABEL[switchTo] ?? switchTo} clears what you filled in here ({Object.keys(p).filter((k) => !(k in keptParams(s.type, switchTo, p))).join(", ")}).</p>
            <div className="flex gap-2">
              <Button size="sm" variant="destructive" onClick={() => { onChange(setStep(spec, index, { type: switchTo, params: { ...newStep(switchTo, spec.steps, schemaOf(switchTo)).params, ...keptParams(s.type, switchTo, p) } })); setSwitchTo(null); }}>Change and clear</Button>
              <Button size="sm" variant="outline" onClick={() => setSwitchTo(null)}>Keep {STEP_LABEL[s.type] ?? s.type}</Button>
            </div>
          </div>
        ) : null}
      </div>

      {takesSelector(s.type) ? (
        <>
          {text("select", "Select", undefined, "e.g. tag:marts+", !loading && problem?.where === "select" ? problem.text : undefined)}
          <p className={`-mt-2 text-xs ${!loading && problem?.where === "line" ? "text-destructive" : "text-muted-foreground"}`} data-testid="selector-matches" aria-live="polite" aria-busy={loading}>
            {loading ? "Counting…" : problem ? (problem.where === "line" ? problem.text : `Fix the ${problem.where} to see the count.`) : m ? `Matches ${m.count} ${m.count === 1 ? "model" : "models"}${m.truncated ? ` (showing the first ${m.models.length})` : ""}.` : "Counting…"}
          </p>
          {m && m.models.length > 0 ? (
            <div className="-mt-2 flex flex-wrap gap-1">
              {m.models.slice(0, 6).map((x) => (<span key={x.name} className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs">{x.name}</span>))}
              {m.count > 6 ? <span className="px-1 text-xs text-muted-foreground">+{m.count - 6} more</span> : null}
            </div>
          ) : null}
          {text("exclude", "Exclude", undefined, "e.g. tag:slow", !loading && problem?.where === "exclude" ? problem.text : undefined)}
        </>
      ) : null}
      {s.type === "wait_asset" ? (
        <>
          {text("asset", "Asset", "The step starts when this asset is ready.", "e.g. raw_orders")}
          <WaitMinutes seconds={Number(p.timeout_s ?? 3600)} locked={locked} issue={field("timeout_s") ? issueText(field("timeout_s")!) : undefined} onSeconds={(sec) => onChange(setParam(spec, index, "timeout_s", sec))} />
          <div className="space-y-1.5">
            <div className="flex items-center gap-2">
              <Checkbox
                id="f-soft-fail"
                checked={p.soft_fail === true}
                disabled={locked}
                onCheckedChange={(on) => onChange(setParam(spec, index, "soft_fail", on === true ? true : undefined))}
              />
              <Label htmlFor="f-soft-fail">Skip the rest if this times out</Label>
            </div>
            {field("soft_fail") ? <p className="text-xs text-destructive">{issueText(field("soft_fail")!)}</p> : null}
          </div>
        </>
      ) : null}
      {rendersTemplates(s.type) ? <TemplateHelp type={s.type} /> : null}
      {generated ? <SchemaFields key={s.type} schema={schemaOf(s.type)} params={p} locked={locked} issues={issues} onParam={(k, v) => onChange(setParam(spec, index, k, v))} /> : null}
      {s.type === RUN_OPERATION_TYPE ? (
        <RunOperationFields params={p} locked={locked} issues={issues} allowedMacros={allowedMacros} onParams={(next) => onChange(setStep(spec, index, { params: next }))} />
      ) : null}
      {s.type === "notify" ? (
        <NotifyFields
          params={p}
          locked={locked}
          issues={issues}
          ws={ws}
          onParams={(next) => onChange(setStep(spec, index, { params: next }))}
        />
      ) : null}

      <RetryFields spec={spec} index={index} step={s} locked={locked} issues={issues} onChange={onChange} />

      {others.length > 0 ? (
        <fieldset className="space-y-1.5" aria-describedby="f-after-msg">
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
          {afterIssue ? <p id="f-after-msg" className="text-xs text-destructive">{issueText(afterIssue)}</p> : <p id="f-after-msg" className="text-xs text-muted-foreground">None ticked: it starts with the first steps.</p>}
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

/** The Retry group of the step form: the step's own retry policy, or empty to use the pipeline default. */
function RetryFields({
  spec, index, step, locked, issues, onChange,
}: {
  spec: DbtPipelineSpec;
  index: number;
  step: DbtPipelineStepDto;
  locked: boolean;
  issues: DbtPipelineIssue[];
  onChange: (s: DbtPipelineSpec) => void;
}) {
  const retry = step.retry ?? undefined;
  const issueFor = (key: string) => issues.find((i) => i.path.endsWith(`.retry.${key}`));
  const setRetry = (next: DbtPipelineRetry | undefined) =>
    onChange({ ...spec, steps: spec.steps.map((item, i) => (i === index ? setStepRetry(item, next) : item)) });
  const update = (patch: Partial<DbtPipelineRetry>) => {
    if (retry) setRetry({ ...retry, ...patch });
  };
  const attemptsIssue = issueFor("attempts");
  const delayIssue = issueFor("delay_s");
  const backoffIssue = issueFor("backoff");
  const maxIssue = issueFor("max_delay_s");
  const delay = retry?.delay_s ?? 60;
  const grow = retry?.backoff === "exponential";
  const disabled = locked || !retry;
  const firstHint = "Enter Retries first to override the pipeline default.";
  // Each numeric box keeps what you typed for as long as you type; an out-of-range draft is held
  // back from the model and leaving the box shows the saved value again (like WaitMinutes).
  const [attemptsTyped, setAttemptsTyped] = useState<string | null>(null);
  const [delayTyped, setDelayTyped] = useState<string | null>(null);
  const [maxTyped, setMaxTyped] = useState<string | null>(null);
  const savedAttempts = retry ? String(retry.attempts) : "";
  const attemptsRaw = attemptsTyped ?? savedAttempts;
  const attemptsBad = attemptsTyped !== null && attemptsRaw !== "" && !(Number.isInteger(Number(attemptsRaw)) && Number(attemptsRaw) >= 0 && Number(attemptsRaw) <= 5);
  const attemptsMsg = attemptsBad ? "Enter a whole number from 0 to 5." : attemptsIssue ? issueText(attemptsIssue) : "0 to 5. Empty uses the pipeline default.";
  const savedDelay = retry ? String(delay) : "";
  const delayRaw = delayTyped ?? savedDelay;
  const delayBad = delayTyped !== null && !(delayRaw !== "" && Number.isInteger(Number(delayRaw)) && Number(delayRaw) >= 1 && Number(delayRaw) <= 3600);
  const delayMsg = delayBad ? "Enter a whole number from 1 to 3600." : delayIssue ? issueText(delayIssue) : "1 to 3600 seconds (default 60).";
  const savedMax = retry?.max_delay_s != null ? String(retry.max_delay_s) : "";
  const maxRaw = maxTyped ?? savedMax;
  const maxBad = maxTyped !== null && maxRaw !== "" && !(Number.isInteger(Number(maxRaw)) && Number(maxRaw) >= delay && Number(maxRaw) <= 86400);
  const maxMsg = maxBad ? `Enter a whole number from ${delay} to 86400.` : maxIssue ? issueText(maxIssue) : `At least ${delay}, at most 86400 seconds.`;

  return (
    <fieldset className="space-y-3">
      <legend className="text-sm font-medium">Retry</legend>
      <div className="grid grid-cols-2 gap-3">
        <div className="space-y-1.5">
          <Label htmlFor="f-retry-attempts">Retries</Label>
          <Input
            id="f-retry-attempts"
            type="number"
            inputMode="numeric"
            min={0}
            max={5}
            step={1}
            disabled={locked}
            value={attemptsRaw}
            placeholder="Pipeline default"
            aria-invalid={!!attemptsBad || !!attemptsIssue}
            aria-describedby="f-retry-attempts-msg"
            onChange={(e) => {
              const raw = e.target.value;
              setAttemptsTyped(raw);
              if (raw === "") {
                setDelayTyped(null);
                setMaxTyped(null);
                return setRetry(undefined);
              }
              const n = Number(raw);
              if (Number.isInteger(n) && n >= 0 && n <= 5) setRetry(retry ? { ...retry, attempts: n } : { attempts: n });
            }}
            onBlur={() => setAttemptsTyped(null)}
          />
          <p id="f-retry-attempts-msg" className={`text-xs ${attemptsBad || attemptsIssue ? "text-destructive" : "text-muted-foreground"}`}>
            {attemptsMsg}
          </p>
        </div>
        <div className="space-y-1.5">
          <Label htmlFor="f-retry-delay">Wait (seconds)</Label>
          <Input
            id="f-retry-delay"
            type="number"
            inputMode="numeric"
            min={1}
            max={3600}
            step={1}
            disabled={disabled}
            value={delayRaw}
            placeholder="60"
            title={!retry ? firstHint : undefined}
            aria-invalid={!!delayBad || !!delayIssue}
            aria-describedby="f-retry-delay-msg"
            onChange={(e) => {
              const raw = e.target.value;
              setDelayTyped(raw);
              const n = Number(raw);
              if (raw !== "" && Number.isInteger(n) && n >= 1 && n <= 3600) update({ delay_s: n });
            }}
            onBlur={() => setDelayTyped(null)}
          />
          <p id="f-retry-delay-msg" className={`text-xs ${delayBad || delayIssue ? "text-destructive" : "text-muted-foreground"}`}>
            {delayMsg}
          </p>
        </div>
      </div>
      <div className="space-y-1.5">
        <div className="flex items-center gap-2 text-sm">
          <Checkbox
            id="f-retry-grow"
            checked={grow}
            disabled={disabled}
            title={!retry ? firstHint : undefined}
            aria-describedby={backoffIssue ? "f-retry-backoff-msg" : undefined}
            onCheckedChange={(on) => {
              if (!retry) return;
              setMaxTyped(null);
              const next: DbtPipelineRetry = { ...retry, backoff: on ? "exponential" : "constant" };
              if (!on) delete next.max_delay_s;
              setRetry(next);
            }}
          />
          <Label htmlFor="f-retry-grow">Grow wait</Label>
        </div>
        {backoffIssue ? <p id="f-retry-backoff-msg" className="text-xs text-destructive">{issueText(backoffIssue)}</p> : null}
      </div>
      {grow && retry ? (
        <div className="space-y-1.5">
          <Label htmlFor="f-retry-max">Longest wait (seconds)</Label>
          <Input
            id="f-retry-max"
            type="number"
            inputMode="numeric"
            min={delay}
            max={86400}
            step={1}
            disabled={locked}
            value={maxRaw}
            placeholder={String(delay)}
            aria-invalid={!!maxBad || !!maxIssue}
            aria-describedby="f-retry-max-msg"
            onChange={(e) => {
              const raw = e.target.value;
              setMaxTyped(raw);
              const n = Number(raw);
              if (raw !== "" && Number.isInteger(n) && n >= delay && n <= 86400) update({ max_delay_s: n });
            }}
            onBlur={() => setMaxTyped(null)}
          />
          <p id="f-retry-max-msg" className={`text-xs ${maxBad || maxIssue ? "text-destructive" : "text-muted-foreground"}`}>
            {maxMsg}
          </p>
        </div>
      ) : null}
    </fieldset>
  );
}

/**
 * The wait for an asset, in minutes (the API takes 60 s to 48 h). You can type freely; a value out of range
 * is held back and says why, and leaving the box shows the saved value again.
 */
function WaitMinutes({ seconds, locked, issue, onSeconds }: { seconds: number; locked: boolean; issue?: string; onSeconds: (s: number) => void }) {
  const [typed, setTyped] = useState<string | null>(null);
  const saved = timeoutMinutes(seconds);
  const n = typed === null ? saved : Number(typed);
  const bad = typed !== null && !(Number.isInteger(n) && n >= MIN_WAIT_MIN && n <= MAX_WAIT_MIN);
  const msg = bad ? `Enter a whole number from ${MIN_WAIT_MIN} to ${MAX_WAIT_MIN} (48 hours).` : issue;
  return (
    <div className="space-y-1.5">
      <Label htmlFor="f-timeout">Wait up to (minutes)</Label>
      <Input
        id="f-timeout"
        type="number"
        min={MIN_WAIT_MIN}
        max={MAX_WAIT_MIN}
        step={1}
        disabled={locked}
        value={typed ?? String(saved)}
        aria-invalid={!!msg}
        aria-describedby="f-timeout-msg"
        onChange={(e) => {
          setTyped(e.target.value);
          const v = Number(e.target.value);
          if (e.target.value !== "" && Number.isInteger(v) && v >= MIN_WAIT_MIN && v <= MAX_WAIT_MIN) onSeconds(v * 60);
        }}
        onBlur={() => setTyped(null)}
      />
      <p id="f-timeout-msg" className={`text-xs ${msg ? "text-destructive" : "text-muted-foreground"}`}>{msg ?? "From 1 minute to 48 hours (2880)."}</p>
    </div>
  );
}
