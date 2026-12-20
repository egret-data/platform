import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import PrintObject from "@/routes/print/PrintObject";

/**
 * KI-389 S3 follow-up, print/PDF path: a report can hold a card whose chart's dataset is Blocked
 * for the render's owner. `GET /charts` answers 200 with `params: {}`, and the render payload
 * carries that empty object through. The page must show the refusal — not throw, and not capture
 * an empty chart that reads as "no data" — and must still report the card finished so the
 * renderer's `__EGRET_PRINT_READY__` gate opens.
 *
 * Deliberately does NOT mock `ChartRenderer`, unlike `PrintObject.test.tsx`: the point is the
 * real renderer's blocked branch on this page.
 */
const payloadMock = vi.fn();
const dataMock = vi.fn();
vi.mock("@/api/render", () => ({
  fetchRenderPayload: (...a: unknown[]) => payloadMock(...a),
  fetchRenderData: (...a: unknown[]) => dataMock(...a),
}));

function renderPrint() {
  return render(
    <MemoryRouter initialEntries={["/embed/print/dashboard/d1?t=tok"]}>
      <Routes><Route path="/embed/print/:kind/:id" element={<PrintObject />} /></Routes>
    </MemoryRouter>,
  );
}

beforeEach(() => {
  payloadMock.mockReset();
  dataMock.mockReset();
  (window as never as Record<string, unknown>).__EGRET_PRINT_READY__ = undefined;
  (window as never as Record<string, unknown>).__EGRET_PRINT_FAILED__ = undefined;
  Object.defineProperty(document, "fonts", { value: { ready: Promise.resolve() }, configurable: true });
  payloadMock.mockResolvedValue({
    kind: "dashboard", id: "d1", title: "Ops", parameters: [], tabs: [],
    cards: [{
      card_id: "k1", card_type: "chart", ordinal: 0, tab_id: null, options: {},
      chart_id: "c1", title: "Sales", viz_type: "bar",
      params: {}, param_mappings: {},
    }],
  });
  dataMock.mockResolvedValue([{ chart_id: "c1", columns: [], rows: [] }]);
});

describe("PrintObject with a redacted chart card (KI-389)", () => {
  it("renders the refusal, not an empty chart, and still signals print readiness", async () => {
    expect(() => renderPrint()).not.toThrow();

    expect(await screen.findByText("403 — Forbidden")).toBeInTheDocument();
    expect(screen.getByText(/don.t have access to this chart.s data/i)).toBeInTheDocument();
    expect(screen.queryByText("No data")).not.toBeInTheDocument();

    // The card's own onFinished must still fire; otherwise the renderer waits forever.
    await waitFor(() =>
      expect((window as never as Record<string, unknown>).__EGRET_PRINT_READY__).toBe(true));
    expect((window as never as Record<string, unknown>).__EGRET_PRINT_FAILED__).toBeUndefined();
  });
});
