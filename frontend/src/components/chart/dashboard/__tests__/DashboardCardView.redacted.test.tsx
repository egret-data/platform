import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { DashboardCardView } from "../DashboardCardView";
import type { DashboardCard } from "@/api/dashboards";
import type { Chart } from "@/api/charts";

/**
 * KI-389 S3 follow-up: when a chart's dataset is Blocked for the caller, `GET /charts` answers
 * 200 with `params: {}` (no spec, no column names) — there is no 403 to hang the refusal on.
 * The card's own data call can also answer 200 with an empty result. Before the guard that pair
 * drew an empty box, i.e. exactly what "this query returned no rows" looks like.
 *
 * This runs the REAL `ChartRenderer` (unlike `DashboardCardView.test.tsx`, which mocks it), so it
 * pins the dashboard seam as well as the renderer's own branch.
 */
const useDashboardCardData = vi.fn(() => ({ columns: [], rows: [], isLoading: false, error: null }));
vi.mock("@/api/useSavedChartData", () => ({
  useDashboardCardData: (...a: unknown[]) => useDashboardCardData(...(a as [])),
}));
vi.mock("@/api/useChartData", () => ({
  useChartData: () => ({ columns: [], rows: [], isLoading: false, error: null }),
}));

const redactedChart: Chart = {
  id: "c1", dataset_id: "ds1", name: "Sales", viz_type: "bar", description: "",
  params: {} as Chart["params"],
  created_by: null, updated_at: "", folder_id: null,
};

const card: DashboardCard = {
  id: "k", chart_id: "c1", card_type: "chart", grid_col: 0, grid_row: 0, size_x: 6, size_y: 4,
  options: {}, tab_id: null,
};

function renderCard() {
  return render(
    <MemoryRouter>
      <DashboardCardView ws="eng" dashboardId="d1" card={card} chart={redactedChart} />
    </MemoryRouter>,
  );
}

describe("DashboardCardView with a redacted chart (KI-389)", () => {
  it("shows the refusal instead of an empty chart when the data call is 200 and empty", () => {
    renderCard();
    expect(screen.getByText("Sales")).toBeInTheDocument();
    expect(screen.getByText("403 — Forbidden")).toBeInTheDocument();
    expect(screen.queryByText("No data")).not.toBeInTheDocument();
  });
});
