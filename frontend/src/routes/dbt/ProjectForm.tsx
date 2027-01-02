import { useState, type FormEvent } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { useAuth } from "@/auth/useAuth";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { ConfirmDeleteDialog } from "@/components/ui/confirm-delete-dialog";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import {
  getDbtGetProjectQueryKey,
  getDbtListProjectsQueryKey,
  useDbtCreateProject,
  useDbtDeleteProject,
  useDbtGetProject,
  useDbtListGitSecrets,
  useDbtTestProjectConnection,
  useDbtUpdateProject,
} from "@/api/generated/dbt/dbt";
import { useAirflowListWorkspaceInstances } from "@/api/generated/airflow/airflow";
import type { DbtTestConnectionResponse } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { useDatabases } from "@/api/databases";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden } from "@/routes/Forbidden";
import { GitSecretActions } from "@/routes/dbt/GitSecretActions";
import { dbtErrorKind, dbtErrorMessage, GIT_HOST_CHANGE_FORBIDDEN, GIT_SECRET_FORBIDDEN, GIT_SECRET_LOCKED, PERSONAL_SCHEMA_UNSUPPORTED_TEXT, WAP_UNSUPPORTED_ENGINE_TEXT } from "@/components/dbt/dbtErrors";
import { engineLabel, isDbtSupportedEngine, supportsPersonalSchema, supportsWriteAuditPublish } from "@/components/dbt/engineSupport";

const NO_SECRET = "__none__";

/** Shown in the delete box: from #979 a project delete removes every user's working copy. */
export const DELETE_WARNING =
  "Deleting this project also deletes every user's working copy, including uncommitted changes and commits that were not pushed. This cannot be undone.";

/** Host and port of a repository URL, `null` when it does not parse (scp-style `git@host:path` included). */
function hostOf(url: string): string | null {
  const t = url.trim();
  try {
    return new URL(t).host.toLowerCase();
  } catch {
    return /^[^@\s]+@([^:\s]+):/.exec(t)?.[1]?.toLowerCase() ?? null;
  }
}

/** Create (`/dbt/new`) and edit (`/dbt/:id/settings`) — `dbt:manage` only. */
export default function ProjectForm() {
  const { workspace: ws = "", projectId } = useParams();
  const editing = projectId !== undefined;
  const navigate = useNavigate();
  const qc = useQueryClient();
  const can = useWorkspacePermission();
  const { me } = useAuth();
  // The bind right: secret:use here, or the Platform secret:read (platform_admin holds both).
  // Unknown while `me` has not loaded, so the picker is only locked on the server's own word.
  const bindLocked =
    !!me && !can("secret:use") && !me.platform_roles.includes("platform_admin") && !me.permissions.includes("secret:read");

  const existing = useDbtGetProject(ws, projectId ?? "", { query: { enabled: editing } });
  const project = existing.data?.status === 200 ? existing.data.data : undefined;
  const databases = useDatabases(ws);
  const secrets = useDbtListGitSecrets(ws, { query: { retry: false } });
  const airflow = useAirflowListWorkspaceInstances(ws, { query: { enabled: editing, retry: false } });
  const showDags = airflow.data?.status === 200 && airflow.data.data.enabled;
  const secretsForbidden = dbtErrorKind(secrets.error) === "forbidden";

  const [name, setName] = useState("");
  const [repoUrl, setRepoUrl] = useState("");
  const [branch, setBranch] = useState("main");
  const [subdir, setSubdir] = useState("");
  const [dagsFolder, setDagsFolder] = useState("");
  const [dagsError, setDagsError] = useState<string | null>(null);
  const [secretId, setSecretId] = useState(NO_SECRET);
  const [engineId, setEngineId] = useState("");
  const [devCatalog, setDevCatalog] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [probe, setProbe] = useState<{ connectionId: string; response: DbtTestConnectionResponse } | null>(null);

  const [loaded, setLoaded] = useState<typeof project>(undefined);
  if (project && project !== loaded) {
    setLoaded(project);
    setName(project.name);
    setRepoUrl(project.repo_url);
    setBranch(project.default_branch);
    setSubdir(project.subdirectory);
    setDagsFolder(project.dags_folder ?? "");
    setSecretId(project.git_secret_id ?? NO_SECRET);
    setEngineId(project.engine_database_id);
    setDevCatalog(project.dev_catalog);
  }

  const create = useDbtCreateProject();
  const update = useDbtUpdateProject();
  const test = useDbtTestProjectConnection();
  const remove = useDbtDeleteProject();
  const [confirmDelete, setConfirmDelete] = useState(false);
  const saving = create.isPending || update.isPending;

  if (!can("dbt:manage")) {
    return <Forbidden reason="You need the dbt:manage permission to create or edit dbt projects." />;
  }
  if (editing && existing.isLoading) return <ListSkeleton rows={6} cols={2} />;

  const valid = name.trim() !== "" && repoUrl.trim() !== "" && engineId !== "" && devCatalog.trim() !== "";
  const missingFields = [
    name.trim() === "" ? "Name" : null,
    repoUrl.trim() === "" ? "Repository URL" : null,
    engineId === "" ? "Engine" : null,
    devCatalog.trim() === "" ? "Development catalog" : null,
  ].filter((f): f is string => f !== null);

  async function onSubmit(e: FormEvent) {
    e.preventDefault();
    setError(null);
    setDagsError(null);
    try {
      if (editing && projectId) {
        const r = await update.mutateAsync({
          workspace: ws,
          id: projectId,
          data: {
            name: name.trim(),
            repo_url: repoUrl.trim(),
            default_branch: branch.trim() || null,
            subdirectory: subdir.trim(),
            ...(showDags ? { dags_folder: dagsFolder.trim() } : {}),
            git_secret_id: secretId === NO_SECRET ? null : secretId,
            clear_git_secret: secretId === NO_SECRET,
            engine_database_id: engineId,
            dev_catalog: devCatalog.trim(),
          },
        });
        await qc.invalidateQueries({ queryKey: getDbtGetProjectQueryKey(ws, projectId) });
        await qc.invalidateQueries({ queryKey: getDbtListProjectsQueryKey(ws) });
        toast.success("Project saved");
        navigate(`../${r.status === 200 ? r.data.id : projectId}`, { relative: "path" });
      } else {
        const r = await create.mutateAsync({
          workspace: ws,
          data: {
            name: name.trim(),
            repo_url: repoUrl.trim(),
            default_branch: branch.trim() || null,
            subdirectory: subdir.trim() || null,
            git_secret_id: secretId === NO_SECRET ? null : secretId,
            engine_database_id: engineId,
            dev_catalog: devCatalog.trim(),
          },
        });
        await qc.invalidateQueries({ queryKey: getDbtListProjectsQueryKey(ws) });
        toast.success("Project created");
        navigate(r.status === 201 ? `../${r.data.id}` : "..", { relative: "path" });
      }
    } catch (err) {
      // Attaching a secret, or moving a credentialed repository to another host, needs secret:use
      // (or the Platform secret:read), which dbt:manage (or ws_admin) does not imply.
      // The backend names the refusal in `code`; only a 403 without one falls back to comparing hosts.
      const kind = dbtErrorKind(err);
      // The 400 names no field: the folder's rule is the one that mentions DAGs.
      const refused = err instanceof ApiError && err.status === 400 ? dbtErrorMessage(err, "") : "";
      if (showDags && /\bdags?(_| |\b)/i.test(refused)) setDagsError(refused);
      else if (kind === "git_host_change_requires_bind") setError(GIT_HOST_CHANGE_FORBIDDEN);
      else if (kind === "git_secret_bind_forbidden") setError(GIT_SECRET_FORBIDDEN);
      else if (kind === "forbidden" && secretId !== NO_SECRET) {
        const hostChanged = editing && !!project?.git_secret_id && secretId === project.git_secret_id && hostOf(repoUrl) !== hostOf(project.repo_url);
        setError(hostChanged ? GIT_HOST_CHANGE_FORBIDDEN : GIT_SECRET_FORBIDDEN);
      }
      else setError(dbtErrorMessage(err, "Could not save the project."));
    }
  }

  async function onDelete() {
    if (!projectId) return;
    try {
      await remove.mutateAsync({ workspace: ws, id: projectId });
      await qc.invalidateQueries({ queryKey: getDbtListProjectsQueryKey(ws) });
      toast.success("Project deleted");
      navigate("../..", { relative: "path" });
    } catch (err) {
      setError(dbtErrorMessage(err, "Could not delete the project."));
    }
  }

  async function onTest() {
    if (!projectId) return;
    setProbe(null);
    try {
      const r = await test.mutateAsync({ workspace: ws, id: projectId });
      if (r.status === 200) setProbe({ connectionId: project?.engine_database_id ?? "", response: r.data });
    } catch (err) {
      setError(dbtErrorMessage(err, "Connection test failed."));
    }
  }

  const connections = databases.data ?? [];
  const engines = connections.filter((d) => isDbtSupportedEngine(d.engine));
  const hiddenConnections = connections.length - engines.length;
  const selectedConnection = connections.find((d) => d.id === engineId);
  // A probe describes the connection it ran against: its flags apply only while that connection is selected.
  const matchingProbe = probe !== null && selectedConnection !== undefined && probe.connectionId === selectedConnection.id ? probe.response : null;
  // Otherwise the project's own flags apply, and only while the project's engine is still the one selected.
  // With neither, what the adapter can do is unknown: the form shows no capability claim.
  const capabilities = matchingProbe
    ? matchingProbe.capabilities
    : project !== undefined && project.engine_database_id === engineId
      ? project.capabilities
      : undefined;
  const studioSupported = supportsPersonalSchema(capabilities);
  const wapSupported = supportsWriteAuditPublish(capabilities);
  const secretList = secrets.data?.status === 200 ? secrets.data.data : [];

  return (
    <ListPageShell
      width="narrow"
      title={editing ? "Edit dbt project" : "New dbt project"}
      description="Where the dbt project lives and where its models are built while you develop."
    >
      <form onSubmit={onSubmit} className="space-y-4" aria-label="dbt project">
        {error ? (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        ) : null}
        <div className="space-y-1.5">
          <Label htmlFor="dbt-name">Name</Label>
          <Input id="dbt-name" value={name} onChange={(e) => setName(e.target.value)} required />
        </div>
        <div className="space-y-1.5">
          <Label htmlFor="dbt-repo">Repository URL</Label>
          <Input
            id="dbt-repo"
            value={repoUrl}
            onChange={(e) => setRepoUrl(e.target.value)}
            placeholder="https://github.com/acme/analytics.git"
            required
          />
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
          <div className="space-y-1.5">
            <Label htmlFor="dbt-branch">Default branch</Label>
            <Input id="dbt-branch" value={branch} onChange={(e) => setBranch(e.target.value)} />
            <p className="text-xs text-muted-foreground">Commits straight to it are refused — develop on your own branch.</p>
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="dbt-subdir">Subdirectory</Label>
            <Input id="dbt-subdir" value={subdir} onChange={(e) => setSubdir(e.target.value)} placeholder="(repository root)" />
          </div>
          {showDags ? (
            <div className="space-y-1.5 sm:col-start-2">
              <Label htmlFor="dbt-dags">DAG folder</Label>
              <Input id="dbt-dags" value={dagsFolder} onChange={(e) => { setDagsFolder(e.target.value); setDagsError(null); }} aria-invalid={dagsError !== null} aria-describedby={dagsError ? "dbt-dags-error" : "dbt-dags-help"} />
              {dagsError ? (
                <p id="dbt-dags-error" role="alert" className="break-words text-xs text-destructive">
                  {dagsError}
                </p>
              ) : (
                <p id="dbt-dags-help" className="text-xs text-muted-foreground">
                  The folder of the DAG files, inside the project folder.
                </p>
              )}
            </div>
          ) : null}
        </div>
        <div className="space-y-1.5">
          <Label htmlFor="dbt-secret">Git secret</Label>
          {/* Radix reports "" when the value it was given has no item yet (a secret just created, before the list
              re-renders); "None" is the NO_SECRET sentinel, so "" is never a choice the user made. */}
          <Select value={secretId} onValueChange={(v) => v && setSecretId(v)} disabled={bindLocked}>
            <SelectTrigger id="dbt-secret" className="w-full">
              <SelectValue placeholder="None (public repository)" />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NO_SECRET}>None (public repository)</SelectItem>
              {secretList.map((s) => (
                <SelectItem key={s.id} value={s.id}>
                  {s.name} · {s.kind === "deploy_key" ? "deploy key (SSH)" : "token (HTTPS)"}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {bindLocked ? (
            <p role="alert" className="text-xs text-destructive">{GIT_SECRET_LOCKED}</p>
          ) : secretsForbidden ? (
            <p role="alert" className="text-xs text-destructive">
              You need the dbt:develop permission to list git secrets. You can still save the project without one.
            </p>
          ) : secrets.isError ? (
            <p role="alert" className="text-xs text-destructive">The git secrets could not be loaded. Reload the page to try again.</p>
          ) : secretList.length === 0 && !secrets.isLoading ? (
            <p className="text-xs text-muted-foreground">No git secrets in this workspace. Add one for a private repository.</p>
          ) : (
            <p className="text-xs text-muted-foreground">Attaching a secret also requires secret:use in this workspace (or the Platform secret:read).</p>
          )}
          <GitSecretActions
            ws={ws}
            canManage={can("dbt:manage") && !bindLocked}
            selected={secretId === NO_SECRET ? null : secretId}
            selectedName={secretList.find((x) => x.id === secretId)?.name ?? null}
            onCreated={setSecretId}
            onDeleted={() => setSecretId(NO_SECRET)}
          />
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
          <div className="space-y-1.5">
            <Label htmlFor="dbt-engine">Engine</Label>
            <Select value={engineId} onValueChange={setEngineId}>
              <SelectTrigger id="dbt-engine" className="w-full">
                <SelectValue placeholder="Select an engine" />
              </SelectTrigger>
              <SelectContent>
                {engines.map((d) => (
                  <SelectItem key={d.id} value={d.id}>
                    {d.name} · {engineLabel(d.engine)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {hiddenConnections > 0 ? (
              <p className="text-xs text-muted-foreground">Only Trino and StarRocks connections can be bound to a dbt project.</p>
            ) : null}
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="dbt-catalog">Dev catalog</Label>
            <Input id="dbt-catalog" value={devCatalog} onChange={(e) => setDevCatalog(e.target.value)} placeholder="dev" required />
            <p className="text-xs text-muted-foreground">
              {capabilities
                ? studioSupported
                  ? "Each developer gets a personal schema inside it."
                  : "The catalog CI and previews build in."
                : "The catalog dbt builds in."}
            </p>
          </div>
        </div>

        {capabilities && (!studioSupported || !wapSupported) ? (
          <p role="note" data-testid="engine-limits" className="text-xs text-muted-foreground">
            {[
              studioSupported ? null : `Studio sessions: ${PERSONAL_SCHEMA_UNSUPPORTED_TEXT}`,
              wapSupported ? null : WAP_UNSUPPORTED_ENGINE_TEXT,
            ]
              .filter(Boolean)
              .join(" ")}
          </p>
        ) : null}

        {matchingProbe ? (
          <div className="rounded-md border p-3 text-sm" role="status">
            <p>Git: {matchingProbe.git.ok ? "reachable" : `failed — ${matchingProbe.git.error ?? "unknown error"}`}</p>
            <p>Engine: {matchingProbe.engine.ok ? "reachable" : `failed — ${matchingProbe.engine.error ?? "unknown error"}`}</p>
            {matchingProbe.capabilities ? (
              <>
                <p>Studio sessions: {matchingProbe.capabilities.personal_schema ? "available" : "not available"}</p>
                <p>Write-audit-publish: {matchingProbe.capabilities.write_audit_publish ? "available" : "not available"}</p>
                <p>Data diff: {matchingProbe.capabilities.data_diff ? "available" : "not available"}</p>
                <p>Preview: {matchingProbe.capabilities.preview ? "available" : "not available"}</p>
              </>
            ) : (
              <p>Personal schemas: {matchingProbe.personal_schema_supported ? "supported" : "not supported by this engine"}</p>
            )}
          </div>
        ) : null}

        <div className="flex flex-wrap items-center gap-2">
          <Button type="submit" disabled={!valid || saving} aria-describedby={valid ? undefined : "project-missing"}>
            {saving ? "Saving…" : editing ? "Save" : "Create project"}
          </Button>
          {valid ? null : (
            <span id="project-missing" className="text-xs text-muted-foreground" data-testid="project-missing">
              Fill in: {missingFields.join(", ")}.
            </span>
          )}
          <Button asChild variant="ghost">
            <Link to={editing ? `../${projectId}` : ".."} relative="path">
              Cancel
            </Link>
          </Button>
          {editing ? (
            <Button type="button" variant="outline" onClick={onTest} disabled={test.isPending}>
              {test.isPending ? "Testing…" : "Test connection"}
            </Button>
          ) : null}
        </div>
      </form>

      {editing && project ? (
        <section className="mt-8 space-y-2 rounded-md border border-destructive/50 p-4" aria-label="Danger zone" data-testid="dbt-danger-zone">
          <h2 className="text-sm font-semibold text-destructive">Delete this project</h2>
          <p className="text-sm text-muted-foreground">Deleting a project also deletes every user's working copy.</p>
          <Button type="button" variant="destructive" onClick={() => setConfirmDelete(true)} disabled={remove.isPending}>
            Delete project
          </Button>
          <ConfirmDeleteDialog
            open={confirmDelete}
            onOpenChange={setConfirmDelete}
            title={`Delete project ${project.name}?`}
            description={
              <span className="block space-y-2">
                <span className="block font-medium text-destructive" data-testid="dbt-delete-warning">{DELETE_WARNING}</span>
                <span className="block">Running sessions are stopped first.</span>
              </span>
            }
            confirmText={project.name}
            caseSensitive
            confirmLabel="Delete project"
            onConfirm={() => void onDelete()}
          />
        </section>
      ) : null}
    </ListPageShell>
  );
}
