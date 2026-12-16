import { Link, Navigate, useLocation, useParams } from "react-router-dom";
import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden } from "@/routes/Forbidden";
import WorkflowsRoutes from "@/routes/workflows/WorkflowsRoutes";

/**
 * Workspace settings → Pipelines → Legacy workflows (R1.5 PR8): the old engine's Flows, Executions,
 * Namespaces and Triggers, now read-only (no new flow, no editing; triggers can still be switched on and
 * off), for people who manage the engine. Gated on `workflow:manage`, not `workflow:read`: pipeline users do
 * not need it. Lazy, like the area it wraps.
 */
export default function WorkflowEngine() {
  const ws = useParams().workspace!;
  const can = useWorkspacePermission();
  if (!can("workflow:manage")) return <Forbidden reason="The workflow engine needs the workflow:manage permission." />;
  return (
    <div data-testid="workflow-engine">
      <Alert className="mb-4" data-testid="workflow-engine-banner">
        <AlertDescription>
          Legacy workflows are read-only: you can look at flows and executions and switch triggers on or off, but
          not create or edit flows. Build new jobs as pipelines.{" "}
          <Link to={`/pipelines/${ws}`} className="underline underline-offset-2">
            Open Pipelines
          </Link>
        </AlertDescription>
      </Alert>
      <WorkflowsRoutes />
    </div>
  );
}

/**
 * `/explore/:ws/workflows/*` and `/explore/:ws/settings/advanced/workflow-engine/*` kept alive two
 * releases: they land on the same page under Pipelines. The old base is matched case-insensitively
 * like the router does, then the raw pathname is sliced rather than the decoded splat so
 * percent-encoded segments (`%2F`, `%3F`, `%23`) round-trip as path, not query or hash; repeated
 * slashes at the join are dropped.
 */
export function LegacyWorkflowsRedirect() {
  const ws = useParams().workspace!;
  const { pathname, search, hash } = useLocation();
  const engineBase = `/explore/${ws}/settings/advanced/workflow-engine`;
  const lowerPath = pathname.toLowerCase();
  const lowerEngineBase = engineBase.toLowerCase();
  const oldBase =
    lowerPath === lowerEngineBase || lowerPath.startsWith(`${lowerEngineBase}/`)
      ? engineBase
      : `/explore/${ws}/workflows`;
  const rest = pathname.slice(oldBase.length).replace(/^\/+/, "");
  const target = rest ? `${legacyWorkflowsBase(ws)}/${rest}` : legacyWorkflowsBase(ws);
  return <Navigate to={{ pathname: target, search, hash }} replace />;
}
