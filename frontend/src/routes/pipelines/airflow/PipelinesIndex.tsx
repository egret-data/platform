import { useParams, useSearchParams } from "react-router-dom";
import { useAirflowListWorkspaceInstances } from "@/api/generated/airflow/airflow";
import { isFinalReadError } from "@/components/dbt/dbtErrors";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { PageContainer } from "@/components/layout/PageContainer";
import { useWorkspacePermissionState } from "@/hooks/useWorkspaceFeatures";
import PipelinesListPage from "@/routes/dbt/pipelines/PipelinesListPage";
import { AirflowPipelinesPage } from "./AirflowPipelinesPage";

/**
 * What `/pipelines/:workspace` shows: the Airflow list for a reader of runs in a workspace that uses Airflow,
 * and today's list in every other case, a first read that fails included. Neither is drawn before the choice is known.
 */
export function PipelinesIndex() {
  const { workspace = "" } = useParams();
  const [params] = useSearchParams();
  const { loading, allowed } = useWorkspacePermissionState();
  const mayRead = allowed("dbt:run:read");
  const yaml = params.get("list") === "yaml";
  const read = useAirflowListWorkspaceInstances(workspace, { query: { enabled: !yaml && mayRead, retry: false } });

  if (yaml) return <PipelinesListPage />;
  if (loading || (mayRead && read.isPending)) {
    return (
      <PageContainer>
        <ListSkeleton cols={5} />
      </PageContainer>
    );
  }
  const data = read.data?.status === 200 ? read.data.data : undefined;
  // A read that fails later keeps what an earlier one said: the page and an open dialog stay.
  if (!mayRead || isFinalReadError(read.error) || !data?.enabled || !data.environments.some((e) => e.instance_id)) {
    return <PipelinesListPage />;
  }
  return <AirflowPipelinesPage environments={data.environments} />;
}

export default PipelinesIndex;
