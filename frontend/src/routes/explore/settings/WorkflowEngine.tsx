import { Link, Navigate, useLocation, useParams } from "react-router-dom";
import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden } from "@/routes/Forbidden";
import WorkflowsRoutes from "@/routes/workflows/WorkflowsRoutes";

/**
 * Workspace settings → Pipelines → Legacy workflows (P4.4 UX §2.2 screen 11, §4): the old Flows,
 * Executions, Namespaces and Triggers screens, unchanged, for people who manage the engine. Gated on
 * `workflow:manage`, not `workflow:read`: pipeline users do not need it. Lazy, like the area it wraps.
 */
export default function WorkflowEngine() {
  const ws = useParams().workspace!;
  const can = useWorkspacePermission();
  if (!can("workflow:manage")) return <Forbidden reason="The workflow engine needs the workflow:manage permission." />;
  return (
    <div data-testid="workflow-engine">
      <Alert className="mb-4" data-testid="workflow-engine-banner">
        <AlertDescription>
          Pipelines are managed from Data processing. Flows owned by releases are read-only here.{" "}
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
