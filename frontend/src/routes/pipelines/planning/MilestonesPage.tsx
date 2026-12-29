import { useParams } from "react-router-dom";
import { StatePage } from "@/components/layout/StatePage";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { pipelinesPath } from "@/lib/pipelinesRoutes";
import { Forbidden } from "@/routes/Forbidden";
import { PLAN_READ_REASON } from "./planUi";

/** Placeholder for the Milestones list (T4c). */
export default function MilestonesPage() {
  const { workspace = "" } = useParams();
  const canRead = useWorkspacePermission()("dbt:plan:read");
  if (!canRead) return <Forbidden reason={PLAN_READ_REASON} />;
  return (
    <StatePage
      eyebrow="Milestones"
      title="Milestones"
      link={{ to: pipelinesPath(workspace), label: "Open Pipelines" }}
    >
      <p>Milestones are not built yet. They arrive in a later task.</p>
    </StatePage>
  );
}
