import { render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { describe, expect, it } from "vitest";
import { TooltipProvider } from "@/components/ui/tooltip";
import { useEngineConfigForm } from "../useEngineConfigForm";
import { CoordinatorSection } from "../config/CoordinatorSection";
import { WorkerSection } from "../config/WorkerSection";

// The engine role (coordinator / worker) reaches EngineRoleConfig as a plain prop,
// not an ARIA `role` (#1276); these pin that each section still renders its own role.
const engine = {
  id: "e1", name: "eng", type: "trino", namespace: "ns", status: "running",
  spec: { trinoConfig: { coordinator: {}, worker: {} } },
} as unknown as Parameters<typeof useEngineConfigForm>[0];

function Harness({ section }: { section: "coordinator" | "worker" }) {
  const cfg = useEngineConfigForm(engine);
  return section === "coordinator" ? <CoordinatorSection cfg={cfg} /> : <WorkerSection cfg={cfg} />;
}

function renderSection(section: "coordinator" | "worker") {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <TooltipProvider>
        <Harness section={section} />
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("EngineRoleConfig per engine role", () => {
  it("renders the coordinator editor without the worker-only graceful shutdown", () => {
    const { container } = renderSection("coordinator");
    expect(container.querySelector('[id^="ced-coord"]')).not.toBeNull();
    expect(container.querySelector('[id^="ced-worker"]')).toBeNull();
    expect(screen.queryByText("Graceful shutdown")).toBeNull();
    expect(container.querySelector("[role=coordinator]")).toBeNull();
  });

  it("renders the worker editor with graceful shutdown", () => {
    const { container } = renderSection("worker");
    expect(container.querySelector('[id^="ced-worker"]')).not.toBeNull();
    expect(container.querySelector('[id^="ced-coord"]')).toBeNull();
    expect(screen.getByText("Graceful shutdown")).toBeInTheDocument();
    expect(container.querySelector("[role=worker]")).toBeNull();
  });
});
