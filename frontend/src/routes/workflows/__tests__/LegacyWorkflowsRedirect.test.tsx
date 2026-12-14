import { describe, expect, it } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Outlet, Route, Routes, useLocation } from "react-router-dom";
import { LegacyWorkflowsRedirect } from "@/routes/explore/settings/WorkflowEngine";
import { LEGACY_WORKFLOWS_SETTINGS_PATH } from "@/lib/legacyWorkflowsRoutes";

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search + l.hash}</output>;
}

function renderAt(path: string) {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route path="/explore/:workspace/settings" element={<Outlet />}>
          <Route path={`${LEGACY_WORKFLOWS_SETTINGS_PATH}/*`} element={<Where />} />
        </Route>
        <Route
          path="/explore/:workspace/settings/advanced/workflow-engine/*"
          element={<LegacyWorkflowsRedirect />}
        />
        <Route path="/explore/:workspace/workflows/*" element={<LegacyWorkflowsRedirect />} />
      </Routes>
    </MemoryRouter>,
  );
}

describe("LegacyWorkflowsRedirect", () => {
  it.each([
    [
      "/explore/acme/settings/advanced/workflow-engine/executions/abc?tab=logs#logs",
      "/explore/acme/settings/pipelines/legacy-workflows/executions/abc?tab=logs#logs",
    ],
    [
      "/explore/acme/workflows/flows/f-1/triggers?tab=triggers#hook",
      "/explore/acme/settings/pipelines/legacy-workflows/flows/f-1/triggers?tab=triggers#hook",
    ],
    [
      "/explore/acme/settings/advanced/workflow-engine?x=1#top",
      "/explore/acme/settings/pipelines/legacy-workflows?x=1#top",
    ],
    [
      "/explore/acme/workflows?x=1#top",
      "/explore/acme/settings/pipelines/legacy-workflows?x=1#top",
    ],
  ])("maps %s to %s", async (from, want) => {
    renderAt(from);
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe(want));
  });
});
