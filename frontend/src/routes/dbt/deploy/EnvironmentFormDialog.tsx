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
import { useControlPlaneSecretsList } from "@/api/generated/control-plane-secrets/control-plane-secrets";
import { DbtDeploymentType, type DbtEnvironmentDto } from "@/api/generated/model";
import { SECRET_BIND_FORBIDDEN_TEXT, dbtErrorKind, dbtErrorMessage, secretNotFoundVariables } from "@/components/dbt/dbtErrors";
import { fromRows, envVarNameProblem, fromSecretRows, secretVarProblem, toRows, toSecretRows, type EnvVarRow, type SecretRow } from "@/routes/dbt/deploy/envVars";
import { ENV_NAME_RE } from "@/routes/dbt/deploy/jobSteps";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";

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
  const [secretRows, setSecretRows] = useState<SecretRow[]>(toSecretRows(env?.secret_env));
  const [secretErrors, setSecretErrors] = useState<Record<string, string>>({});
  // The list of secrets is read only by someone who may bind them; without the right the
  // request would be refused and the form would say it could not load.
  const canBind = useWorkspacePermission()(["secret:use", "secret:read"]);
  const secrets = useControlPlaneSecretsList({ query: { enabled: canBind, retry: false } });
  const secretNames = (secrets.data?.status === 200 ? secrets.data.data : []).map((x) => x.name).sort();
  const [runAs, setRunAs] = useState(env?.run_as.principal ?? "");
  const [error, setError] = useState<string | null>(null);
  const busy = create.isPending || update.isPending;

  const nameBad = name !== "" && !ENV_NAME_RE.test(name);
  const setRow = (i: number, patch: Partial<EnvVarRow>) =>
    setRows((rs) => rs.map((r, j) => (j === i ? { ...r, ...patch } : r)));

  const setSecretRow = (i: number, patch: Partial<SecretRow>) => {
    setSecretRows((rs) => rs.map((r, j) => (j === i ? { ...r, ...patch } : r)));
    setSecretErrors({});
  };

  async function onSubmit(e: FormEvent) {
    e.preventDefault();
    setError(null);
    setSecretErrors({});
    if (!ENV_NAME_RE.test(name)) {
      setError("Name: lowercase letters, digits and _, starting with a letter, up to 32 characters.");
      return;
    }
    const { vars, error: varError } = fromRows(rows);
    if (varError) {
      setError(varError);
      return;
    }
    const { map: secretEnv, error: secretError } = fromSecretRows(secretRows);
    if (secretError) {
      setError(secretError);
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
            ...(JSON.stringify(secretEnv) !== JSON.stringify(env.secret_env ?? {}) ? { secret_env: secretEnv } : {}),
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
            ...(Object.keys(secretEnv).length ? { secret_env: secretEnv } : {}),
            ...(canSetRunAs && runAs.trim() ? { run_as: { principal: runAs.trim() } } : {}),
          },
        });
        toast.success("Environment created");
      }
      await qc.invalidateQueries({ queryKey: getDbtListEnvironmentsQueryKey(ws, projectId) });
      onClose();
    } catch (err) {
      const kind = dbtErrorKind(err);
      if (kind === "secret_bind_forbidden") setError(SECRET_BIND_FORBIDDEN_TEXT);
      else if (kind === "secret_not_found") {
        const bad = secretNotFoundVariables(err);
        const at: Record<string, string> = {};
        for (const r of secretRows) if (bad.includes(r.name.trim())) at[r.name.trim()] = `There is no secret called ${r.secret} in this workspace. Choose another.`;
        setSecretErrors(at);
        setError(Object.keys(at).length ? "Some secrets could not be found. See the lines marked below." : "A secret named here does not exist in this workspace.");
      } else setError(dbtErrorMessage(err, "Could not save the environment."));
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
          <fieldset className="space-y-2" data-testid="secret-env">
            <legend className="text-sm font-medium">Secrets</legend>
            <p className="text-xs text-muted-foreground">
              Pick a workspace secret for each variable. Runs read it as DBT_ENV_SECRET_&lt;NAME&gt;. Only the secret's name is kept here; its value is never shown. Needs the secret:use permission.
            </p>
            {secretRows.map((r, i) => {
              const problem = secretVarProblem(r.name) ?? secretErrors[r.name.trim()];
              const options = r.secret && !secretNames.includes(r.secret) ? [r.secret, ...secretNames] : secretNames;
              return (
                <div key={i} className="space-y-1">
                  <div className="flex items-center gap-2">
                    <Input
                      aria-label={`Secret variable ${i + 1} name`}
                      className="font-mono"
                      value={r.name}
                      aria-invalid={!!problem}
                      onChange={(e) => setSecretRow(i, { name: e.target.value })}
                      placeholder="NAME"
                    />
                    <Select value={r.secret} onValueChange={(v) => setSecretRow(i, { secret: v })}>
                      <SelectTrigger aria-label={`Secret ${i + 1}`} className="w-full" aria-invalid={!!secretErrors[r.name.trim()]}>
                        <SelectValue placeholder="Choose a secret" />
                      </SelectTrigger>
                      <SelectContent>
                        {options.map((n) => (
                          <SelectItem key={n} value={n}>
                            {n}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                    <Button type="button" variant="ghost" size="icon" aria-label={`Remove secret variable ${i + 1}`} onClick={() => setSecretRows((rs) => rs.filter((_, j) => j !== i))}>
                      <Trash2 className="h-4 w-4" />
                    </Button>
                  </div>
                  {problem ? <p className="text-xs text-destructive" data-testid="secret-row-error">{problem}</p> : null}
                </div>
              );
            })}
            {!canBind ? <p className="text-xs text-muted-foreground">{SECRET_BIND_FORBIDDEN_TEXT}</p> : null}
            {canBind && secrets.isError ? <p className="text-xs text-muted-foreground">The list of secrets could not be loaded. Close this window and try again.</p> : null}
            <Button type="button" variant="outline" size="sm" onClick={() => setSecretRows((rs) => [...rs, { name: "", secret: "" }])}>
              <Plus className="mr-1 h-4 w-4" /> Secret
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
