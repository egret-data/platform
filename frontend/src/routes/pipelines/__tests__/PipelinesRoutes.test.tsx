import { render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { describe, expect, it, vi } from "vitest";
import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";

// The pages are not under test, the route table is: each page renders its own name.
vi.mock("@/routes/dbt/ProjectsList", () => ({ default: () => <p>ProjectsList</p> }));
vi.mock("@/routes/dbt/ProjectForm", () => ({ default: () => <p>ProjectForm</p> }));
vi.mock("@/routes/dbt/ProjectPage", () => ({ default: () => <p>ProjectPage</p> }));
vi.mock("@/routes/dbt/DbtHome", () => ({ default: () => <p>DbtHome</p> }));
vi.mock("@/routes/dbt/health/HealthPage", () => ({ default: () => <p>HealthPage</p> }));
vi.mock("@/routes/dbt/catalog/CatalogPage", () => ({ default: () => <p>CatalogPage</p> }));
vi.mock("@/routes/dbt/catalog/CatalogNodePage", () => ({ default: () => <p>CatalogNodePage</p> }));
vi.mock("@/routes/dbt/DeployPage", () => ({ default: () => <p>DeployPage</p> }));
vi.mock("@/routes/dbt/ChangesPage", () => ({ default: () => <p>ChangesPage</p> }));
vi.mock("@/routes/dbt/WorkspaceRunsPage", () => ({ default: () => <p>WorkspaceRunsPage</p> }));
vi.mock("@/routes/dbt/ChangeRequestPage", () => ({ default: () => <p>ChangeRequestPage</p> }));
vi.mock("@/routes/dbt/DeploymentPage", () => ({ default: () => <p>DeploymentPage</p> }));
vi.mock("@/routes/dbt/ProjectSettingsEntry", () => ({ default: () => <p>ProjectSettingsEntry</p> }));
vi.mock("@/routes/dbt/pipelines/PipelineEditorPage", () => ({ default: () => <p>PipelineEditorPage</p> }));
vi.mock("@/routes/dbt/pipelines/PipelineDetailPage", () => ({ default: () => <p>PipelineDetailPage</p> }));
vi.mock("@/routes/dbt/backfills/BackfillPage", () => ({ default: () => <p>BackfillPage</p> }));
vi.mock("@/routes/dbt/RunPage", () => ({ default: () => <p>RunPage</p> }));
vi.mock("@/routes/dbt/RunDocsPage", () => ({ default: () => <p>RunDocsPage</p> }));
vi.mock("@/routes/dbt/RunResultsPage", () => ({ default: () => <p>RunResultsPage</p> }));
vi.mock("@/routes/dbt/StudioPage", () => ({ default: () => <p>StudioPage</p> }));
vi.mock("@/routes/pipelines/designs/DesignsListPage", () => ({ default: () => <p>DesignsListPage</p> }));
vi.mock("@/routes/pipelines/designs/DesignPage", () => ({ default: () => <p>DesignPage</p> }));
vi.mock("@/routes/pipelines/planning/IssuesPage", () => ({ default: () => <p>IssuesPage</p> }));
vi.mock("@/routes/pipelines/planning/IssuePage", () => ({ default: () => <p>IssuePage</p> }));
vi.mock("@/routes/pipelines/planning/BoardPage", () => ({ default: () => <p>BoardPage</p> }));
vi.mock("@/routes/pipelines/planning/MilestonesPage", () => ({ default: () => <p>MilestonesPage</p> }));
vi.mock("@/routes/pipelines/airflow/PipelinesIndex", () => ({ default: () => <p>PipelinesIndex</p> }));
vi.mock("@/routes/pipelines/airflow/AirflowRoutes", () => ({ default: () => <p>AirflowRoutes</p> }));
vi.mock("@/routes/pipelines/jobs/ScheduledJobRoutes", () => ({ default: () => <p>ScheduledJobRoutes</p> }));
vi.mock("@/routes/pipelines/ConnectionsPage", () => ({ default: () => <p>ConnectionsPage</p> }));
vi.mock("@/routes/NotFound", () => ({ NotFound: () => <p>NotFound</p> }));

const PAGES: [string, string][] = [
  ["/pipelines/acme", "PipelinesIndex"],
  // The Airflow pages have a table of their own; `airflow` wins over `:projectId/:name`.
  ["/pipelines/acme/airflow/e1/pipeline", "AirflowRoutes"],
  ["/pipelines/acme/airflow/runs/r1", "AirflowRoutes"],
  ["/pipelines/acme/home", "DbtHome"],
  ["/pipelines/acme/projects", "ProjectsList"],
  ["/pipelines/acme/projects/new", "ProjectForm"],
  ["/pipelines/acme/projects/p1", "ProjectPage"],
  ["/pipelines/acme/projects/p1/docs", "RunDocsPage"],
  ["/pipelines/acme/projects/p1/settings", "ProjectForm"],
  ["/pipelines/acme/projects/p1/studio", "StudioPage"],
  // A static segment wins over `:projectId/:name`.
  ["/pipelines/acme/changes", "ChangesPage"],
  ["/pipelines/acme/changes/p1/4", "ChangeRequestPage"],
  ["/pipelines/acme/deploy", "DeployPage"],
  ["/pipelines/acme/deploy/p1/deployments/d1", "DeploymentPage"],
  ["/pipelines/acme/runs", "WorkspaceRunsPage"],
  ["/pipelines/acme/runs/p1/r1", "RunPage"],
  ["/pipelines/acme/runs/p1/r1/docs", "RunDocsPage"],
  ["/pipelines/acme/runs/p1/r1/results", "RunResultsPage"],
  ["/pipelines/acme/health", "HealthPage"],
  ["/pipelines/acme/catalog", "CatalogPage"],
  ["/pipelines/acme/catalog/p1/model.x", "CatalogNodePage"],
  ["/pipelines/acme/backfills/p1/b1", "BackfillPage"],
  ["/pipelines/acme/connections", "ConnectionsPage"],
  ["/pipelines/acme/designs", "DesignsListPage"],
  ["/pipelines/acme/designs/p1/orders-daily", "DesignPage"],
  // The planning tables: static segments win over `:projectId/:name`.
  ["/pipelines/acme/issues", "IssuesPage"],
  ["/pipelines/acme/issues/EG-9", "IssuePage"],
  ["/pipelines/acme/board", "BoardPage"],
  ["/pipelines/acme/milestones", "MilestonesPage"],
  ["/pipelines/acme/settings", "ProjectSettingsEntry"],
  ["/pipelines/acme/settings/projects", "ProjectSettingsEntry"],
  // Scheduled jobs: `jobs` wins over `:projectId/:name`, also where a project of that name would read the same.
  ["/pipelines/acme/jobs/new", "ScheduledJobRoutes"],
  ["/pipelines/acme/jobs/nightly", "ScheduledJobRoutes"],
  ["/pipelines/acme/jobs/p1/nightly_orders", "ScheduledJobRoutes"],
  ["/pipelines/acme/jobs/changes/p1/r1", "ScheduledJobRoutes"],
  ["/pipelines/acme/abc/jobs", "PipelineDetailPage"],
  ["/pipelines/acme/abc/nightly", "PipelineDetailPage"],
  ["/pipelines/acme/abc/nightly/edit", "PipelineEditorPage"],
  ["/pipelines/acme/abc/nightly/edit/extra", "NotFound"],
  ["/pipelines/acme/unknown", "NotFound"],
  // The address the removed sidebar link had.
  ["/pipelines/acme/legacy-workflows", "NotFound"],
];

describe("PipelinesRoutes", () => {
  it.each(PAGES)("%s -> %s", async (path, page) => {
    render(
      <MemoryRouter initialEntries={[path]}>
        <Routes>
          <Route path="/pipelines/:workspace/*" element={<PipelinesRoutes />} />
        </Routes>
      </MemoryRouter>,
    );
    expect(await screen.findByText(page)).toBeInTheDocument();
  });
});

