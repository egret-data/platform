import { lazy } from "react";
import { Route, Routes } from "react-router-dom";
import ProjectsList from "@/routes/dbt/ProjectsList";
import ProjectForm from "@/routes/dbt/ProjectForm";
import ProjectPage from "@/routes/dbt/ProjectPage";
import DbtHome from "@/routes/dbt/DbtHome";
import DesignsListPage from "@/routes/pipelines/designs/DesignsListPage";
import DesignPage from "@/routes/pipelines/designs/DesignPage";
import ConnectionsPage from "@/routes/pipelines/ConnectionsPage";
import AirflowRoutes from "@/routes/pipelines/airflow/AirflowRoutes";
import PipelinesIndex from "@/routes/pipelines/airflow/PipelinesIndex";
import ScheduledJobRoutes from "@/routes/pipelines/jobs/ScheduledJobRoutes";
import IssuesPage from "@/routes/pipelines/planning/IssuesPage";
import IssuePage from "@/routes/pipelines/planning/IssuePage";
import BoardPage from "@/routes/pipelines/planning/BoardPage";
import MilestonesPage from "@/routes/pipelines/planning/MilestonesPage";
import HealthPage from "@/routes/dbt/health/HealthPage";
import CatalogPage from "@/routes/dbt/catalog/CatalogPage";
import CatalogNodePage from "@/routes/dbt/catalog/CatalogNodePage";
import DeployPage from "@/routes/dbt/DeployPage";
import ChangesPage from "@/routes/dbt/ChangesPage";
import WorkspaceRunsPage from "@/routes/dbt/WorkspaceRunsPage";
import ChangeRequestPage from "@/routes/dbt/ChangeRequestPage";
import DeploymentPage from "@/routes/dbt/DeploymentPage";
import ReleasePage from "@/routes/dbt/deploy/rollout/ReleasePage";
import ProjectSettingsEntry from "@/routes/dbt/ProjectSettingsEntry";
import PipelineEditorPage from "@/routes/dbt/pipelines/PipelineEditorPage";
import PipelineDetailPage from "@/routes/dbt/pipelines/PipelineDetailPage";
import BackfillPage from "@/routes/dbt/backfills/BackfillPage";
import RunPage from "@/routes/dbt/RunPage";
import RunDocsPage from "@/routes/dbt/RunDocsPage";
import RunResultsPage from "@/routes/dbt/RunResultsPage";
import { NotFound } from "@/routes/NotFound";
import { LazyRouteArea } from "@/components/layout/LazyRouteArea";
import { ListSkeleton } from "@/components/explore/ListSkeleton";

/**
 * The Studio itself is a chunk of its own inside this one: it brings the
 * resizable frame, Monaco, the lineage graph and the SQL Lab grid, none of
 * which the project list or form need. `scripts/assert-dbt-lazy.mjs` checks
 * they stay out of this chunk as well as the entry.
 */
const StudioPage = lazy(() => import("@/routes/dbt/StudioPage"));

/**
 * Mounted at `/pipelines/:workspace/*` (`App.tsx`) behind `RequireFeature feature="dbt"`.
 *
 * Paths are relative to that base: the index is the Pipelines list, Develop is `projects`. The old
 * table (`DbtRoutes.tsx`, `/explore/:workspace/dbt/*`) is no longer mounted; `lib/pipelinesRoutes.ts`
 * maps every one of its URLs here. Static segments sit before `:projectId/:name`; react-router ranks
 * static above dynamic, and `PipelinesRoutes.test.tsx` pins it.
 */
export default function PipelinesRoutes() {
  return (
    <Routes>
      <Route index element={<PipelinesIndex />} />
      <Route path="airflow/*" element={<AirflowRoutes />} />
      <Route path="jobs/*" element={<ScheduledJobRoutes />} />
      <Route path="home" element={<DbtHome />} />
      <Route path="projects" element={<ProjectsList />} />
      <Route path="projects/new" element={<ProjectForm />} />
      <Route path="projects/:projectId" element={<ProjectPage />} />
      <Route path="projects/:projectId/docs" element={<RunDocsPage />} />
      <Route path="projects/:projectId/settings" element={<ProjectForm />} />
      <Route
        path="projects/:projectId/studio"
        element={
          <LazyRouteArea area="dbt Studio" fallback={<ListSkeleton rows={6} cols={3} />}>
            <StudioPage />
          </LazyRouteArea>
        }
      />
      <Route path="changes" element={<ChangesPage />} />
      <Route path="changes/:projectId/:n" element={<ChangeRequestPage />} />
      <Route path="deploy" element={<DeployPage />} />
      <Route path="deploy/:projectId/deployments/:depId" element={<DeploymentPage />} />
      <Route path="deploy/:projectId/releases/:releaseId" element={<ReleasePage />} />
      <Route path="runs" element={<WorkspaceRunsPage />} />
      <Route path="runs/:projectId/:runId" element={<RunPage />} />
      <Route path="runs/:projectId/:runId/docs" element={<RunDocsPage />} />
      <Route path="runs/:projectId/:runId/results" element={<RunResultsPage />} />
      <Route path="health" element={<HealthPage />} />
      <Route path="catalog" element={<CatalogPage />} />
      <Route path="catalog/:projectId/:node" element={<CatalogNodePage />} />
      <Route path="backfills/:projectId/:id" element={<BackfillPage />} />
      <Route path="designs" element={<DesignsListPage />} />
      <Route path="designs/:projectId/:name" element={<DesignPage />} />
      <Route path="issues" element={<IssuesPage />} />
      <Route path="issues/:key" element={<IssuePage />} />
      <Route path="board" element={<BoardPage />} />
      <Route path="milestones" element={<MilestonesPage />} />
      <Route path="connections" element={<ConnectionsPage />} />
      <Route path="settings" element={<ProjectSettingsEntry />} />
      <Route path="settings/projects" element={<ProjectSettingsEntry />} />
      <Route path=":projectId/:name" element={<PipelineDetailPage />} />
      <Route path=":projectId/:name/edit" element={<PipelineEditorPage />} />
      <Route path="*" element={<NotFound />} />
    </Routes>
  );
}
