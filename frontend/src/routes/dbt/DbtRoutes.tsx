import { lazy } from "react";
import { Route, Routes } from "react-router-dom";
import ProjectsList from "@/routes/dbt/ProjectsList";
import ProjectForm from "@/routes/dbt/ProjectForm";
import ProjectPage from "@/routes/dbt/ProjectPage";
import RunPage from "@/routes/dbt/RunPage";
import RunDocsPage from "@/routes/dbt/RunDocsPage";
import RunResultsPage from "@/routes/dbt/RunResultsPage";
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
      <Route path=":projectId" element={<ProjectPage />} />
      <Route path=":projectId/runs/:runId" element={<RunPage />} />
      <Route path=":projectId/runs/:runId/docs" element={<RunDocsPage />} />
      <Route path=":projectId/runs/:runId/results" element={<RunResultsPage />} />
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
    </Routes>
  );
}
