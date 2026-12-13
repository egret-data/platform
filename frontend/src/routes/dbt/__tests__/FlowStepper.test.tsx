import { render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { describe, expect, it, vi } from "vitest";
import { FlowStepper } from "@/routes/dbt/FlowStepper";

const held = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({ useWorkspacePermission: () => (p: string) => held.perms.has(p) }));

function renderStepper() {
  return render(
    <MemoryRouter initialEntries={["/pipelines/acme/home"]}>
      <Routes>
        <Route path="/pipelines/:workspace/home" element={<FlowStepper />} />
      </Routes>
    </MemoryRouter>,
  );
}

describe("FlowStepper", () => {
  it("shows the flow in order and links each step the reader may open", () => {
    held.perms = new Set(["dbt:read", "dbt:cr:read", "dbt:release:read"]);
    renderStepper();
    const items = screen.getAllByRole("listitem").map((li) => li.textContent);
    expect(items.map((t) => t?.replace(/^\d/, "").replace("(soon)", ""))).toEqual(["Design", "Develop", "Changes", "Deploy", "Operate"]);
    expect(screen.getByRole("link", { name: /Develop/ })).toHaveAttribute("href", "/pipelines/acme/projects");
    expect(screen.getByRole("link", { name: /Changes/ })).toHaveAttribute("href", "/pipelines/acme/changes");
    expect(screen.getByRole("link", { name: /Deploy/ })).toHaveAttribute("href", "/pipelines/acme/deploy");
    expect(screen.getByRole("link", { name: /Operate/ })).toHaveAttribute("href", "/pipelines/acme");
  });

  it("lists Design as soon, never a link", () => {
    held.perms = new Set(["dbt:read"]);
    renderStepper();
    expect(screen.queryByRole("link", { name: /Design/ })).toBeNull();
    expect(screen.getByText("(soon)")).toBeInTheDocument();
  });

  it("does not link a step whose permission the reader lacks", () => {
    held.perms = new Set(["dbt:read"]);
    renderStepper();
    expect(screen.queryByRole("link", { name: /Changes/ })).toBeNull();
    expect(screen.queryByRole("link", { name: /Deploy/ })).toBeNull();
    expect(screen.getByRole("link", { name: /Develop/ })).toBeInTheDocument();
  });
});
