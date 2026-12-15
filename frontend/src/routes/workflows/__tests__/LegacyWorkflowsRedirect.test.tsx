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
    // Regression cases: trailing/repeated slashes are dropped at the join. These already passed
    // the previous redirect; they guard the normalisation, not the encoded-path fix below.
    ["/explore/acme/workflows/", "/explore/acme/settings/pipelines/legacy-workflows"],
    [
      "/explore/acme/settings/advanced/workflow-engine/",
      "/explore/acme/settings/pipelines/legacy-workflows",
    ],
    [
      "/explore/acme/settings/advanced/workflow-engine//flows",
      "/explore/acme/settings/pipelines/legacy-workflows/flows",
    ],
    [
      "/explore/acme/workflows//executions/abc?state=FAILED#logs",
      "/explore/acme/settings/pipelines/legacy-workflows/executions/abc?state=FAILED#logs",
    ],
    // The router matches paths case-insensitively, so the old-base comparison must too while
    // still slicing the raw pathname so its remaining segments keep their encoding.
    [
      "/explore/acme/Settings/Advanced/Workflow-Engine/flows/f-1/edit?tab=logs#h",
      "/explore/acme/settings/pipelines/legacy-workflows/flows/f-1/edit?tab=logs#h",
    ],
    [
      "/explore/acme/Settings/Advanced/Workflow-Engine?x=1#top",
      "/explore/acme/settings/pipelines/legacy-workflows?x=1#top",
    ],
    [
      "/explore/acme/Workflows/flows/f-1?x=1#top",
      "/explore/acme/settings/pipelines/legacy-workflows/flows/f-1?x=1#top",
    ],
    // Percent-encoded path segments stay path segments, and query/hash survive verbatim.
    [
      "/explore/acme/workflows/flows/f%20one/triggers?tab=triggers#hook",
      "/explore/acme/settings/pipelines/legacy-workflows/flows/f%20one/triggers?tab=triggers#hook",
    ],
    [
      "/explore/acme/settings/advanced/workflow-engine/flows/a%3Fb%23c%25/edit?x=a%2Bb&y=%23#sec%20tion",
      "/explore/acme/settings/pipelines/legacy-workflows/flows/a%3Fb%23c%25/edit?x=a%2Bb&y=%23#sec%20tion",
    ],
  ])("maps %s to %s", async (from, want) => {
    renderAt(from);
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe(want));
  });

  it("renders the new base without redirecting again (no loop)", async () => {
    const path = "/explore/acme/settings/pipelines/legacy-workflows/flows?x=1#top";
    renderAt(path);
    expect(screen.getByTestId("where").textContent).toBe(path);
  });
});
