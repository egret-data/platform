import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, test, vi } from "vitest";

const fetchMock = vi.fn();
vi.stubGlobal("fetch", fetchMock);
const auth = vi.hoisted(() => ({ me: { platform_roles: [] as string[], permissions: ["dataset:certify"] as string[] } }));
vi.mock("@/auth/useAuth", () => ({ useAuth: () => auth }));
const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn() }));
vi.mock("sonner", () => ({ toast }));

import { MetricsTab } from "@/components/dataset/MetricsTab";
import type { DatasetMetric } from "@/api/datasets";

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

function renderUi(ui: React.ReactElement) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return render(
    <QueryClientProvider client={qc}>
      <MemoryRouter>{ui}</MemoryRouter>
    </QueryClientProvider>,
  );
}

const metric: DatasetMetric = {
  id: "m1", metric_name: "total_revenue", expression: "SUM(revenue)", data_type: "double",
  type_generic: "numeric", verbose_name: "", description: "", ordinal: 0, format: "",
  certified: false, certified_by: "", certification_details: "",
};

describe("MetricsTab certification details (KI-107)", () => {
  beforeEach(() => {
    fetchMock.mockReset();
    toast.error.mockReset();
    toast.success.mockReset();
    auth.me.permissions = ["dataset:certify"];
  });

  test("certifies a metric with the typed note, including markdown-like characters and a long text", async () => {
    fetchMock.mockResolvedValue(json({ id: "ds1", metrics: [] }));
    const user = userEvent.setup();
    renderUi(<MetricsTab ws="eng" datasetId="ds1" metrics={[metric]} />);

    await user.click(screen.getByRole("button", { name: "Certify total_revenue" }));
    const dialog = await screen.findByRole("dialog");
    const note = "**Finance vetted** — see [report](https://example.test) `a|b`\n" + "x".repeat(2000);
    fireEvent.change(within(dialog).getByLabelText(/Details/), { target: { value: note } });
    await user.click(within(dialog).getByRole("button", { name: "Save" }));

    await waitFor(() => expect(fetchMock).toHaveBeenCalled());
    const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit];
    expect(`${String(init.method).toUpperCase()} ${url}`).toBe("PUT /api/ws/eng/datasets/ds1/metrics/m1/certification");
    expect(JSON.parse(String(init.body))).toEqual({ certified: true, details: note });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  test("shows a stored certification note and pre-fills it when editing; empty saves empty", async () => {
    fetchMock.mockResolvedValue(json({ id: "ds1", metrics: [] }));
    const user = userEvent.setup();
    const certified: DatasetMetric = {
      ...metric, certified: true, certified_by: "ana@egret.local",
      certification_details: "Reviewed by finance — **v1**",
    };
    renderUi(<MetricsTab ws="eng" datasetId="ds1" metrics={[certified]} />);

    expect(screen.getByText("Reviewed by finance — **v1**")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Certification total_revenue" }));
    const dialog = await screen.findByRole("dialog");
    const note = within(dialog).getByLabelText(/Details/);
    expect(note).toHaveValue("Reviewed by finance — **v1**");
    fireEvent.change(note, { target: { value: "" } });
    await user.click(within(dialog).getByRole("button", { name: "Save" }));

    await waitFor(() => expect(fetchMock).toHaveBeenCalled());
    const [[, init]] = fetchMock.mock.calls as [string, RequestInit][];
    expect(JSON.parse(String(init.body))).toEqual({ certified: true, details: "" });
  });

  test("withdrawing sends certified false and clears the note", async () => {
    fetchMock.mockResolvedValue(json({ id: "ds1", metrics: [] }));
    const user = userEvent.setup();
    const certified: DatasetMetric = {
      ...metric, certified: true, certified_by: "ana@egret.local", certification_details: "Old note",
    };
    renderUi(<MetricsTab ws="eng" datasetId="ds1" metrics={[certified]} />);

    await user.click(screen.getByRole("button", { name: "Certification total_revenue" }));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("switch"));
    expect(within(dialog).queryByLabelText(/Details/)).toBeNull();
    await user.click(within(dialog).getByRole("button", { name: "Save" }));

    await waitFor(() => expect(fetchMock).toHaveBeenCalled());
    const [[, init]] = fetchMock.mock.calls as [string, RequestInit][];
    expect(JSON.parse(String(init.body))).toEqual({ certified: false, details: "" });
  });

  test("a save failure shows a toast and keeps the typed note", async () => {
    fetchMock.mockResolvedValue(json({ error: "certification refused" }, 403));
    const user = userEvent.setup();
    renderUi(<MetricsTab ws="eng" datasetId="ds1" metrics={[metric]} />);

    await user.click(screen.getByRole("button", { name: "Certify total_revenue" }));
    const dialog = await screen.findByRole("dialog");
    const note = within(dialog).getByLabelText(/Details/);
    fireEvent.change(note, { target: { value: "keep this note" } });
    await user.click(within(dialog).getByRole("button", { name: "Save" }));

    await waitFor(() => expect(toast.error).toHaveBeenCalledWith("certification refused"));
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(note).toHaveValue("keep this note");
  });

  test("a reader without dataset:certify sees the note but no certify control", () => {
    auth.me.permissions = [];
    renderUi(
      <MetricsTab ws="eng" datasetId="ds1"
        metrics={[{ ...metric, certified: true, certified_by: "ana@egret.local", certification_details: "Official revenue" }]} />,
    );
    expect(screen.getAllByText("Official revenue").length).toBeGreaterThan(0);
    expect(screen.queryByRole("button", { name: /Certif/i })).toBeNull();
  });
});
