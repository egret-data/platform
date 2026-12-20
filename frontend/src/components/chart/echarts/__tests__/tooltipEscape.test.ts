import { describe, it, expect } from "vitest";
import { buildCartesianOption, type CartesianBuildConfig } from "../options/cartesian";
import { buildBoxplotOption } from "../options/boxplot";
import { buildWaterfallOption } from "../options/waterfall";
import { buildSankeyOption } from "../options/sankey";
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
});
