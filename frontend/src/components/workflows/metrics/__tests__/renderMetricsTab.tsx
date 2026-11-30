import { render } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import FlowMetricsTab from "@/components/workflows/metrics/FlowMetricsTab";
import { FakeWorkflowServer, WS } from "@/routes/workflows/__tests__/fakeWorkflowServer";

export const NAMESPACE = "company.team";
export const FLOW_KEY = "hello";

/** The flow's Metrics tab against `server` (real orval hooks over the stubbed `fetch`). */
export function renderMetricsTab(server: FakeWorkflowServer) {
  server.install();
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter>
        <FlowMetricsTab ws={WS} namespace={NAMESPACE} flowKey={FLOW_KEY} />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}
