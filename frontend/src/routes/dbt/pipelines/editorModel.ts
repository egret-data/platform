import type { DbtPipelineIssue, DbtPipelineSpec, DbtPipelineStepDto, DbtStepType } from "@/api/generated/model";

/** Pure helpers of the pipeline editor: no React, no network. */

export const STEP_LABEL: Record<string, string> = {
  "dbt.build": "dbt build",
  "dbt.run": "dbt run",
  "dbt.test": "dbt test",
  "dbt.seed": "dbt seed",
  "dbt.snapshot": "dbt snapshot",
  "dbt.source_freshness": "Source freshness",
  wait_asset: "Wait for asset",
  notify: "Notify",
};

export const isDbtStep = (t: string) => t.startsWith("dbt.");

const str = (v: unknown) => (typeof v === "string" ? v : "");

/** The one line under a step's name in the list. */
export function stepSummary(step: DbtPipelineStepDto): string {
  const p = step.params ?? {};
  if (step.type === "wait_asset") {
    const h = typeof p.timeout_s === "number" ? ` up to ${p.timeout_s % 3600 === 0 ? `${p.timeout_s / 3600} h` : `${Math.round(p.timeout_s / 60)} min`}` : "";
    return `${str(p.asset) || "no asset yet"}${h}`;
  }
  if (step.type === "notify") return str(p.channel) ? `Channel ${str(p.channel)}` : "No channel yet";
  const sel = str(p.select);
  const ex = str(p.exclude);
  return `${sel ? `select ${sel}` : "all models"}${ex ? `, exclude ${ex}` : ""}`;
}

/** A free step id like `build_2`, so a new step never collides with a name in use. */
export function uniqueStepId(type: DbtStepType | string, steps: DbtPipelineStepDto[]): string {
  const base = type.startsWith("dbt.") ? type.slice(4).replace("source_freshness", "freshness") : type.replace("_asset", "");
  const used = new Set(steps.map((s) => s.id));
  if (!used.has(base)) return base;
  for (let n = 2; ; n++) if (!used.has(`${base}_${n}`)) return `${base}_${n}`;
}

/** A new step that runs after the last one, with the params its type needs to be valid. */
export function newStep(type: DbtStepType, steps: DbtPipelineStepDto[]): DbtPipelineStepDto {
  const last = steps[steps.length - 1];
  const params = type === "wait_asset" ? { asset: "", timeout_s: 3600 } : type === "notify" ? { channel: "" } : {};
  return { id: uniqueStepId(type, steps), type, params, ...(last ? { after: [last.id] } : {}) };
}

export function setStep(spec: DbtPipelineSpec, index: number, patch: Partial<DbtPipelineStepDto>): DbtPipelineSpec {
  const old = spec.steps[index];
  if (!old) return spec;
  const next = { ...old, ...patch };
  const steps = spec.steps.map((s, i) => {
    if (i === index) return next;
    // Renaming a step keeps the steps that wait for it pointing at it.
    return patch.id && patch.id !== old.id && s.after?.includes(old.id) ? { ...s, after: s.after.map((a) => (a === old.id ? patch.id! : a)) } : s;
  });
  return { ...spec, steps };
}

export function setParam(spec: DbtPipelineSpec, index: number, key: string, value: unknown): DbtPipelineSpec {
  const params = { ...(spec.steps[index]?.params ?? {}) };
  if (value === "" || value === undefined) delete params[key];
  else params[key] = value;
  return setStep(spec, index, { params });
}

/** Removing a step also drops it from the `after` of the others, so no step waits for a ghost. */
export function removeStep(spec: DbtPipelineSpec, index: number): DbtPipelineSpec {
  const gone = spec.steps[index];
  if (!gone) return spec;
  return {
    ...spec,
    steps: spec.steps
      .filter((_, i) => i !== index)
      .map((s) => (s.after?.includes(gone.id) ? { ...s, after: s.after.filter((a) => a !== gone.id) } : s)),
  };
}

/** The step an issue points at: its `step_id`, else the index in a path like `steps[2].params.select`. */
export function issueStepIndex(issue: DbtPipelineIssue, spec: DbtPipelineSpec): number {
  if (issue.step_id) {
    const i = spec.steps.findIndex((s) => s.id === issue.step_id);
    if (i >= 0) return i;
  }
  const m = /^steps\[(\d+)\]/.exec(issue.path);
  const n = m ? Number(m[1]) : -1;
  return n >= 0 && n < spec.steps.length ? n : -1;
}

export const problemsText = (n: number) => (n === 0 ? "Valid" : n === 1 ? "1 problem" : `${n} problems`);

/** Where an issue is, for a person: the line in the code, else the step. */
export function issueWhere(issue: DbtPipelineIssue, spec: DbtPipelineSpec | null): string {
  if (issue.line) return `Line ${issue.line}`;
  const i = spec ? issueStepIndex(issue, spec) : -1;
  return i >= 0 && spec ? `Step ${spec.steps[i].id}` : "";
}

/** The steps that can run in parallel with each other: the same `after` set. Rows for the Design list. */
export function stepRows(steps: DbtPipelineStepDto[]): number[][] {
  const rows: number[][] = [];
  const key = (s: DbtPipelineStepDto) => [...(s.after ?? [])].sort().join(",");
  steps.forEach((s, i) => {
    const prev = rows[rows.length - 1];
    if (prev && key(steps[prev[0]]) === key(s) && key(s) !== "") prev.push(i);
    else rows.push([i]);
  });
  return rows;
}

/** A short line for the Triggers card. */
export function triggersText(spec: DbtPipelineSpec): { label: string; value: string }[] {
  const out: { label: string; value: string }[] = [];
  for (const t of spec.triggers ?? []) {
    if (t.kind === "schedule") out.push({ label: "Schedule", value: `${t.cron}, ${t.timezone}` });
    else out.push({ label: "Asset trigger", value: `${t.asset}, same partition` });
  }
  if (!(spec.triggers ?? []).length) out.push({ label: "Trigger", value: "Manual only" });
  out.push({ label: "Partition", value: spec.partition ? `Daily from ${spec.partition.start}, ${spec.partition.timezone}` : "Not partitioned" });
  out.push({ label: "Pool", value: spec.pool ?? "None" });
  return out;
}
