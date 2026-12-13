import { render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { describe, expect, it } from "vitest";
import LegacyDbtRedirect from "@/routes/pipelines/LegacyDbtRedirect";

function Probe() {
  const l = useLocation();
  return <span data-testid="at">{`${l.pathname}${l.search}${l.hash}`}</span>;
}

// Mounted the way `ExploreRoutes` does: the two old prefixes, then the new area.
function renderAt(url: string) {
  return render(
    <MemoryRouter initialEntries={[url]}>
      <Routes>
        <Route path="/explore/:workspace/dbt/*" element={<LegacyDbtRedirect prefix="dbt" />} />
        <Route path="/explore/:workspace/pipelines/*" element={<LegacyDbtRedirect prefix="pipelines" />} />
        <Route path="/pipelines/:workspace/*" element={<Probe />} />
      </Routes>
    </MemoryRouter>,
  );
}

const ROWS: [string, string][] = [
  // old `dbt` prefix
  ["/explore/acme/dbt", "/pipelines/acme/projects"],
  ["/explore/acme/dbt/", "/pipelines/acme/projects"],
  ["/explore/acme/dbt/pipelines", "/pipelines/acme"],
  ["/explore/acme/dbt/home", "/pipelines/acme/home"],
  ["/explore/acme/dbt/p1", "/pipelines/acme/projects/p1"],
  ["/explore/acme/dbt/p1/runs/r1", "/pipelines/acme/runs/p1/r1"],
  ["/explore/acme/dbt/p1/pipelines/nightly/edit", "/pipelines/acme/p1/nightly/edit"],
  ["/explore/acme/dbt/settings", "/pipelines/acme/settings/projects"],
  // freshness alert, CI links: query kept
  ["/explore/acme/dbt/health?project=p1&env=prod", "/pipelines/acme/health?project=p1&env=prod"],
  ["/explore/acme/dbt/p1?tab=environments", "/pipelines/acme/projects/p1?tab=environments"],
  ["/explore/acme/dbt/runs/p1/r1/results#failed", "/pipelines/acme/runs/p1/r1/results#failed"],
  ["/explore/acme/dbt/changes/p1/4?x=1#c2", "/pipelines/acme/changes/p1/4?x=1#c2"],
  // a path nobody served goes to the new area as it is (its router shows NotFound)
  ["/explore/acme/dbt/p1/nope", "/pipelines/acme/p1/nope"],
  // draft `pipelines` prefix: same suffixes, new base
  ["/explore/acme/pipelines", "/pipelines/acme"],
  ["/explore/acme/pipelines/runs/p1/r1?a=b", "/pipelines/acme/runs/p1/r1?a=b"],
  ["/explore/acme/pipelines/p1/nightly#top", "/pipelines/acme/p1/nightly#top"],
  ["/explore/globex/pipelines/projects/p9/studio", "/pipelines/globex/projects/p9/studio"],
];

describe("LegacyDbtRedirect", () => {
  it.each(ROWS)("%s -> %s", async (from, to) => {
    renderAt(from);
    expect(await screen.findByTestId("at")).toHaveTextContent(to);
    expect(screen.getByTestId("at").textContent).toBe(to);
  });
});
