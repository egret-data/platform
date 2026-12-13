import { render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { describe, expect, it } from "vitest";
import { PartitionsRegion } from "@/routes/dbt/observability/HealthSections";
import type { DbtHealthPartitionRow } from "@/api/generated/model";

const CELLS = [{ key: "2026-12-09", status: "ready" }, { key: "2026-12-10", status: "failed" }] as DbtHealthPartitionRow["cells"];
const FINISHED = "2026-12-10T07:00:00Z";

function show(rows: DbtHealthPartitionRow[]) {
  return render(
    <MemoryRouter>
      <PartitionsRegion ws="acme" projectId="p1" rows={rows} />
    </MemoryRouter>,
  );
}
const row = (name: string) => screen.getByText(name).closest("li") as HTMLElement;

describe("Partitions region: why a pipeline is failing", () => {
  it("a failed latest run with no cells says so, shows the reason and links to the run", () => {
    show([{ pipeline: "nightly", cells: [], last_run_failed: { run_id: "r-1", status: "error", finished_at: FINISHED, error_short: "Connection refused" } }]);
    const msg = within(row("nightly")).getByTestId("last-run-failed");
    expect(msg).toHaveTextContent("Latest run failed");
    expect(msg).toHaveTextContent("Connection refused");
    expect(within(msg).getByRole("link", { name: "Open the run" })).toHaveAttribute("href", "/pipelines/acme/runs/p1/r-1");
    expect(within(row("nightly")).queryAllByRole("listitem").filter((li) => li.hasAttribute("data-status") && li.getAttribute("data-testid") !== "last-run-failed")).toHaveLength(0);
  });

  it("encodes the run id in the link", () => {
    show([{ pipeline: "nightly", cells: [], last_run_failed: { run_id: "a/b?c", status: "error", finished_at: FINISHED, error_short: null } }]);
    expect(screen.getByRole("link", { name: "Open the run" }).getAttribute("href")).toContain("a%2Fb%3Fc");
  });

  it("a timed-out run reads 'timed out'", () => {
    show([{ pipeline: "nightly", cells: [], last_run_failed: { run_id: "r-2", status: "timed_out", finished_at: FINISHED, error_short: null } }]);
    expect(screen.getByTestId("last-run-failed")).toHaveTextContent("Latest run timed out");
    expect(screen.getByTestId("last-run-failed")).toHaveAttribute("data-status", "timed_out");
  });

  it("without error_short it shows no reason line", () => {
    show([{ pipeline: "nightly", cells: [], last_run_failed: { run_id: "r-3", status: "error", finished_at: FINISHED, error_short: null } }]);
    expect(screen.getByTestId("last-run-failed").querySelectorAll("p")).toHaveLength(1);
  });

  it("shows error_short as plain text, never as markup", () => {
    show([{ pipeline: "nightly", cells: [], last_run_failed: { run_id: "r-4", status: "error", finished_at: FINISHED, error_short: "<b>boom</b>" } }]);
    expect(screen.getByText("<b>boom</b>")).toBeInTheDocument();
    expect(screen.getByTestId("last-run-failed").querySelector("b")).toBeNull();
  });

  it("with cells and a failed latest run, shows both", () => {
    show([{ pipeline: "daily", cells: CELLS, last_run_failed: { run_id: "r-5", status: "error", finished_at: FINISHED } }]);
    expect(within(row("daily")).getByLabelText("daily 2026-12-10: failed")).toBeInTheDocument();
    expect(within(row("daily")).getByTestId("last-run-failed")).toBeInTheDocument();
  });

  it.each([["absent", undefined], ["null", null]])("a row with %s last_run_failed stays as before", (_n, v) => {
    show([{ pipeline: "daily", cells: CELLS, last_run_failed: v }]);
    expect(screen.queryByTestId("last-run-failed")).toBeNull();
    expect(within(row("daily")).getByLabelText("daily 2026-12-09: ready")).toBeInTheDocument();
  });

  it("a row with no cells and no last_run_failed stays as before (empty)", () => {
    show([{ pipeline: "idle", cells: [] }]);
    expect(screen.queryByTestId("last-run-failed")).toBeNull();
    expect(screen.getByText("idle")).toBeInTheDocument();
  });
});
