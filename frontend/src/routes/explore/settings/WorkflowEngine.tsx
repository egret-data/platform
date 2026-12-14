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

/** `/explore/:ws/workflows/*` kept alive two releases: it lands on the same page under Pipelines. */
export function LegacyWorkflowsRedirect() {
  const ws = useParams().workspace!;
  const rest = useParams()["*"] ?? "";
  const { search, hash } = useLocation();
  return <Navigate to={`${legacyWorkflowsBase(ws)}${rest ? `/${rest}` : ""}${search}${hash}`} replace />;
}
