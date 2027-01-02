import { useState, type FormEvent, type ReactNode } from "react";
import { useNavigate } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";

import { useAdminWorkspacesListWs } from "@/api/generated/admin-workspaces/admin-workspaces";
import { useAirflowCreateInstance } from "@/api/generated/airflow/airflow";
import type { AirflowInstance, AirflowOptions, AirflowTier } from "@/api/generated/model";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { errorText } from "@/lib/errorText";
import { errorCode, errorStatus } from "@/lib/httpStatus";
import { invalidateAirflow } from "./airflowQueries";
import { TIER_TEXT } from "./airflowTexts";

const NAME_MAX = 40;
const NAME_PATTERN = /^[a-z0-9]([a-z0-9-]*[a-z0-9])?$/;

type Field = "Used for" | "Namespace" | "Name" | "Tasks at the same time";
const FIELD_OF_CODE: Record<string, Field> = {
  airflow_tier_exists: "Used for",
  airflow_namespace_in_use: "Namespace",
  airflow_namespace_not_listed: "Namespace",
  airflow_name_in_use: "Name",
};
/** `details.field` of a 400, as the server names the values of the request. */
const FIELD_OF_VALUE: Record<string, Field> = {
  tier: "Used for",
  namespace: "Namespace",
  name: "Name",
  max_task_pods: "Tasks at the same time",
};

/** Where a refused create is said, and in which words; without a field it is said under the form. */
function refusal(err: unknown): { field?: Field; message: string } {
  const message = errorText(err, "Could not create the instance.");
  const code = errorCode(err) ?? "";
  if (Object.hasOwn(FIELD_OF_CODE, code)) return { field: FIELD_OF_CODE[code], message };
  const value = errorStatus(err) === 400 ? (err as { body?: { details?: { field?: unknown } } }).body?.details?.field : undefined;
  if (typeof value !== "string" || !Object.hasOwn(FIELD_OF_VALUE, value)) return { message };
  // At the field, the server's "invalid input: <name>:" in front says nothing new.
  const words = message.replace(`invalid input: ${value}: `, "");
  return { field: FIELD_OF_VALUE[value], message: words.charAt(0).toUpperCase() + words.slice(1) };
}

/** `<slug>-prod|dev` inside the name's rules, with a number when the name is taken. */
export function suggestName(slug: string, tier: AirflowTier, taken: readonly string[]): string {
  const base = slug.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
  const suffix = tier === "production" ? "prod" : "dev";
  const build = (end: string) => {
    const head = base.slice(0, NAME_MAX - end.length - 1).replace(/-+$/, "");
    return head ? `${head}-${end}` : end;
  };
  let name = build(suffix);
  for (let n = 2; taken.includes(name); n++) name = build(`${suffix}-${n}`);
  return name;
}

function Row({ field, id, label, hint, error, children }: { field: string; id: string; label: string; hint?: ReactNode; error?: string; children: ReactNode }) {
  return (
    <div data-field={field} className="grid content-start gap-1.5">
      <Label id={`${id}-label`} htmlFor={id}>
        {label}
      </Label>
      {children}
      {hint ? <p className="text-xs text-muted-foreground">{hint}</p> : null}
      {error ? (
        <p role="alert" className="text-xs text-destructive">
          {error}
        </p>
      ) : null}
    </div>
  );
}

export function CreateInstanceDialog({ options, instances, onClose }: { options: AirflowOptions; instances: AirflowInstance[]; onClose: () => void }) {
  const navigate = useNavigate();
  const qc = useQueryClient();
  const create = useAirflowCreateInstance();
  const wsQ = useAdminWorkspacesListWs(undefined, { query: { retry: false } });
  const workspaces = wsQ.data?.status === 200 ? wsQ.data.data.filter((w) => w.status === "active") : [];
  const live = instances.filter((i) => i.phase !== "deleted");
  const free = options.namespaces.filter((n) => !live.some((i) => i.namespace === n));

  const [workspaceId, setWorkspaceId] = useState("");
  const [tier, setTier] = useState<AirflowTier>("production");
  const [tasks, setTasks] = useState(String(options.max_task_pods));
  const [namespace, setNamespace] = useState("");
  const [typedName, setTypedName] = useState<string>();
  const [failure, setFailure] = useState<{ field?: Field; message: string }>();

  const workspace = workspaces.find((w) => w.id === workspaceId) ?? workspaces[0];
  const chosenNamespace = free.includes(namespace) ? namespace : (free[0] ?? "");
  const suggested = workspace ? suggestName(workspace.slug, tier, live.map((i) => i.name)) : "";
  const name = typedName ?? suggested;
  const taken = !!workspace && live.some((i) => i.workspace_id === workspace.id && i.tier === tier);
  const count = Number(tasks);
  const tasksOk = /^\d+$/.test(tasks) && count >= 1 && count <= options.max_task_pods;
  const nameOk = name.length <= NAME_MAX && NAME_PATTERN.test(name);
  const ready = !!workspace && !!chosenNamespace && !taken && tasksOk && nameOk && !create.isPending;
  const errorAt = (field: Field) => (failure?.field === field ? failure.message : undefined);
  const change = <T,>(set: (v: T) => void) => (v: T) => {
    setFailure(undefined);
    set(v);
  };

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!ready) return;
    setFailure(undefined);
    try {
      const res = await create.mutateAsync({
        data: { name, workspace_id: workspace.id, tier, namespace: chosenNamespace, max_task_pods: count },
      });
      invalidateAirflow(qc);
      if ("id" in res.data) navigate(`/control-plane/airflow/${res.data.id}`);
    } catch (err) {
      setFailure(refusal(err));
      // Someone else took the tier or the namespace: read the list again.
      invalidateAirflow(qc);
    }
  }

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Create an Airflow instance</DialogTitle>
          <DialogDescription>It runs the pipelines of one workspace.</DialogDescription>
        </DialogHeader>
        <form onSubmit={submit} className="grid gap-4" noValidate>
          <Row field="Workspace" id="airflow-ws" label="Workspace" error={wsQ.isError ? errorText(wsQ.error, "Could not load the workspaces.") : undefined}>
            <Select value={workspace?.id ?? ""} onValueChange={change(setWorkspaceId)}>
              <SelectTrigger id="airflow-ws" className="w-full" aria-labelledby="airflow-ws-label">
                <SelectValue placeholder="Choose a workspace" />
              </SelectTrigger>
              <SelectContent>
                {workspaces.map((w) => (
                  <SelectItem key={w.id} value={w.id}>
                    {w.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Row>
          <Row field="Used for" id="airflow-tier" label="Used for" hint="A workspace has at most one of each." error={errorAt("Used for")}>
            <div role="group" aria-labelledby="airflow-tier-label" className="grid grid-cols-2 gap-2">
              {(Object.keys(TIER_TEXT) as AirflowTier[]).map((t) => (
                <Button key={t} type="button" variant={tier === t ? "default" : "outline"} aria-pressed={tier === t} onClick={() => change(setTier)(t)}>
                  {TIER_TEXT[t]}
                </Button>
              ))}
            </div>
          </Row>
          <div className="grid gap-4 sm:grid-cols-2">
            <Row
              field="Tasks at the same time"
              id="airflow-tasks"
              label="Tasks at the same time"
              hint={`At most ${options.max_task_pods} on this cluster.`}
              error={tasksOk ? errorAt("Tasks at the same time") : `Enter a whole number from 1 to ${options.max_task_pods}.`}
            >
              <Input id="airflow-tasks" type="number" min={1} max={options.max_task_pods} value={tasks} aria-invalid={!tasksOk || !!errorAt("Tasks at the same time")} onChange={(e) => change(setTasks)(e.target.value)} />
            </Row>
            <Row field="Namespace" id="airflow-ns" label="Namespace" hint="Chosen for you; change it if needed." error={errorAt("Namespace")}>
              <Select value={chosenNamespace} onValueChange={change(setNamespace)}>
                <SelectTrigger id="airflow-ns" className="w-full" aria-labelledby="airflow-ns-label">
                  <SelectValue placeholder="No free namespace" />
                </SelectTrigger>
                <SelectContent>
                  {free.map((n) => (
                    <SelectItem key={n} value={n}>
                      {n}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Row>
          </div>
          {failure?.field === "Name" || typedName !== undefined ? (
            <Row
              field="Name"
              id="airflow-name"
              label="Name"
              hint={`Lowercase letters, digits and hyphens inside, at most ${NAME_MAX}.`}
              error={errorAt("Name") ?? (nameOk ? undefined : "This name is not allowed.")}
            >
              <Input id="airflow-name" value={name} maxLength={NAME_MAX} aria-invalid={!nameOk || !!errorAt("Name")} onChange={(e) => change(setTypedName)(e.target.value)} />
            </Row>
          ) : null}
          {free.length === 0 ? (
            <Alert variant="destructive">
              <AlertDescription>
                <p>
                  No namespace is free. Add one to <code>airflow.namespaces</code> in the Helm values.
                </p>
              </AlertDescription>
            </Alert>
          ) : taken ? (
            <Alert>
              <AlertDescription>{`${workspace.name} already has a ${TIER_TEXT[tier].toLowerCase()} instance.`}</AlertDescription>
            </Alert>
          ) : workspace ? (
            <p className="rounded-md bg-muted p-3 text-sm break-words">
              Egret creates <b className="break-all">{name}</b> with its own database, keys and log folder. It runs all the time, also when
              no pipeline runs.
            </p>
          ) : null}
          {failure && !failure.field ? (
            <Alert variant="destructive">
              <AlertDescription>{failure.message}</AlertDescription>
            </Alert>
          ) : null}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={!ready}>
              Create instance
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
