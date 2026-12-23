// The flag IS the contract with the renderer. A flag that is set
// unconditionally is the bug this file exists to prevent, so each precondition
// is withheld in turn.
import { it, expect, vi, beforeEach } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import PrintObject from "@/routes/print/PrintObject";

const payloadMock = vi.fn();
const dataMock = vi.fn();
vi.mock("@/api/render", () => ({
  fetchRenderPayload: (...a: unknown[]) => payloadMock(...a),
  fetchRenderData: (...a: unknown[]) => dataMock(...a),
}));

// One chart that never reports `finished`, to prove the flag waits for it.
// The brief's own test mocks `@/components/chart/ChartRender`, but the real component that
// dispatches a viz spec to an ECharts option (with an `onFinished` prop added for this task) is
// `ChartRenderer` at `@/components/chart/ChartRenderer` — see task-4-report.md for why.
let finishHandlers: Array<() => void> = [];
// The params each chart was drawn with, in card order.
let drawnParams: unknown[] = [];
let drawnVizTypes: string[] = [];
let drawnRows: unknown[][] = [];
vi.mock("@/components/chart/ChartRenderer", () => ({
  ChartRenderer: ({ onFinished, params, vizType, rows }: { onFinished?: () => void; params: unknown; vizType: string; rows: unknown[][] }) => {
    if (onFinished) finishHandlers.push(onFinished);
    drawnParams.push(params);
    drawnVizTypes.push(vizType);
    drawnRows.push(rows);
    return <div data-testid="chart">{rows.flat().join(",")}</div>;
  },
}));

type CardFixture = Record<string, unknown>;

function chartCard(over: CardFixture = {}): CardFixture {
  return {
    card_id: "k1",
    card_type: "chart",
    ordinal: 0,
    tab_id: null,
    options: {},
    chart_id: "c1",
    title: "A",
    viz_type: "bar",
    params: { spec: { filters: [] } },
    param_mappings: {},
    ...over,
  };
}

function textCard(text: string, over: CardFixture = {}): CardFixture {
  return {
    card_id: "t1",
    card_type: "text",
    ordinal: 0,
    tab_id: null,
    options: { text },
    chart_id: null,
    title: "",
    viz_type: "",
    params: null,
    param_mappings: {},
    dataset: { columns: [], metrics: [] },
    ...over,
  };
}

function renderPrint() {
  return render(
    <MemoryRouter initialEntries={["/embed/print/dashboard/d1?t=tok"]}>
      <Routes><Route path="/embed/print/:kind/:id" element={<PrintObject />} /></Routes>
    </MemoryRouter>,
  );
}

beforeEach(() => {
  // Call history accumulates across tests otherwise, so `mock.calls[0]` would
  // be a PREVIOUS test's request — which is how this file first "passed" the
  // parameter test in isolation and failed it in the suite.
  payloadMock.mockClear();
  dataMock.mockClear();
  finishHandlers = [];
  drawnParams = [];
  drawnVizTypes = [];
  drawnRows = [];
  (window as never as Record<string, unknown>).__EGRET_PRINT_READY__ = undefined;
  Object.defineProperty(document, "fonts", { value: { ready: Promise.resolve() }, configurable: true });
  // Step one describes the object; the rows arrive from step two. The split is
  // what lets the page resolve the dashboard's parameters BEFORE the query runs.
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops",
    parameters: [],
    tabs: [],
    cards: [chartCard()],
  });
  // `columns` is `ColumnMeta[]` (name + engine type), not bare names — matches the real
  // `RenderCardData` contract now that the backend carries real column metadata through.
  dataMock.mockResolvedValue([
    { chart_id: "c1", columns: [{ name: "n", type: "double" }], rows: [[1]] },
  ]);
});

it("does not signal ready while a chart has not finished", async () => {
  renderPrint();
  await waitFor(() => expect(payloadMock).toHaveBeenCalled());
  await new Promise((r) => setTimeout(r, 50));
  expect((window as never as Record<string, unknown>).__EGRET_PRINT_READY__).toBeUndefined();
});

it("signals ready once every chart finishes and fonts resolve", async () => {
  renderPrint();
  await waitFor(() => expect(finishHandlers.length).toBe(1));
  finishHandlers.forEach((f) => f());
  await waitFor(() =>
    expect((window as never as Record<string, unknown>).__EGRET_PRINT_READY__).toBe(true));
});

it("does not signal ready when fonts never resolve", async () => {
  Object.defineProperty(document, "fonts", { value: { ready: new Promise(() => {}) }, configurable: true });
  renderPrint();
  await waitFor(() => expect(finishHandlers.length).toBe(1));
  finishHandlers.forEach((f) => f());
  await new Promise((r) => setTimeout(r, 50));
  expect((window as never as Record<string, unknown>).__EGRET_PRINT_READY__).toBeUndefined();
});

it("marks failure rather than readiness when the payload fetch fails", async () => {
  // A failed page must never be captured. The renderer times out, and the run
  // is recorded `error`.
  payloadMock.mockRejectedValue(new Error("404"));
  renderPrint();
  await waitFor(() =>
    expect((window as never as Record<string, unknown>).__EGRET_PRINT_FAILED__).toBe(true));
  expect((window as never as Record<string, unknown>).__EGRET_PRINT_READY__).toBeUndefined();
});

it("resolves the dashboard's parameter defaults into the data request", async () => {
  // The whole point of the two-step render. Before it, the payload compiled
  // each card from its saved spec alone, so a dashboard's filters never
  // reached the query and the emailed image showed different numbers from the
  // page it claimed to be. A scheduled report has nobody at the keyboard, so
  // the values are the parameters' DEFAULTS — the dashboard as it looks when
  // you open it, which is what the recipient sees if they follow the link.
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops",
    parameters: [
      { id: "p1", slug: "priority", type: "text", operator: "is", default: "1-URGENT" },
    ],
    tabs: [],
    cards: [chartCard({ param_mappings: { p1: "orderpriority" } })],
  });

  renderPrint();
  await waitFor(() => expect(dataMock).toHaveBeenCalled());
  const [, cards] = dataMock.mock.calls[0];
  expect(cards).toEqual([
    {
      chart_id: "c1",
      filters: [{ col: "orderpriority", op: "eq", value: "1-URGENT" }],
      temporal_units: {},
    },
  ]);
});

it("asks for nothing extra when a parameter is not mapped to the card", async () => {
  // A parameter with no mapping does not apply to that card — which is why the
  // mapping travels per card. Sending it anyway would filter a chart the
  // dashboard itself leaves alone.
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops",
    parameters: [
      { id: "p1", slug: "priority", type: "text", operator: "is", default: "1-URGENT" },
    ],
    tabs: [],
    cards: [chartCard({ param_mappings: {} })],
  });

  renderPrint();
  await waitFor(() => expect(dataMock).toHaveBeenCalled());
  expect(dataMock.mock.calls[0][1][0].filters).toEqual([]);
});

// KI-168: the chart box is a fixed 384px with nothing to contain what is drawn in it, so a table
// taller than that ran past the card's border into the next card. jsdom does no layout, so these
// pin the two halves of the rule on the box itself.
it("contains a chart in its fixed box, and lets a table card grow to its rows", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [], tabs: [],
    cards: [
      chartCard({ card_id: "k1", chart_id: "c1", title: "A", viz_type: "bar" }),
      chartCard({ card_id: "k2", chart_id: "c2", title: "B", viz_type: "table" }),
    ],
  });
  dataMock.mockResolvedValue([
    { chart_id: "c1", columns: [{ name: "n", type: "double" }], rows: [[1]] },
    { chart_id: "c2", columns: [{ name: "n", type: "double" }], rows: [[1]] },
  ]);
  const { findAllByTestId } = renderPrint();
  const [bar, table] = (await findAllByTestId("chart")).map((c) => c.closest("[data-print-chart]")!);
  expect(bar.className).toContain("h-96");
  // Clipped to its height only: a horizontal clip cut the chart off on the PDF page.
  expect(bar.className).toContain("overflow-y-clip");
  expect(bar.className).not.toContain("overflow-hidden");
  expect(table.className).not.toContain("h-96");
});

// KI-301: the print page drew each chart with the chart's own settings only, so a PNG or PDF
// report said `order_count` where the dashboard (KI-251) and the chart page say "Orders".
it("draws a card with its dataset's display names and formats under the chart's own settings", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [], tabs: [],
    cards: [chartCard({
      viz_type: "table",
      params: {
        version: 2,
        spec: { metrics: ["order_count"], dimensions: ["orderpriority"], columns: [], filters: [], orderby: [], row_limit: 10, rollup_groups: [] },
        settings: { column_settings: { orderpriority: { column_title: "Priority" } } },
      },
      dataset: {
        columns: [{ column_name: "orderpriority", verbose_name: "Order priority", format: "", semantic_type: "" }],
        metrics: [{ metric_name: "order_count", verbose_name: "Orders", format: "" }],
      },
    })],
  });
  const { findAllByTestId } = renderPrint();
  await findAllByTestId("chart");
  const settings = (drawnParams.at(-1) as { settings: { column_settings: Record<string, { column_title?: string }> } }).settings;
  expect(settings.column_settings.order_count.column_title).toBe("Orders");
  // A Column title set in the chart itself still wins, as on the dashboard.
  expect(settings.column_settings.orderpriority.column_title).toBe("Priority");
});

it("renders tabs in position order with cards in ordinal order, card titles and non-chart cards", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [],
    // Not pre-sorted: the page must order tabs by position and cards by ordinal.
    tabs: [
      { id: "t2", name: "Second tab", position: 1 },
      { id: "t1", name: "First tab", position: 0 },
    ],
    cards: [
      chartCard({ card_id: "k2", tab_id: "t1", ordinal: 5, chart_id: "c2", title: "Top clerks", options: { title: "Top 10 clerks" } }),
      textCard("Alpha text card", { card_id: "k1", tab_id: "t1", ordinal: 1 }),
      { card_id: "k3", card_type: "heading", ordinal: 3, tab_id: "t1", options: { text: "Alpha heading card" }, chart_id: null, title: "", viz_type: "", params: null, param_mappings: {}, dataset: { columns: [], metrics: [] } },
      { card_id: "k4", card_type: "link", ordinal: 0, tab_id: "t2", options: { url: "https://example.com/orders", label: "Beta link card" }, chart_id: null, title: "", viz_type: "", params: null, param_mappings: {}, dataset: { columns: [], metrics: [] } },
      chartCard({ card_id: "k5", tab_id: "t2", ordinal: 2, chart_id: "c5", title: "Revenue trend", options: {} }),
      textCard("Beta text card", { card_id: "k6", tab_id: "t2", ordinal: 4 }),
    ],
  });
  dataMock.mockResolvedValue([
    { chart_id: "c2", columns: [{ name: "n", type: "double" }], rows: [[1]] },
    { chart_id: "c5", columns: [{ name: "n", type: "double" }], rows: [[2]] },
  ]);
  const { container } = renderPrint();
  await waitFor(() => expect(screen.getAllByTestId("chart")).toHaveLength(2));

  expect(screen.getAllByRole("heading").map((h) => h.textContent)).toEqual([
    "Ops", "First tab", "Top 10 clerks", "Second tab", "Revenue trend",
  ]);
  expect(screen.getByText("Alpha text card")).toBeInTheDocument();
  expect(screen.getByText("Alpha heading card")).toBeInTheDocument();
  expect(screen.getByRole("link", { name: "Beta link card" })).toHaveAttribute("href", "https://example.com/orders");
  expect(screen.getByText("Beta text card")).toBeInTheDocument();

  const text = container.textContent ?? "";
  const order = [
    "First tab", "Alpha text card", "Alpha heading card", "Top 10 clerks",
    "Second tab", "Beta link card", "Revenue trend", "Beta text card",
  ];
  const positions = order.map((needle) => text.indexOf(needle));
  expect([...positions].sort((a, b) => a - b)).toEqual(positions);
});

it("applies the card's vizOverride the same way as the dashboard", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [], tabs: [],
    cards: [chartCard({
      params: { version: 2, spec: { filters: [] }, settings: {} },
      options: { vizOverride: { viz_type: "line", columnSettings: { revenue: { column_title: "Revenue (override)" } } } },
    })],
  });
  renderPrint();
  await waitFor(() => expect(drawnVizTypes).toHaveLength(1));
  expect(drawnVizTypes[0]).toBe("line");
  const settings = (drawnParams.at(-1) as { settings?: { column_settings?: Record<string, { column_title?: string }> } }).settings;
  expect(settings?.column_settings?.revenue.column_title).toBe("Revenue (override)");
});

it("requests data only for chart cards", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [], tabs: [],
    cards: [
      chartCard({ card_id: "k1", ordinal: 0, chart_id: "c1" }),
      textCard("A note", { card_id: "k2", ordinal: 1 }),
    ],
  });
  renderPrint();
  await waitFor(() => expect(dataMock).toHaveBeenCalled());
  const [, requestCards] = dataMock.mock.calls[0];
  expect(requestCards.map((c: { chart_id: string }) => c.chart_id)).toEqual(["c1"]);
});

it("renders a dashboard with text cards only, without requesting data, and signals ready", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [], tabs: [],
    cards: [textCard("Just words", { card_id: "k1" })],
  });
  renderPrint();
  expect(await screen.findByText("Just words")).toBeInTheDocument();
  expect(dataMock).not.toHaveBeenCalled();
  await waitFor(() =>
    expect((window as never as Record<string, unknown>).__EGRET_PRINT_READY__).toBe(true));
});

it("renders an empty tab with its own heading", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [],
    tabs: [
      { id: "t1", name: "Empty tab", position: 0 },
      { id: "t2", name: "Data tab", position: 1 },
    ],
    cards: [chartCard({ card_id: "k1", tab_id: "t2", ordinal: 0, chart_id: "c1" })],
  });
  renderPrint();
  expect(await screen.findByRole("heading", { name: "Empty tab" })).toBeInTheDocument();
  expect(screen.getByRole("heading", { name: "Data tab" })).toBeInTheDocument();
  expect(screen.getAllByTestId("chart")).toHaveLength(1);
});

it("keeps each card's own data when two cards use the same chart", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops",
    parameters: [{ id: "p1", slug: "region", type: "text", operator: "is", default: "EU" }],
    tabs: [],
    cards: [
      chartCard({ card_id: "k1", ordinal: 0, chart_id: "c1", title: "Filtered to EU", param_mappings: { p1: "region" } }),
      chartCard({ card_id: "k2", ordinal: 1, chart_id: "c1", title: "All regions", param_mappings: {} }),
    ],
  });
  dataMock.mockResolvedValue([
    { chart_id: "c1", columns: [{ name: "n", type: "double" }], rows: [[42]] },
    { chart_id: "c1", columns: [{ name: "n", type: "double" }], rows: [[7]] },
  ]);
  renderPrint();
  const charts = await screen.findAllByTestId("chart");
  expect(charts.map((c) => c.textContent)).toEqual(["42", "7"]);
  expect(screen.getByRole("heading", { name: "Filtered to EU" })).toBeInTheDocument();
  expect(screen.getByRole("heading", { name: "All regions" })).toBeInTheDocument();
  const [, requestCards] = dataMock.mock.calls[0];
  expect(requestCards).toHaveLength(2);
  expect(requestCards[0].filters).toEqual([{ col: "region", op: "eq", value: "EU" }]);
  expect(requestCards[1].filters).toEqual([]);
});

it("renders an iframe card as a link or its title without embedding it or asking for data", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [], tabs: [],
    cards: [
      { card_id: "n1", card_type: "iframe", ordinal: 0, tab_id: null, options: { title: "Embedded report", iframe: "https://example.com/embed" }, chart_id: null, title: "", viz_type: "", params: null, param_mappings: {}, dataset: { columns: [], metrics: [] } },
      { card_id: "n2", card_type: "iframe", ordinal: 1, tab_id: null, options: { iframe: "https://example.com/other" }, chart_id: null, title: "", viz_type: "", params: null, param_mappings: {}, dataset: { columns: [], metrics: [] } },
    ],
  });
  const { container } = renderPrint();
  expect(await screen.findByRole("link", { name: "Embedded report" })).toHaveAttribute("href", "https://example.com/embed");
  expect(screen.getByRole("link", { name: "https://example.com/other" })).toHaveAttribute("href", "https://example.com/other");
  expect(container.querySelector("iframe")).toBeNull();
  expect(dataMock).not.toHaveBeenCalled();
});

it("renders javascript: and protocol-relative link and iframe urls as plain text, not links", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [], tabs: [],
    cards: [
      { card_id: "n1", card_type: "link", ordinal: 0, tab_id: null, options: { url: "javascript:alert(1)", label: "Evil link" }, chart_id: null, title: "", viz_type: "", params: null, param_mappings: {}, dataset: { columns: [], metrics: [] } },
      { card_id: "n2", card_type: "iframe", ordinal: 1, tab_id: null, options: { title: "Evil frame", iframe: "javascript:alert(1)" }, chart_id: null, title: "", viz_type: "", params: null, param_mappings: {}, dataset: { columns: [], metrics: [] } },
      { card_id: "n3", card_type: "iframe", ordinal: 2, tab_id: null, options: { title: "Proto frame", iframe: "//evil.example/x" }, chart_id: null, title: "", viz_type: "", params: null, param_mappings: {}, dataset: { columns: [], metrics: [] } },
      { card_id: "n4", card_type: "link", ordinal: 3, tab_id: null, options: { url: "//evil.example/x", label: "Proto link" }, chart_id: null, title: "", viz_type: "", params: null, param_mappings: {}, dataset: { columns: [], metrics: [] } },
    ],
  });
  const { container } = renderPrint();
  expect(await screen.findByText("Evil frame")).toBeInTheDocument();
  expect(screen.getByText("Proto frame")).toBeInTheDocument();
  expect(container.querySelectorAll("a")).toHaveLength(0);
  expect(screen.queryByRole("link")).toBeNull();
});

it("does not request data for a chart card with no chart_id", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [], tabs: [],
    cards: [
      chartCard({ card_id: "k0", ordinal: 0, chart_id: null }),
      chartCard({ card_id: "k1", ordinal: 1, chart_id: "c1" }),
    ],
  });
  renderPrint();
  await waitFor(() => expect(dataMock).toHaveBeenCalled());
  const [, requestCards] = dataMock.mock.calls[0];
  expect(requestCards.map((c: { chart_id: string }) => c.chart_id)).toEqual(["c1"]);
});

function sheetChartCard(options: Record<string, unknown>, over: CardFixture = {}): CardFixture {
  return {
    card_id: "s1", card_type: "sheet_chart", ordinal: 0, tab_id: null, options,
    chart_id: null, title: typeof options.title === "string" ? options.title : "", viz_type: "", params: null,
    param_mappings: {}, dataset: { columns: [], metrics: [] }, ...over,
  };
}

it("draws a bordered placeholder with the card's title for a Sheets chart card, never workbook or tab names", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [], tabs: [],
    cards: [sheetChartCard({ title: "Revenue by region", workbook_id: "w1", workbook_name: "Sales plan", tab_name: "Q4 forecast", sheet_chart_id: "sc1" })],
  });
  const { container } = renderPrint();
  const note = await screen.findByText("Sheets charts are not included in exports yet");
  const box = note.closest("[data-print-sheet-chart]");
  expect(box).not.toBeNull();
  expect(box).toHaveClass("border");
  expect(screen.getByRole("heading", { name: "Revenue by region" })).toBeInTheDocument();
  expect(container.textContent).not.toContain("Sales plan");
  expect(container.textContent).not.toContain("Q4 forecast");
  expect(dataMock).not.toHaveBeenCalled();
  await waitFor(() => expect(window.__EGRET_PRINT_READY__).toBe(true));
});

it("draws the Sheets placeholder without a heading when the card has no title, and never falls back to names", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [], tabs: [],
    cards: [sheetChartCard({ workbook_id: "w1", workbook_name: "Sales plan", tab_name: "Q4 forecast" })],
  });
  const { container } = renderPrint();
  expect(await screen.findByText("Sheets charts are not included in exports yet")).toBeInTheDocument();
  expect(screen.queryByRole("heading", { level: 2 })).toBeNull();
  expect(container.textContent).not.toContain("Sales plan");
  expect(container.textContent).not.toContain("Q4 forecast");
});

it("still draws nothing for an unknown card type", async () => {
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [], tabs: [],
    cards: [sheetChartCard({ title: "Mystery" }, { card_type: "future_widget" })],
  });
  const { container } = renderPrint();
  await waitFor(() => expect(window.__EGRET_PRINT_READY__).toBe(true));
  expect(container.textContent).not.toContain("Mystery");
  expect(screen.queryByText("Sheets charts are not included in exports yet")).toBeNull();
});
