import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Routes, Route } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import type { ChartFilter, QuerySpec } from "@/api/charts";
import ChartExplore from "../ChartExplore";

const { updateMutate, createMutate } = vi.hoisted(() => ({ updateMutate: vi.fn(), createMutate: vi.fn() }));

const COLUMNS = ["id", "amount", "state", "active", "created_at"];
const SETTINGS = { "table.columns": COLUMNS, "table.metrics": [] as string[] };

function chart(id: string, name: string, filters: ChartFilter[]) {
  return {
    id,
    dataset_id: "d1",
    name,
    description: "",
    viz_type: "table",
    params: {
      version: 2,
      spec: {
        metrics: [],
        dimensions: [],
        columns: COLUMNS,
        filters,
        orderby: [],
        row_limit: 1000,
        rollup_groups: [],
      },
      settings: SETTINGS,
    },
    created_by: null,
    updated_at: "2026-07-01T00:00:00Z",
    folder_id: null,
  };
}

const CHARTS: Record<string, unknown> = {
  "c-plain": chart("c-plain", "Plain table", []),
  "c-existing": chart("c-existing", "Existing filter", [{ col: "state", op: "eq", value: "CA" }]),
  "c-drilled": chart("c-drilled", "Drilled filter", [
    { col: "state", op: "eq", value: "CA" },
    { col: "amount", op: "ge", value: 100 },
  ]),
  "c-month": chart("c-month", "Month bucket", [
    { col: "created_at", op: "ge", value: "2026-01-01" },
    { col: "created_at", op: "lt", value: "2026-02-01" },
  ]),
  "c-missing": chart("c-missing", "Missing column", [
    { col: "ghost", op: "eq", value: "x" },
    { col: "state", op: "eq", value: "CA" },
  ]),
  "c-three": chart("c-three", "Three filters", [
    { col: "state", op: "eq", value: "CA" },
    { col: "amount", op: "ge", value: 100 },
    { col: "active", op: "eq", value: true },
  ]),
};

vi.mock("@/api/charts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/charts")>()),
  useChart: (_ws: string, id: string | null) => ({ data: id ? CHARTS[id] : null, isLoading: false }),
  useChartMutations: () => ({
    create: { mutateAsync: createMutate, isPending: false },
    update: { mutateAsync: updateMutate, isPending: false },
  }),
  useBuildChartData: () => ({ data: undefined, isLoading: false, error: null }),
}));

const TYPES: Record<string, string> = {
  id: "bigint", amount: "double", state: "varchar", active: "boolean", created_at: "timestamp",
};

vi.mock("@/api/useSpecData", () => ({
  useSpecData: (_ws: string, _ds: string | null, spec: QuerySpec | null) => {
    const names = spec ? [...(spec.dimensions ?? []), ...(spec.columns ?? []), ...(spec.metrics ?? [])] : [];
    return {
      columns: names.map((n) => ({ name: n, type: TYPES[n] ?? "varchar" })),
      rows: names.length ? [names.map((n) => (n === "id" ? 1 : `${n}-value`))] : [],
      isLoading: false, error: null, hasResult: !!spec,
    };
  },
}));

vi.mock("@/api/datasets", () => ({
  useDatasets: () => ({ data: [{ id: "d1", name: "Demo Sales" }], isLoading: false }),
  useDataset: () => ({
    data: {
      id: "d1", name: "Demo Sales",
      columns: [
        { column_name: "id", data_type: "bigint", type_generic: "numeric", is_temporal: false },
        { column_name: "amount", data_type: "double", type_generic: "numeric", is_temporal: false },
        { column_name: "state", data_type: "varchar", type_generic: "string", is_temporal: false },
        { column_name: "active", data_type: "boolean", type_generic: "boolean", is_temporal: false },
        { column_name: "created_at", data_type: "timestamp", type_generic: "temporal", is_temporal: true },
      ],
      metrics: [],
    },
    isLoading: false,
  }),
}));

async function mountChart(id: string) {
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/demo/charts/${id}?tab=data`]}>
          <Routes>
            <Route path="/explore/:workspace/charts/:id" element={<ChartExplore />} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

async function pick(name: string, option: string) {
  await userEvent.click(screen.getByRole("combobox", { name }));
  await userEvent.click(await screen.findByRole("option", { name: option }));
}

async function saveAndGetFilters(): Promise<ChartFilter[]> {
  await userEvent.click(screen.getByRole("button", { name: "Update" }));
  await waitFor(() => expect(updateMutate).toHaveBeenCalledTimes(1));
  return updateMutate.mock.calls[0][0].params.spec.filters as ChartFilter[];
}

beforeEach(() => {
  updateMutate.mockReset();
  createMutate.mockReset();
  updateMutate.mockResolvedValue({});
});

describe("the chart filter builder", () => {
  it("adds a numeric between as one chip while the built spec holds two filters", async () => {
    await mountChart("c-plain");
    const group = await screen.findByRole("group", { name: "Filters" });
    await userEvent.click(within(group).getByRole("button", { name: /add filter/i }));
    await pick("Column", "amount");
    await pick("Operator", "between");
    await userEvent.type(screen.getByLabelText("Minimum"), "10");
    await userEvent.type(screen.getByLabelText("Maximum"), "20");
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));

    expect(within(group).getByText("amount between 10 and 20")).toBeInTheDocument();
    expect(within(group).getAllByRole("button", { name: /remove filter/i })).toHaveLength(1);

    expect(await saveAndGetFilters()).toEqual([
      { col: "amount", op: "ge", value: 10 },
      { col: "amount", op: "le", value: 20 },
    ]);
  });

  it("appends a new filter even when the column already has one", async () => {
    await mountChart("c-existing");
    const group = await screen.findByRole("group", { name: "Filters" });
    expect(within(group).getByText("state is CA")).toBeInTheDocument();

    await userEvent.click(within(group).getByRole("button", { name: /add filter/i }));
    await pick("Column", "state");
    await userEvent.type(screen.getByLabelText("Value"), "NY");
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));

    expect(within(group).getByText("state is CA")).toBeInTheDocument();
    expect(within(group).getByText("state is NY")).toBeInTheDocument();
    expect(await saveAndGetFilters()).toEqual([
      { col: "state", op: "eq", value: "CA" },
      { col: "state", op: "eq", value: "NY" },
    ]);
  });

  it("edits a drilled chip in place and keeps every other filter", async () => {
    await mountChart("c-drilled");
    const group = await screen.findByRole("group", { name: "Filters" });
    await userEvent.click(within(group).getByRole("button", { name: "Edit filter: state is CA" }));

    expect(screen.getByRole("combobox", { name: "Column" })).toHaveTextContent("state");
    expect(screen.getByRole("combobox", { name: "Operator" })).toHaveTextContent("is");
    const value = screen.getByLabelText("Value");
    expect(value).toHaveValue("CA");
    await userEvent.clear(value);
    await userEvent.type(value, "NY");
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));

    expect(within(group).getByText("state is NY")).toBeInTheDocument();
    expect(within(group).getByText("amount ≥ 100")).toBeInTheDocument();
    expect(await saveAndGetFilters()).toEqual([
      { col: "state", op: "eq", value: "NY" },
      { col: "amount", op: "ge", value: 100 },
    ]);
  });

  it("keeps an edited chip in its place among the other filters", async () => {
    await mountChart("c-three");
    const group = await screen.findByRole("group", { name: "Filters" });
    await userEvent.click(within(group).getByRole("button", { name: "Edit filter: amount ≥ 100" }));
    const value = screen.getByLabelText("Value");
    await userEvent.clear(value);
    await userEvent.type(value, "200");
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));

    expect(await saveAndGetFilters()).toEqual([
      { col: "state", op: "eq", value: "CA" },
      { col: "amount", op: "ge", value: 200 },
      { col: "active", op: "eq", value: true },
    ]);
  });

  it("shows a drilled month bucket as one between chip and editing it replaces both halves", async () => {
    await mountChart("c-month");
    const group = await screen.findByRole("group", { name: "Filters" });
    expect(within(group).getByText("created_at between 2026-01-01 and 2026-01-31")).toBeInTheDocument();
    expect(within(group).getAllByRole("button", { name: /remove filter/i })).toHaveLength(1);

    await userEvent.click(
      within(group).getByRole("button", { name: "Edit filter: created_at between 2026-01-01 and 2026-01-31" }),
    );
    expect(screen.getByRole("button", { name: "Apply" })).toBeEnabled();
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(await saveAndGetFilters()).toEqual([
      { col: "created_at", op: "ge", value: "2026-01-01" },
      { col: "created_at", op: "lt", value: "2026-02-01" },
    ]);
  });

  it("shows a missing column as an error chip that can only be removed", async () => {
    await mountChart("c-missing");
    const group = await screen.findByRole("group", { name: "Filters" });
    const errorChip = within(group).getByTitle("Column no longer in dataset — remove this filter");
    expect(errorChip).toHaveClass("border-destructive");
    expect(within(group).queryByRole("button", { name: /Edit filter: ghost/ })).toBeNull();

    await userEvent.click(within(group).getByRole("button", { name: "Remove filter ghost" }));
    expect(within(group).queryByTitle("Column no longer in dataset — remove this filter")).toBeNull();
    expect(within(group).getByText("state is CA")).toBeInTheDocument();
    expect(await saveAndGetFilters()).toEqual([{ col: "state", op: "eq", value: "CA" }]);
  });
});
