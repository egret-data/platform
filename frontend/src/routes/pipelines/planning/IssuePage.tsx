import { useParams } from "react-router-dom";
import { StatePage } from "@/components/layout/StatePage";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden } from "@/routes/Forbidden";
import { PLAN_READ_REASON, issuesPath, parseIssueKey } from "./planUi";

/** Placeholder for the issue page (T4b). The route exists; the screen arrives later. */
export default function IssuePage() {
  const { workspace = "", key = "" } = useParams();
  const canRead = useWorkspacePermission()("dbt:plan:read");
  if (!canRead) return <Forbidden reason={PLAN_READ_REASON} />;
  const number = parseIssueKey(key);
  if (number === null) {
    return (
      <StatePage eyebrow="Issues" title="Issue not found" link={{ to: issuesPath(workspace), label: "Back to issues" }}>
        <p>Issues are named EG-9. That key is not one of them.</p>
      </StatePage>
    );
  }
  return (
    <StatePage eyebrow="Issues" title={`EG-${number}`} link={{ to: issuesPath(workspace), label: "Back to issues" }}>
      <p>The issue page is not built yet. It arrives in a later task.</p>
    </StatePage>
  );
}
