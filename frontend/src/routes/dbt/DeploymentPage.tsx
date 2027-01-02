import { Navigate, useParams } from "react-router-dom";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { PageContainer } from "@/components/layout/PageContainer";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { useDbtGetDeployment } from "@/api/generated/dbt/dbt";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { errorText } from "@/lib/errorText";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";

/** The address the inbox and mails lead to: finds the deployment's release and replaces itself with that page. */
export default function DeploymentPage() {
  const { workspace: ws = "", projectId = "", depId = "" } = useParams();
  const query = useDbtGetDeployment(ws, projectId, depId, { query: { retry: false } });
  const back = { to: `/pipelines/${ws}/deploy?project=${projectId}`, label: "Deploy" };
  const dep = query.data?.status === 200 ? query.data.data : undefined;

  if (dep) return <Navigate replace to={`/pipelines/${ws}/deploy/${projectId}/releases/${dep.release_id}?deployment=${dep.id}`} />;
  if (query.isError && isForbidden(query.error)) {
    return <Forbidden reason={refusalReason(query.error, "You need the dbt:release:read permission to see deployments.")} />;
  }
  if (query.isLoading) {
    return (
      <PageContainer>
        <ListSkeleton cols={3} />
      </PageContainer>
    );
  }
  const gone = dbtErrorKind(query.error) === "not_found";
  return (
    <PageContainer>
      <DetailHeader back={back} title="Deployment" />
      <Alert variant="destructive">
        <AlertDescription>{gone ? "This deployment does not exist." : errorText(query.error, "Could not load the deployment.")}</AlertDescription>
      </Alert>
    </PageContainer>
  );
}
