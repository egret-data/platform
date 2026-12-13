import { Navigate, useLocation, useParams } from "react-router-dom";
import { mapLegacyDbtPath, pipelinesPath } from "@/lib/pipelinesRoutes";

/**
 * `/explore/:workspace/dbt/*` and `/explore/:workspace/pipelines/*` -> `/pipelines/:workspace/...`,
 * query and hash kept (alert e-mails and Slack messages carry `?env=`, `?project=`, `#...`).
 *
 * Kept for two releases. Lazy and outside the dbt chunk: it imports only the pure map, so the entry
 * bundle stays free of dbt page code (`test:bundle:dbt`). A path nobody served is not mapped; it goes
 * to the new area as it is and that router shows its own NotFound, rather than a guessed page.
 */
export default function LegacyDbtRedirect({ prefix }: { prefix: "dbt" | "pipelines" }) {
  const { workspace, "*": rest = "" } = useParams();
  const { search, hash } = useLocation();
  if (!workspace) return null;
  const mapped = mapLegacyDbtPath(rest, prefix) ?? rest.split("/").filter(Boolean).join("/");
  return <Navigate to={{ pathname: pipelinesPath(workspace, mapped), search, hash }} replace />;
}
