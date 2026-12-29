import { useParams } from "react-router-dom";
import { StatePage } from "@/components/layout/StatePage";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { pipelinesPath } from "@/lib/pipelinesRoutes";
import { Forbidden } from "@/routes/Forbidden";
import { PLAN_READ_REASON } from "./planUi";

/** Placeholder for the Projects board (T4c). */
export default function BoardPage() {
  const { workspace = "" } = useParams();
  const canRead = useWorkspacePermission()("dbt:plan:read");
  if (!canRead) return <Forbidden reason={PLAN_READ_REASON} />;
  return (
    <StatePage
      eyebrow="Projects"
      title="Projects"
      link={{ to: pipelinesPath(workspace), label: "Open Pipelines" }}
    >
      <p>The Projects board is not built yet. It arrives in a later task.</p>
    </StatePage>
  );
}
