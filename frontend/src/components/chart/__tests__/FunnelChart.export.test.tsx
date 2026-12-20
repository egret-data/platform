import { describe, it, expect, vi } from "vitest";
import { render } from "@testing-library/react";
import { FunnelChart } from "../FunnelChart";
import { buildFunnelExportSvg } from "../FunnelExportImage";
import { chartImageSvg, FUNNEL_IMAGE_SOURCE_ATTR } from "../export-chart";
import { funnelSteps } from "../echarts/options/funnel";
import { SERIES_PALETTE } from "../echarts/palette";

vi.mock("../echarts/EChartsRenderer", () => ({
  EChartsRenderer: () => <div data-testid="echarts" />,
}));

const cols = [{ name: "stage", type: "varchar" }, { name: "cnt", type: "double" }];
const rows = [["Visited", 100], ["Signed up", 40], ["Paid", 10]];

const draw = (extra: Record<string, unknown> = {}) =>
  render(<FunnelChart columns={cols} rows={rows} dimension="stage" metric="cnt" {...extra} />);

/** Points of the export's band paths, in the order the path writes them (M, L, L, L). */
function pathPoints(d: string): [number, number][] {
  const nums = (d.match(/-?\d+(?:\.\d+)?/g) ?? []).map(Number);
  const pts: [number, number][] = [];
  for (let i = 0; i < nums.length; i += 2) pts.push([nums[i], nums[i + 1]]);
  return pts;
}

describe("FunnelChart — export image", () => {
  it("builds one export SVG from the funnel steps, without adding anything to the on-screen funnel", () => {
    const { container } = draw();
    // The on-screen funnel is still HTML columns with one SVG per band; the export image is not in
    // the page until an export asks for it.
    expect(container.querySelectorAll("[data-funnel-band]")).toHaveLength(2);
    expect(container.querySelectorAll("polygon")).toHaveLength(2);
    expect(container.querySelector("[data-chart-image]")).toBeNull();
    expect(container.querySelector(`[${FUNNEL_IMAGE_SOURCE_ATTR}]`)).not.toBeNull();

    const svg = chartImageSvg(container);
    expect(svg).not.toBeNull();
    expect(svg!.tagName.toLowerCase()).toBe("svg");
    expect(svg!.closest("[data-chart-image]")).not.toBeNull();
    expect(Number(svg!.getAttribute("width"))).toBeGreaterThan(0);
    expect(Number(svg!.getAttribute("height"))).toBeGreaterThan(0);
    // Asking for the image builds it out of band; the card's own DOM is unchanged.
    expect(container.querySelector("[data-chart-image]")).toBeNull();
  });

  it("draws a trapezoid per step after the first, in the funnel colour, with the same falling opacity", () => {
    const { container } = draw();
    const svg = chartImageSvg(container)!;
    const bands = [...svg.querySelectorAll("[data-funnel-export-band]")];
    expect(bands).toHaveLength(2);
    expect(new Set(bands.map((b) => b.getAttribute("fill")))).toEqual(new Set([SERIES_PALETTE[0]]));
    expect(bands.map((b) => Number(b.getAttribute("opacity")))).toEqual([1, 0.7]);
  });

  it("shapes each trapezoid from the two steps it joins, and shares each edge between neighbouring bands", () => {
    const { container } = draw();
    const svg = chartImageSvg(container)!;
    const [a, b] = [...svg.querySelectorAll("[data-funnel-export-band]")].map((p) =>
      pathPoints(p.getAttribute("d")!),
    );
    expect(a).toHaveLength(4);
    expect(b).toHaveLength(4);
    // Path order: left-top, right-top, right-bottom, left-bottom.
    const bandHeight = a[3][1] - a[0][1];
    expect(bandHeight).toBeGreaterThan(0);
    // First band: full left edge (step 1 is the whole flow), right edge 40/100 of the height.
    expect((a[2][1] - a[1][1]) / bandHeight).toBeCloseTo(0.4, 2);
    // Second band: left edge 40/100, right edge 10/100.
    expect((b[2][1] - b[1][1]) / bandHeight).toBeCloseTo(0.1, 2);
    // The edge the first band ends on is the edge the second band starts on.
    expect(b[0][0]).toBeCloseTo(a[1][0], 1);
    expect(b[0][1]).toBeCloseTo(a[1][1], 1);
    expect(b[3][1]).toBeCloseTo(a[2][1], 1);
  });

  it("prints the step names, values, shares and the metric title on the exported image", () => {
    const { container } = draw({ columnSettings: { cnt: { column_title: "Visitors" } } });
    const svg = chartImageSvg(container)!;
    const texts = [...svg.querySelectorAll("text")].map((t) => t.textContent);
    for (const expected of ["Visited", "Signed up", "Paid", "100", "40", "10", "40.00 %", "10.00 %", "Visitors"]) {
      expect(texts).toContain(expected);
    }
    expect(texts.filter((t) => t === "Visitors")).toHaveLength(1);
    expect(texts).not.toContain("cnt");
    // The first step's value is the large, bold one.
    const firstValue = [...svg.querySelectorAll("text")].find((t) => t.textContent === "100")!;
    expect(firstValue.getAttribute("font-weight")).toBe("700");
  });

  it("offers no funnel image in bar mode, and leaves bar's own chart image to ECharts", () => {
    const { container } = draw({ type: "bar" });
    expect(container.querySelector(`[${FUNNEL_IMAGE_SOURCE_ATTR}]`)).toBeNull();
    expect(chartImageSvg(container)).toBeNull();
  });

  it("escapes hostile step names and metric title so the SVG parses as XML with their text preserved", () => {
    const hostile = [
      "</text><script>alert(1)</script>",
      "<image href=x onerror=alert(1)>",
      "\"'&<>",
    ];
    const steps = funnelSteps(cols, hostile.map((name, i) => [name, 100 - i * 30]), {
      dimension: "stage",
      metric: "cnt",
    });
    const markup = buildFunnelExportSvg(steps, {
      width: 2400,
      height: 400,
      metricTitle: "</text><script>alert(2)</script>",
    });
    const doc = new DOMParser().parseFromString(markup, "image/svg+xml");
    expect(doc.querySelector("parsererror")).toBeNull();
    expect(doc.querySelectorAll("script")).toHaveLength(0);
    expect(doc.querySelectorAll("image")).toHaveLength(0);
    expect(doc.querySelectorAll("[onerror]")).toHaveLength(0);
    const texts = [...doc.querySelectorAll("text")].map((t) => t.textContent);
    for (const expected of [...hostile, "</text><script>alert(2)</script>"]) {
      expect(texts).toContain(expected);
    }
  });
});
