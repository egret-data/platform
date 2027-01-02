import { render, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { StepList, type StepItem } from "@/components/dbt/deploy/StepList";

const ITEMS: StepItem[] = [
  { key: "a", title: "DAG files load", state: "done", time: "11s" },
  { key: "b", title: "Waiting for Airflow to load it", detail: "3 of 4 DAGs loaded.", state: "running", time: "6 of 60s" },
  { key: "c", title: "Put r7 back", state: "pending" },
  { key: "d", title: "Airflow pointed at r8", state: "failed", detail: "The Airflow instance does not answer." },
  { key: "e", title: "Run", state: "skipped" },
];

describe("StepList", () => {
  it("is a named list with each step's title, detail and time in order", () => {
    render(<StepList items={ITEMS} label="Steps to production" />);
    const rows = within(screen.getByRole("list", { name: "Steps to production" })).getAllByRole("listitem");
    expect(rows.map((r) => r.getAttribute("data-state"))).toEqual(["done", "running", "pending", "failed", "skipped"]);
    expect(rows[0]).toHaveTextContent("DAG files load");
    expect(rows[0]).toHaveTextContent("11s");
    expect(rows[1]).toHaveTextContent("3 of 4 DAGs loaded.");
    expect(rows[3]).toHaveTextContent("The Airflow instance does not answer.");
  });

  it("says each state in words, not by icon or colour alone", () => {
    render(<StepList items={ITEMS} label="Steps" />);
    const rows = screen.getAllByRole("listitem");
    const words = ["Done", "In progress", "Not started", "Failed", "Skipped"];
    rows.forEach((row, i) => expect(within(row).getByText(`${words[i]}:`)).toBeInTheDocument());
  });

  it("spins only the running step", () => {
    const { container } = render(<StepList items={ITEMS} label="Steps" />);
    const spinning = container.querySelectorAll(".animate-spin");
    expect(spinning).toHaveLength(1);
    expect(spinning[0]?.closest("li")).toHaveAttribute("data-state", "running");
  });

  it("shows an unknown state as an unknown step, without a crash", () => {
    render(<StepList items={[{ key: "x", title: "Something", state: "teleporting" as StepItem["state"] }]} label="Steps" />);
    expect(screen.getByRole("listitem")).toHaveTextContent("Unknown step");
    expect(screen.getByRole("listitem")).toHaveTextContent("Something");
  });
});
