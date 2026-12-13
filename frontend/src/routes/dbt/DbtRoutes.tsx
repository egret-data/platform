// LEGACY: no longer mounted by the app (see routes/pipelines/PipelinesRoutes.tsx). Kept only because tests mount it and the Rust href recogniser reads this file; do not edit the patterns.
import { lazy } from "react";
import { Route, Routes } from "react-router-dom";
import ProjectsList from "@/routes/dbt/ProjectsList";
import ProjectForm from "@/routes/dbt/ProjectForm";
import ProjectPage from "@/routes/dbt/ProjectPage";
import DbtHome from "@/routes/dbt/DbtHome";
import HealthPage from "@/routes/dbt/health/HealthPage";
import CatalogPage from "@/routes/dbt/catalog/CatalogPage";
import CatalogNodePage from "@/routes/dbt/catalog/CatalogNodePage";
import DeployPage from "@/routes/dbt/DeployPage";
import ChangesPage from "@/routes/dbt/ChangesPage";
import WorkspaceRunsPage from "@/routes/dbt/WorkspaceRunsPage";
import ChangeRequestPage from "@/routes/dbt/ChangeRequestPage";
import DeploymentPage from "@/routes/dbt/DeploymentPage";
import ProjectSettingsEntry from "@/routes/dbt/ProjectSettingsEntry";
import PipelineEditorPage from "@/routes/dbt/pipelines/PipelineEditorPage";
import PipelinesListPage from "@/routes/dbt/pipelines/PipelinesListPage";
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

/** Mounted at `dbt/*` behind `RequireFeature feature="dbt"`. */
export default function DbtRoutes() {
  return (
    <Routes>
      <Route index element={<ProjectsList />} />
      <Route path="new" element={<ProjectForm />} />
      <Route path="home" element={<DbtHome />} />
      <Route path="health" element={<HealthPage />} />
      <Route path="catalog" element={<CatalogPage />} />
      <Route path="catalog/:projectId/:node" element={<CatalogNodePage />} />
      <Route path="deploy" element={<DeployPage />} />
      <Route path="deploy/:projectId/deployments/:depId" element={<DeploymentPage />} />
      <Route path="runs" element={<WorkspaceRunsPage />} />
      <Route path="runs/:projectId/:runId" element={<RunPage />} />
      <Route path="runs/:projectId/:runId/docs" element={<RunDocsPage />} />
      <Route path="runs/:projectId/:runId/results" element={<RunResultsPage />} />
      <Route path="pipelines" element={<PipelinesListPage />} />
      <Route path="backfills/:projectId/:id" element={<BackfillPage />} />
      <Route path="changes" element={<ChangesPage />} />
      <Route path="changes/:projectId/:n" element={<ChangeRequestPage />} />
      <Route path="settings" element={<ProjectSettingsEntry />} />
      <Route path=":projectId" element={<ProjectPage />} />
      <Route path=":projectId/runs/:runId" element={<RunPage />} />
      <Route path=":projectId/runs/:runId/docs" element={<RunDocsPage />} />
      <Route path=":projectId/runs/:runId/results" element={<RunResultsPage />} />
      <Route path=":projectId/pipelines/:name" element={<PipelineDetailPage />} />
      <Route path=":projectId/pipelines/:name/edit" element={<PipelineEditorPage />} />
      <Route path=":projectId/docs" element={<RunDocsPage />} />
      <Route path=":projectId/settings" element={<ProjectForm />} />
      <Route
        path=":projectId/studio"
        element={
          <LazyRouteArea area="dbt Studio" fallback={<ListSkeleton rows={6} cols={3} />}>
            <StudioPage />
          </LazyRouteArea>
        }
      />
      <Route path="*" element={<NotFound />} />
    </Routes>
  );
}
