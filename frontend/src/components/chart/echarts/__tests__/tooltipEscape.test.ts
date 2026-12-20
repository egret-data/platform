import { describe, it, expect } from "vitest";
import { buildCartesianOption, type CartesianBuildConfig } from "../options/cartesian";
import { buildBoxplotOption } from "../options/boxplot";
import { buildWaterfallOption } from "../options/waterfall";
import { buildSankeyOption } from "../options/sankey";
import { buildMapOption } from "../options/map";
import { itemTooltip } from "../base";

const HOSTILE = [
  "<img src=x onerror=alert(1)>",
  `"'&<>`,
];

const parse = (html: string) => {
  const el = document.createElement("div");
  el.innerHTML = html;
  return el;
};

const expectInert = (html: string, hostile: string) => {
  expect(html).not.toContain("<img");
  const el = parse(html);
  expect(el.querySelector("img, script, svg, iframe")).toBeNull();
  expect([...el.querySelectorAll("*")].some((n) => n.hasAttribute("onerror"))).toBe(false);
  expect(el.textContent).toContain(hostile);
};

describe("chart tooltips escape data-derived text", () => {
  it.each(HOSTILE)("cartesian tooltip escapes the header, series and extra metric title (%s)", (hostile) => {
    const cols = [
      { name: "cat", type: "varchar" },
      { name: "revenue", type: "double" },
      { name: "avg_price", type: "double" },
    ];
    const opt = buildCartesianOption(cols, [[hostile, 10, 4.5]], {
      kind: "bar",
      xAxis: "cat",
      yMetrics: ["revenue"],
      tooltipMetrics: ["avg_price"],
      columnSettings: { avg_price: { column_title: hostile } },
    } as CartesianBuildConfig) as unknown as { tooltip: { formatter: (p: unknown) => string } };
    const html = opt.tooltip.formatter([
      { axisValueLabel: hostile, name: hostile, seriesName: hostile, value: 10, marker: "●", dataIndex: 0 },
    ]);
    expectInert(html, hostile);
  });

  it.each(HOSTILE)("box plot tooltip escapes the category (%s)", (hostile) => {
    const cols = [{ name: "g", type: "varchar" }, { name: "v", type: "double" }];
    const opt = buildBoxplotOption(cols, [[hostile, 1], [hostile, 2], [hostile, 3]], {
      category: "g",
      value: "v",
    }) as unknown as { tooltip: { formatter: (p: unknown) => string } };
    expectInert(opt.tooltip.formatter({ seriesType: "boxplot", dataIndex: 0 }), hostile);
    expectInert(opt.tooltip.formatter({ seriesType: "scatter", data: [0, 2] }), hostile);
  });

  it.each(HOSTILE)("shared item tooltip escapes the name and value (%s)", (hostile) => {
    const html = itemTooltip((v) => String(v), { percent: true }).formatter({
      name: hostile,
      value: hostile,
      percent: 50,
    });
    expectInert(html, hostile);
  });

  it.each(HOSTILE)("waterfall tooltip escapes the category (%s)", (hostile) => {
    const cols = [{ name: "m", type: "varchar" }, { name: "delta", type: "double" }];
    const opt = buildWaterfallOption(cols, [[hostile, 10]], {
      xAxis: "m",
      metric: "delta",
      showTotal: false,
    }) as unknown as { tooltip: { formatter: (p: unknown) => string } };
    const html = opt.tooltip.formatter([{ seriesIndex: 1, dataIndex: 0, name: hostile }]);
    expectInert(html, hostile);
  });

  it.each(HOSTILE)("sankey tooltip escapes node and edge names (%s)", (hostile) => {
    const cols = [{ name: "s", type: "varchar" }, { name: "t", type: "varchar" }, { name: "v", type: "double" }];
    const opt = buildSankeyOption(cols, [[hostile, "X", 10]], {
      source: "s",
      target: "t",
      metric: "v",
    }) as unknown as { tooltip: { formatter: (p: unknown) => string } };
    expectInert(opt.tooltip.formatter({ dataType: "node", name: hostile }), hostile);
    expectInert(
      opt.tooltip.formatter({ dataType: "edge", data: { source: hostile, target: "X" }, value: 10 }),
      hostile,
    );
  });

  const HOSTILE_COLOR = `red"><img src=x onerror=alert(1)>`;

  it.each(["increaseColor", "decreaseColor", "totalColor"] as const)(
    "waterfall tooltip escapes the %s swatch",
    (field) => {
      const cols = [{ name: "m", type: "varchar" }, { name: "delta", type: "double" }];
      const opt = buildWaterfallOption(cols, [["A", 10], ["B", -4]], {
        xAxis: "m",
        metric: "delta",
        showTotal: true,
        [field]: HOSTILE_COLOR,
      }) as unknown as { tooltip: { formatter: (p: unknown) => string } };
      const index = field === "increaseColor" ? 0 : field === "decreaseColor" ? 1 : 2;
      const html = opt.tooltip.formatter([{ seriesIndex: 1, dataIndex: index }]);
      const el = parse(html);
      expect(html).not.toContain("<img");
      expect(el.querySelector("img, script, svg, iframe")).toBeNull();
      expect([...el.querySelectorAll("*")].some((n) => n.hasAttribute("onerror"))).toBe(false);
      const dot = [...el.querySelectorAll("span")].find((s) =>
        (s.getAttribute("style") ?? "").includes("background:"),
      );
      expect(dot?.getAttribute("style")).toContain(HOSTILE_COLOR);
    },
  );

  it.each(HOSTILE)("scatterXY tooltip escapes point name, metric names and formatted values (%s)", (hostile) => {
    const xs = `${hostile}-x`;
    const ys = `${hostile}-y`;
    const bs = `${hostile}-b`;
    const es = `${hostile}-e`;
    const cols = [
      { name: "d", type: "varchar" },
      { name: xs, type: "double" },
      { name: ys, type: "double" },
      { name: bs, type: "double" },
      { name: es, type: "double" },
    ];
    const opt = buildCartesianOption(cols, [[hostile, 1, 2, 3, 4]], {
      kind: "scatter",
      xAxis: "d",
      xMetric: xs,
      yMetrics: [ys],
      bubbleMetric: bs,
      tooltipMetrics: [es],
      metricTypes: { [xs]: "varchar", [ys]: "varchar", [bs]: "varchar", [es]: "varchar" },
      columnSettings: { [es]: { column_title: hostile } },
    } as CartesianBuildConfig) as unknown as { tooltip: { formatter: (p: unknown) => string } };
    const html = opt.tooltip.formatter({
      data: { name: hostile, metric: ys, bubble: hostile, extra: [{ metric: es, value: hostile }] },
      value: [hostile, hostile],
    });
    expectInert(html, hostile);
  });

  it.each(HOSTILE)("pin map tooltip escapes pin name, column label and formatted value (%s)", (hostile) => {
    const opt = buildMapOption(
      [
        { name: "city", type: "varchar" },
        { name: "lat", type: "double" },
        { name: "lon", type: "double" },
        { name: "note", type: "varchar" },
      ],
      [[hostile, 1, 2, hostile]],
      {
        echartsName: "us_states",
        type: "pin",
        latitude: "lat",
        longitude: "lon",
        normalize: (v: unknown) => String(v),
        tooltipColumns: ["note"],
        columnLabels: { note: hostile },
        formatColumn: () => hostile,
      },
    ) as unknown as { tooltip: { formatter: (p: unknown) => string } };
    expectInert(
      opt.tooltip.formatter({ name: hostile, value: [2, 1], data: { extra: [{ col: "note", value: hostile }] } }),
      hostile,
    );
    expectInert(
      opt.tooltip.formatter({ name: hostile, value: [2, 1], data: { extra: [{ col: hostile, value: hostile }] } }),
      hostile,
    );
  });
});
