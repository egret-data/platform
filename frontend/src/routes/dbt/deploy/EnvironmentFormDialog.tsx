import { useState, type FormEvent } from "react";
import { Plus, Trash2 } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import {
  getDbtListEnvironmentsQueryKey,
  useDbtCreateEnvironment,
  useDbtUpdateEnvironment,
} from "@/api/generated/dbt/dbt";
import { DbtDeploymentType, type DbtEnvironmentDto } from "@/api/generated/model";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { fromRows, envVarNameProblem, toRows, type EnvVarRow } from "@/routes/dbt/deploy/envVars";
import { ENV_NAME_RE } from "@/routes/dbt/deploy/jobSteps";

/** Create (no `env`) or edit one deployment environment. */
export function EnvironmentFormDialog({
  ws,
  projectId,
  env,
  canSetRunAs,
  onClose,
}: {
  ws: string;
  projectId: string;
  env: DbtEnvironmentDto | null;
  canSetRunAs: boolean;
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const create = useDbtCreateEnvironment();
  const update = useDbtUpdateEnvironment();
  const [name, setName] = useState(env?.name ?? "");
  const [type, setType] = useState<DbtDeploymentType>(env?.deployment_type ?? DbtDeploymentType.staging);
  const [gitRef, setGitRef] = useState(env?.git_ref ?? "");
  const [catalog, setCatalog] = useState(env?.target_catalog ?? "");
  const [schema, setSchema] = useState(env?.target_schema ?? "");
  const [dbtVersion, setDbtVersion] = useState(env?.dbt_version ?? "");
  const [rows, setRows] = useState<EnvVarRow[]>(toRows(env?.env_vars));
  const [runAs, setRunAs] = useState(env?.run_as.principal ?? "");
  const [error, setError] = useState<string | null>(null);
  const busy = create.isPending || update.isPending;

  const nameBad = name !== "" && !ENV_NAME_RE.test(name);
  const setRow = (i: number, patch: Partial<EnvVarRow>) =>
    setRows((rs) => rs.map((r, j) => (j === i ? { ...r, ...patch } : r)));

  async function onSubmit(e: FormEvent) {
    e.preventDefault();
    setError(null);
    if (!ENV_NAME_RE.test(name)) {
      setError("Name: lowercase letters, digits and _, starting with a letter, up to 32 characters.");
      return;
    }
    const { vars, error: varError } = fromRows(rows);
    if (varError) {
      setError(varError);
      return;
    }
    try {
      if (env) {
        await update.mutateAsync({
          workspace: ws,
          id: projectId,
          env: env.id,
          data: {
            name,
            deployment_type: type,
            git_ref: gitRef.trim() || null,
            clear_git_ref: gitRef.trim() === "" && env.git_ref != null ? true : null,
            target_catalog: catalog.trim(),
            target_schema: schema.trim(),
            dbt_version: dbtVersion.trim() || null,
            env_vars: vars,
            ...(canSetRunAs && runAs.trim() !== env.run_as.principal ? { run_as: { principal: runAs.trim() } } : {}),
          },
        });
        toast.success("Environment saved");
      } else {
        await create.mutateAsync({
          workspace: ws,
          id: projectId,
          data: {
            name,
            deployment_type: type,
            git_ref: gitRef.trim() || null,
            target_catalog: catalog.trim(),
            target_schema: schema.trim(),
            dbt_version: dbtVersion.trim() || null,
            env_vars: vars,
            ...(canSetRunAs && runAs.trim() ? { run_as: { principal: runAs.trim() } } : {}),
          },
        });
        toast.success("Environment created");
      }
      await qc.invalidateQueries({ queryKey: getDbtListEnvironmentsQueryKey(ws, projectId) });
      onClose();
    } catch (err) {
      setError(dbtErrorMessage(err, "Could not save the environment."));
    }
  }

  return (
    <Dialog open onOpenChange={(o) => (!o ? onClose() : undefined)}>
      <DialogContent className="max-h-[90vh] max-w-xl overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{env ? `Edit ${env.name}` : "New environment"}</DialogTitle>
          <DialogDescription>
            Jobs run in a deployment environment: it fixes the branch, where models are built and which variables dbt sees.
          </DialogDescription>
        </DialogHeader>
        <form onSubmit={onSubmit} className="space-y-4" noValidate>
          <div className="space-y-1.5">
            <Label htmlFor="env-name">Name</Label>
            <Input id="env-name" value={name} onChange={(e) => setName(e.target.value)} aria-invalid={nameBad} autoFocus />
            <p className={nameBad ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>
              Lowercase letters, digits and _, starting with a letter, up to 32 characters.
            </p>
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="env-type">Type</Label>
            <Select value={type} onValueChange={(v) => setType(v as DbtDeploymentType)}>
              <SelectTrigger id="env-type" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={DbtDeploymentType.staging}>Staging</SelectItem>
                <SelectItem value={DbtDeploymentType.production}>Production (one per project)</SelectItem>
              </SelectContent>
            </Select>
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="env-ref">Git ref</Label>
            <Input id="env-ref" value={gitRef} onChange={(e) => setGitRef(e.target.value)} placeholder="Project's default branch" />
            <p className="text-xs text-muted-foreground">A branch, tag or commit SHA the jobs check out. Leave empty for the default branch.</p>
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div className="space-y-1.5">
              <Label htmlFor="env-catalog">Target catalog</Label>
              <Input id="env-catalog" value={catalog} onChange={(e) => setCatalog(e.target.value)} placeholder="e.g. analytics" />
              <p className="text-xs text-muted-foreground">The engine catalog this environment builds models into.</p>
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="env-schema">Target schema</Label>
              <Input id="env-schema" value={schema} onChange={(e) => setSchema(e.target.value)} placeholder="e.g. prod" />
              <p className="text-xs text-muted-foreground">The schema inside that catalog, unless a model sets its own.</p>
            </div>
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="env-dbt">dbt version</Label>
            <Input id="env-dbt" value={dbtVersion} onChange={(e) => setDbtVersion(e.target.value)} placeholder="Project's dbt version" />
          </div>
          <fieldset className="space-y-2">
            <legend className="text-sm font-medium">Environment variables</legend>
            <p className="text-xs text-muted-foreground">
              Plain values dbt can read with env_var(). They are visible to anyone who can see this environment, so keep secrets out.
            </p>
            {rows.map((r, i) => {
              const problem = envVarNameProblem(r.name);
              return (
                <div key={i} className="space-y-1">
                  <div className="flex items-center gap-2">
                    <Input
                      aria-label={`Variable ${i + 1} name`}
                      className="font-mono"
                      value={r.name}
                      aria-invalid={!!problem}
                      onChange={(e) => setRow(i, { name: e.target.value })}
                      placeholder="NAME"
                    />
                    <Input
                      aria-label={`Variable ${i + 1} value`}
                      value={r.value}
                      onChange={(e) => setRow(i, { value: e.target.value })}
                      placeholder="value"
                    />
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      aria-label={`Remove variable ${i + 1}`}
                      onClick={() => setRows((rs) => rs.filter((_, j) => j !== i))}
                    >
                      <Trash2 className="h-4 w-4" />
                    </Button>
                  </div>
                  {problem ? <p className="text-xs text-destructive">{problem}</p> : null}
                </div>
              );
            })}
            <Button type="button" variant="outline" size="sm" onClick={() => setRows((rs) => [...rs, { name: "", value: "" }])}>
              <Plus className="mr-1 h-4 w-4" /> Variable
            </Button>
          </fieldset>
          <div className="space-y-1.5">
            <Label htmlFor="env-runas">Run as</Label>
            {canSetRunAs ? (
              <Input id="env-runas" value={runAs} onChange={(e) => setRunAs(e.target.value)} className="font-mono" placeholder="Created by egret" />
            ) : (
              <p id="env-runas" className="font-mono text-sm">
                {env?.run_as.principal ?? "Created by egret when you save"}
              </p>
            )}
            <p className="text-xs text-muted-foreground">
              Jobs run as this engine principal, not as the person who made them. It decides which data the jobs can reach
              {canSetRunAs ? "." : "; changing it needs the dbt:environment:set_run_as permission."}
            </p>
          </div>
          {error ? (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          ) : null}
          <DialogFooter className="sticky bottom-0 -mx-6 -mb-6 border-t bg-background px-6 py-3">
            <Button type="button" variant="outline" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={busy}>
              {env ? "Save" : "Create"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
