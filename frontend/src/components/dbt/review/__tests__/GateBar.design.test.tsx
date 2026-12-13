import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { GateBar } from "@/components/dbt/review/GateBar";
import { PolicyPanel } from "@/components/dbt/review/PolicyPanel";
import type { DbtDesignRefDto } from "@/api/designs.contract";

const h = vi.hoisted(() => ({ gate: null as unknown, policy: null as unknown }));
vi.mock("@/api/generated/dbt/dbt", async (orig) => ({
  ...(await orig<typeof import("@/api/generated/dbt/dbt")>()),
  useDbtGetPolicy: () => ({ data: { status: 200, data: h.policy }, isLoading: false, isError: false, error: null, refetch: () => undefined }),
  useDbtGetGate: () => ({ data: { status: 200, data: h.gate }, isLoading: false, isError: false, error: null, refetch: () => undefined }),
}));
vi.mock("@/components/dbt/review/MergeControl", () => ({ MergeControl: () => null }));

const req = (kind: string, label: string, summary: string) => ({
  id: "design_record", title: "Approved design", status: "unmet", summary, waiting_on: [], evidence: {},
  fix: { text: "Get the design approved.", action: { kind, label } },
});
const gate = (r: ReturnType<typeof req>) => ({
  can_merge: false, head_sha: "abcdef1234", next_step: { text: "Get the design approved." },
  classification: { class: "model_changing", overridden_to: null }, policy: { source: "egret_yml", source_sha: null, floor_applied: false, errors: [] },
  requirements: [r],
});
const cr = { number: 7, status: "open", ci: { state: "passed" }, viewer_can: { rerun_ci: false } } as never;
const DESIGN: DbtDesignRefDto = { name: "orders-daily", title: "Orders daily", state: "in_review", project_id: "p1", approved_revision: null, approved_by: null, approved_at: null };

function renderBar(props: { design?: DbtDesignRefDto | null; onLinkDesign?: () => void; onTab?: (t: string) => void } = {}) {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <GateBar ws="acme" projectId="p1" cr={cr} hostUrl={null} onTab={(props.onTab ?? vi.fn()) as never} design={props.design} onLinkDesign={props.onLinkDesign} />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => { h.gate = null; });

describe("GateBar design fixes", () => {
  it("link_design opens the picker through onLinkDesign", async () => {
    h.gate = gate(req("link_design", "Link a design", "This change has no linked design."));
    const onLink = vi.fn();
    renderBar({ onLinkDesign: onLink });
    await userEvent.click(within(screen.getByTestId("req-design_record")).getByRole("button", { name: "Link a design" }));
    expect(onLink).toHaveBeenCalledOnce();
  });

  it("link_design falls back to the Overview tab when nothing handles it", async () => {
    h.gate = gate(req("link_design", "Link a design", "No design."));
    const onTab = vi.fn();
    renderBar({ onTab });
    await userEvent.click(screen.getByRole("button", { name: "Link a design" }));
    expect(onTab).toHaveBeenCalledWith("overview");
  });

  it("open_design links to the Design page and shows the server's reason", () => {
    h.gate = gate(req("open_design", "Open design", "The linked design is in review, not approved."));
    renderBar({ design: DESIGN });
    expect(screen.getByRole("link", { name: "Open design" })).toHaveAttribute("href", "/pipelines/acme/designs/p1/orders-daily");
    expect(screen.getByText("The linked design is in review, not approved.")).toBeInTheDocument();
    expect(screen.getByText("Not met")).toBeInTheDocument();
  });

  it("open_design without a design ref goes to Overview", async () => {
    h.gate = gate(req("open_design", "Open design", "x"));
    const onTab = vi.fn();
    renderBar({ onTab });
    await userEvent.click(screen.getByRole("button", { name: "Open design" }));
    expect(onTab).toHaveBeenCalledWith("overview");
  });
});

describe("Policy panel: design gate", () => {
  const policy = (design_gate: Record<string, unknown>) => ({
    source: "default", source_sha: null, loaded_at: null, errors: [], overridden_by_floor: [],
    effective: {
      version: 1, review: { required_approvals: 1, dismiss_stale: true, allow_self_approval: false, model_extending: null },
      merge: { methods: ["squash"], require_mergeable: true }, checks: { required: [] }, owners: [], project_owners: [], protected_paths: [], design_gate,
    },
    floor: { min_approvals: 1, forbid_self_approval: true, required_checks: [], allow_override: false },
  });
  const show = (design_gate: Record<string, unknown>) => {
    h.policy = policy(design_gate);
    render(<MemoryRouter><PolicyPanel ws="acme" projectId="p1" /></MemoryRouter>);
    return screen.getByText("Design record").closest("div")!;
  };

  it("says a linked design must be approved when require is approved", () => {
    expect(show({ enabled: true, path: "docs/designs", status: "approved", require: "approved" })).toHaveTextContent("A design linked to the change must be approved");
  });
  it("keeps the file wording for require changed", () => {
    expect(show({ enabled: true, path: "docs/design.md", status: "approved", require: "changed" })).toHaveTextContent("Required in docs/design.md with status approved");
  });
  it("says not required when off", () => {
    expect(show({ enabled: false, path: "", status: "", require: "changed" })).toHaveTextContent("Not required");
  });
});
