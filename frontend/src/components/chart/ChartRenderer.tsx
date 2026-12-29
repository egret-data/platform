// src/components/chart/ChartRenderer.tsx
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type {
  AnyChartParams, BoxplotConfig, CartesianConfig, FunnelConfig, GaugeConfig,
  PieConfig, ProgressConfig, QuerySpec, SankeyConfig, ScalarConfig, SmartScalarConfig, VizType, WaterfallConfig,
} from "@/api/charts";
import type { PivotConfig } from "@/components/chart/viz/pivot";
import { EMPTY_SPEC, isCartesianViz } from "@/api/charts";
import { vizConfig, shellSettings } from "@/components/chart/viz/renderConfig";
import type { DrillContext, DrillDim } from "@/components/chart/drill";
import { EChartsRenderer, type EChartsPointClick, type EChartsSize } from "@/components/chart/echarts/EChartsRenderer";
import { buildCartesianOption, type CartesianBuildConfig } from "@/components/chart/echarts/options/cartesian";
import { cartesianMeta, type CartesianMeta } from "@/components/chart/echarts/options/cartesianMeta";
import {
  buildPieOption, buildPieLegend, buildPieHole, buildPieHoleGraphic, pieLegendPlacement, pieHasSlices,
  buildPieBreakdown, pieSliceDrillPath,
} from "@/components/chart/echarts/options/pie";
import { PieBreakdown } from "@/components/chart/PieBreakdown";
import { PieLegend } from "@/components/chart/PieLegend";
import { useElementSize } from "@/components/chart/useElementSize";
import { cn } from "@/lib/utils";
import { buildGaugeOption, type GaugeBuildConfig } from "@/components/chart/echarts/options/gauge";
import { BoxplotOutliersNotShownNotice, BoxplotRowLimitNotice, boxplotOutliersNotShownNotice, boxplotRowLimitNotice } from "@/components/chart/BoxplotRowLimitNotice";
import { FunnelChart } from "@/components/chart/FunnelChart";
import { buildWaterfallOption, type WaterfallBuildConfig } from "@/components/chart/echarts/options/waterfall";
import { boxplotOutliersDropped, buildBoxplotOption, isAggregatedBoxplotResult, type BoxplotBuildConfig } from "@/components/chart/echarts/options/boxplot";
import { buildSankeyOption, sankeyProblem, type SankeyBuildConfig } from "@/components/chart/echarts/options/sankey";
import { ChartTable, type ResultColumn } from "@/components/chart/ChartTable";
import { PivotTable } from "@/components/chart/pivot/PivotTable";
import { BigNumber } from "@/components/chart/BigNumber";
import { ProgressChart } from "@/components/chart/ProgressChart";
import { SmartScalarChart } from "@/components/chart/SmartScalarChart";
import { ObjectDetail } from "@/components/chart/ObjectDetail";
import { MapChart } from "@/components/chart/MapChart";

/** KI-389: a chart whose dataset is Blocked for the caller arrives with `params: {}`. */
function specOf(params: AnyChartParams): QuerySpec {
  return params.spec ?? EMPTY_SPEC;
}

/** `message` defaults to the empty-RESULT wording every viz shares. A caller passes its own when
 * the result was not empty — the pie's is the case that needs it: rows came back and none of them
 * is something a share can be taken of. */
const EmptyState = ({ message = "No data" }: { message?: string }) => (
  <div className="flex h-full items-center justify-center text-sm text-muted-foreground">{message}</div>
);

/** KI-389 (S3): what a chart whose dataset is Blocked for the caller draws. The server keeps the
 *  chart listed but answers HTTP 200 with `params: {}` — no spec, no column names — so there is
 *  nothing to query and nothing to draw. Saying the refusal out loud is the point: an empty
 *  canvas is indistinguishable from "this query returned no rows", which is the wrong answer. */
const BlockedState = () => (
  <div
    role="status"
    className="flex h-full flex-col items-center justify-center gap-1 px-3 text-center text-sm text-muted-foreground"
  >
    <p className="font-medium text-foreground">403 — Forbidden</p>
    <p>{"You don't have access to this chart's data."}</p>
  </div>
);

/** Stable stand-in for an omitted `metricTypes` prop. A `= {}` default parameter allocates a
 * fresh object on every render, which would defeat any memo downstream that depends on it. */
const NO_METRIC_TYPES: Record<string, string> = {};

/**
 * Fires `onFinished` once after mount — for the branches below with no ECharts `finished` event of
 * their own to forward (a plain result table, a big number, an empty-result message) because they
 * draw synchronously, in the one React commit that mounts them, with nothing further coming.
 *
 * Its own component because hooks cannot live in `ChartRenderer` past its early returns (see the
 * other small components above), and this is the one every early-return branch shares rather than
 * a bespoke `useEffect` in each.
 */
function FinishedOnMount({ onFinished, children }: { onFinished?: () => void; children: ReactNode }) {
  useEffect(() => {
    onFinished?.();
    // Fires once per mount, deliberately: a caller (the print route) that already counted this
    // card as finished must not see a second, unmatched call just because a sibling's state
    // change re-rendered this one — `onFinished`'s identity is stable there (a plain arrow that
    // increments a counter) precisely so this dependency list can be empty.
  }, []);
  return <>{children}</>;
}

/**
 * The pie branch, as its own component purely so the option can be memoised: pie is one of the
 * vizzes whose `option` is a FUNCTION of the measured container size (so are the other size-function
 * components below, which all have this component's shape for the same reason — named as a set
 * rather than listed, since a list correct today is the trap the branches below already argue
 * against, and the last conversion falsified exactly this sentence), and EChartsRenderer's
 * `[option]` effect re-applies the whole option whenever that identity changes.
 * For pie, re-applying means re-running buildPieOption's per-slice fit pass — real canvas
 * `measureText` for every slice in every ring. Built inline in ChartRenderer, that arrow was
 * fresh on every render of whatever renders the chart (a hover, a filter chip, a sibling's
 * state change), so the measurement pass ran far more often than the resize path
 * EChartsRenderer's rAF coalescing already guards — a strictly bigger version of the same cost.
 *
 * Hooks can't live in ChartRenderer itself past its early returns, and a component boundary is
 * cheaper than a memo that runs for every viz type.
 */
function PieChart({ params, columns, rows, metricTypes, onValueClick, onFinished }: {
  params: AnyChartParams;
  columns: ResultColumn[];
  rows: unknown[][];
  metricTypes: Record<string, string>;
  onValueClick?: (ctx: DrillContext, x: number, y: number) => void;
  onFinished?: () => void;
}) {
  const pie = vizConfig<PieConfig>("pie", params);
  const { columnSettings } = shellSettings(params);
  const spec = specOf(params);
  // Keyed by column name, same shape as the spec map itself — each ring looks up its own
  // dimension's unit rather than ChartRenderer resolving just the first one.
  const dimensionUnits = spec.temporal_units;

  // A VALUE key, deliberately not an identity dep list. `params` cannot be one: every real call
  // site rebuilds it from scratch on each render (ChartExplore's `previewParams()` spreads a
  // fresh object, the dashboard's `applyVizOverride()` returns a new one), so `[params]` would
  // memoise nothing at all while looking like it did. Same for `metricTypes`, which ChartExplore
  // rebuilds with `Object.fromEntries` every render. All four of these are small, flat setting
  // records; stringifying them once per render costs nothing next to the per-slice canvas
  // measurement it saves. `columns`/`rows` stay identity deps — they're the big objects, and
  // they come straight from the query cache, which does keep them stable between renders.
  const settingsKey = JSON.stringify([pie, columnSettings, metricTypes, dimensionUnits]);
  const input = useMemo(
    // Spread rather than list the fields, for the same reason the cartesian branch does: this
    // was a hand-maintained whitelist and it silently dropped decimals, sliceNames,
    // hiddenSlices and sliceOrder — making slice rename, hide, reorder and percent precision
    // unreachable from the app despite being fully implemented and exposed in the panel.
    () => ({ ...pie, columnSettings, metricTypes, dimensionUnits }),
    // settingsKey encodes all four of them by value, so nothing here can go stale — a config or
    // format edit changes the key and rebuilds. Listing them as well would defeat the point.
    [settingsKey],
  );
  // The legend is markup beside the chart, so THIS element is the whole host (chart + legend) and
  // the placement decision is made from its size — `pieLegendPlacement` is the one place that
  // decides, and the answer is handed to the option builder rather than re-derived there from a
  // size that by then means something different (the chart's own box, already legend-free, which
  // EChartsRenderer measures for itself).
  const hostRef = useRef<HTMLDivElement>(null);
  const placement = pieLegendPlacement(useElementSize(hostRef));

  // The arcs-to-markup alternative, from the same `input` the chart is drawn from, so the two
  // cannot disagree about hidden slices, renames, Other-folding or number formatting. It returns
  // nothing below two rings — a single-ring pie is already read in full by `ariaDescription`.
  const breakdown = useMemo(() => buildPieBreakdown(columns, rows, input), [columns, rows, input]);

  // Ephemeral, per-mount: which ring-0 slices the reader has clicked off. Deliberately NOT stored
  // in the chart's settings — this replaces the ECharts legend's own click-to-hide, which was
  // never persisted either (that is what `pie.hiddenSlices` is for).
  const [toggledOff, setToggledOff] = useState<string[]>([]);
  // The legend needs the same toggle list the option is built with, because a toggled-off slice is
  // not in the sunburst's datum list at all and every index after it shifts down — see
  // `PieLegendEntry.sliceDataIndex`. It still LISTS every entry; only the index is withheld.
  const legendCfg = useMemo(() => ({ ...input, toggledOffSlices: toggledOff }), [input, toggledOff]);
  const legend = useMemo(() => buildPieLegend(columns, rows, legendCfg), [legendCfg, columns, rows]);

  // The slice under the pointer, from either direction — the chart or the legend. HOVER IS
  // DELIBERATELY NOT A DEPENDENCY OF `option` BELOW: building that option runs a per-slice
  // `measureText` fit pass over every ring, and re-applying it would additionally tear the sunburst
  // down and re-init it — losing, mid-hover, the very emphasis state the hover is producing.
  // Everything hover-driven therefore lands somewhere cheap: the centre readout as a merge-mode
  // `graphic` overlay (see `overlay`), the legend as ordinary markup, and the chart's own emphasis
  // as a `dispatchAction`.
  const [hovered, setHovered] = useState<{
    name: string;
    value: unknown;
    fromLegend: boolean;
    /** The ring-0 ancestor's name — which legend entry stays lit. Its own name at ring 0. */
    rootName: string;
    /** Legend hovers only: the datum the chart should hold in emphasis. */
    dataIndex?: number;
  } | null>(null);

  const chartCfg = useMemo(
    () => ({ ...input, legendPlacement: placement, toggledOffSlices: toggledOff }),
    [input, placement, toggledOff],
  );

  const option = useMemo(
    // `undefined` here is buildPieOption's own measureText param (position 4) — its default (a
    // real canvas measurer) is exactly what production wants; `size` (the measured container
    // from EChartsRenderer) fills containerSize (position 5) — see that function's doc comment.
    () => (size: EChartsSize) => buildPieOption(columns, rows, chartCfg, undefined, size),
    [chartCfg, columns, rows],
  );

  // What the hole says. Built once per data/config change and then merely FORMATTED per hover, so
  // pointing at a slice costs two text measurements rather than another pass over the rows.
  const hole = useMemo(() => buildPieHole(columns, rows, input), [input, columns, rows]);
  const overlay = useMemo(
    () =>
      hole.shown
        ? (size: EChartsSize) => ({ graphic: buildPieHoleGraphic(hole, chartCfg, hovered, size) })
        : undefined,
    [hole, chartCfg, hovered],
  );

  // NOTHING TO DRAW — rows, but no wedge among them (see `pieHasSlices`). ChartRenderer's shared
  // `rows.length === 0` guard cannot see this case, and what used to happen was an empty sunburst:
  // a blank rectangle, with the chart's own aria description already saying "No data." to anyone
  // reading it that way. Placed after every hook, since the count depends on the same memoised
  // config they do.
  const hasSlices = useMemo(() => pieHasSlices(columns, rows, input), [input, columns, rows]);

  // "No values to chart" below is a terminal state ECharts never draws — fire directly rather than
  // via the chart's own `onFinished`, the same split `ChartRenderer`'s other empty-result branches
  // make with `FinishedOnMount`. Declared here, ahead of the early return, per the rules of hooks.
  useEffect(() => {
    if (!hasSlices) onFinished?.();
  }, [hasSlices, onFinished]);

  const chart = (
    <EChartsRenderer
      key="chart"
      option={option}
      overlay={overlay}
      className="min-h-0 min-w-0 flex-1"
      onFinished={onFinished}
      // A sunburst node carries its own name and value on the hover event, so the readout needs no
      // lookup back into the data at all. `treePathInfo[1]` is the ring-0 slice this one descends
      // from (entry 0 being ECharts' virtual root) — the legend entry that names its colour family,
      // and so the one that stays lit while everything else fades.
      onPointHover={(p) => setHovered(p ? {
        name: p.name ?? "",
        // The datum's OWN figure, not the one ECharts laid the wedge out with: a sub-0.5% slice is
        // drawn at the floor so it can be pointed at (options/pie.ts, MIN_DRAWN_SLICE_FRACTION),
        // and the hole is a readout — it must say what the slice is worth. `?? p.value` is the
        // path every other viz takes, none of which draws anything but its own value.
        value: (p.data as { rawValue?: unknown } | undefined)?.rawValue ?? p.value,
        fromLegend: false,
        rootName: p.treePathInfo?.[1]?.name ?? p.name ?? "",
      } : null)}
      // Only the LEGEND direction dispatches, which is why only the legend path sets `dataIndex`:
      // when the pointer is on the chart, ECharts is already running its own emphasis/blur for the
      // element under it, and asking for a second one would fight it. Metabase draws the same line,
      // for the same reason.
      highlightDataIndex={hovered?.dataIndex}
      onPointClick={onValueClick && pie.dimensions?.[0] ? (p) => {
        // The slice's whole root-to-here path in RAW dimension values, from the datum's own
        // aggregation key. Three things the old `{ col: dimensions[ring], value: p.name }` got
        // wrong, all of them silent:
        //   - a nested slice contributed only its own ring, so "Widgets" under "North" drilled to
        //     every region's Widgets — the answer to a question nobody asked;
        //   - a folded bucket drilled to `= 'Other'`, which matches no row at all;
        //   - a bucketed date drilled to the instant the label shows instead of the period it
        //     stands for, the same under-report the table, the pivot and the cartesian had.
        const path = pieSliceDrillPath((p.data as { key?: string } | undefined)?.key);
        if (!path) return; // an Other bucket, or a datum with no key — nothing single to filter by
        const dims: DrillDim[] = [];
        path.forEach((value, ring) => {
          const col = pie.dimensions![ring];
          if (!col) return;
          const unit = spec.temporal_units?.[col];
          dims.push(unit ? { col, value, unit } : { col, value });
        });
        if (dims.length === 0) return;
        onValueClick({ dims }, p.x, p.y);
      } : undefined}
    />
  );
  const legendEl = (
    <PieLegend
      key="legend"
      entries={legend}
      placement={placement}
      toggledOff={toggledOff}
      onToggle={(name) =>
        setToggledOff((prev) => (prev.includes(name) ? prev.filter((n) => n !== name) : [...prev, name]))
      }
      highlighted={hovered?.rootName ?? null}
      onHover={(name) => {
        const entry = name != null ? legend.find((e) => e.name === name) : undefined;
        setHovered(entry
          ? { name: entry.name, value: entry.value, fromLegend: true, rootName: entry.name, dataIndex: entry.sliceDataIndex }
          : null);
      }}
    />
  );

  // "No values to chart", not "No data": the query DID return rows — a pie just cannot show a
  // share of a column that is all zeros. Said in the shell's own empty state rather than as
  // Metabase's grey "Other" disc, because egret has one and because a full circle in a single
  // colour reads as one category worth everything.
  if (!hasSlices) return <EmptyState message="No values to chart" />;

  // The column goes to the LEFT of the chart (where Metabase's is, and where the ECharts side
  // legend was); the block goes underneath. Keyed children rather than two branches, so flipping
  // placement on a resize never remounts the chart — a remount would re-init ECharts and re-run
  // the whole per-slice fit pass from scratch.
  //
  // `hostRef` sits on the chart+legend row, NOT on the outer element, so the breakdown's closed
  // summary can never feed back into `pieLegendPlacement` — measuring the outer one would let the
  // disclosure's own height change the side/bottom answer, and opening it would change it again.
  return (
    <div className="flex h-full w-full min-h-0 min-w-0 flex-col">
      <div ref={hostRef} className={cn("flex min-h-0 min-w-0 flex-1", placement === "side" ? "flex-row" : "flex-col")}>
        {placement === "side" ? [legendEl, chart] : [chart, legendEl]}
      </div>
      <PieBreakdown breakdown={breakdown} />
    </div>
  );
}

/**
 * The cartesian branch, as its own component for the same reason `PieChart` is one: the `option`
 * becomes a FUNCTION of the measured size, and `EChartsRenderer`'s `[option]` effect re-applies
 * the whole option whenever that function's identity changes. Built inline, the arrow would be
 * fresh on every render of whatever renders the chart — a hover, a filter chip, a sibling's state
 * change — and each one would re-run the builder and re-apply the option.
 *
 * Hooks cannot live in `ChartRenderer` itself past its early returns, so this is a component
 * rather than a memo.
 *
 * Both memos are keyed on the SAME dependencies on purpose: `cartesianMeta` builds the option a
 * second time (see its doc comment — it reads `__foldedCategory` and `series[].__raw` off a build
 * rather than reimplementing the folding rules), so that second build has to be pinned to data and
 * config changes too, or it runs on every render.
 */
function CartesianChart({ columns, rows, cfg, onPointClick, onFinished }: {
  columns: ResultColumn[];
  rows: unknown[][];
  cfg: CartesianBuildConfig;
  /** The drill handler, handed the same `meta` this component derived — the click needs to know
   *  the folded bucket and each series' raw value, and neither can be read back off a
   *  function-valued option. A fresh arrow per render is fine here and deliberately not memoised:
   *  `EChartsRenderer` keeps the handler in a ref it reassigns during render (`clickRef.current`)
   *  and subscribes to ECharts' click ONCE, in its mount-only effect — `onPointClick` is in none
   *  of its four dependency arrays, so a new identity costs one property assignment and nothing
   *  else. Only `option` is expensive to hand over anew, which is what the memo below is for. */
  onPointClick?: (p: EChartsPointClick, meta: CartesianMeta) => void;
  onFinished?: () => void;
}) {
  // A VALUE key, deliberately not an identity dep — the same treatment, for the same reason,
  // `PieChart` gives its own config above. `cfg` CANNOT be an identity dep: `ChartRenderer`
  // rebuilds it from scratch on every render (its `cartesian` is `{ yMetrics: [], ...vizConfig() }`,
  // a fresh object each time), so `[cfg]` would memoise nothing at all while looking like it did.
  // That is not a guess — with `[cfg]` the option's identity did not survive a parent render that
  // changed nothing, which is precisely the case this component exists to make cheap. `cfg` is a
  // small, flat, plain-data record; stringifying it once per render costs nothing next to the TWO
  // option builds it saves. `columns`/`rows` stay identity deps — they're the big objects, and they
  // come straight from the query cache, which does keep them stable between renders.
  const cfgKey = JSON.stringify(cfg);
  const option = useMemo(
    () => (size: EChartsSize) => buildCartesianOption(columns, rows, cfg, size),
    // cfgKey encodes cfg by value, so nothing here can go stale — a config edit changes the key and
    // rebuilds. Listing `cfg` as well would defeat the point.
    [columns, rows, cfgKey],
  );
  const meta = useMemo(() => cartesianMeta(columns, rows, cfg), [columns, rows, cfgKey]);
  return (
    <EChartsRenderer
      option={option}
      onPointClick={onPointClick && ((p) => onPointClick(p, meta))}
      onFinished={onFinished}
    />
  );
}

/**
 * The gauge branch, as its own component for the same reason `PieChart` and `CartesianChart` are
 * ones: the `option` becomes a FUNCTION of the measured size, and `EChartsRenderer`'s `[option]`
 * effect re-applies the whole option whenever that function's identity changes. Built inline, the
 * arrow would be fresh on every render of whatever renders the chart — a hover, a filter chip, a
 * sibling's state change — and each one would re-run the builder and re-apply the option.
 *
 * Simpler than `CartesianChart` in the one way that matters: nothing is read back off a gauge's
 * option, so there is one memo rather than two and no `meta` to derive.
 *
 * THIS IS WHERE A COMMENT USED TO ARGUE THAT A GAUGE SHOULD NOT BE CLICKABLE. Half of it was a
 * real argument — a gauge draws one aggregate, so there is no element on it that names a row — and
 * the other half was a checked-sounding fact that was not one: "Metabase's gauge has no drill
 * either". `Gauge.tsx:176-190` passes `onVisualizationClick` down to `GaugeArc`, which builds a
 * click object out of the segment under the pointer (`GaugeArc.tsx:47-61`). It has always drilled.
 *
 * What survives of the first half is the answer to the second: a gauge segment does NOT drill to
 * its own range. `GaugeArc` emits `{ value: segment.min, column: cols[0], settings, event }` with
 * no `dimensions`, and `underlying_records.cljc:95-105,183-188` then iterates an empty dimensions
 * seq — so the drill it produces adds no filter at all, and Metabase's other drills all decline it
 * (they need non-empty dimensions, or a nil value). Every segment of a gauge therefore produces the
 * SAME drill, which is why the click target here is the whole chart rather than an arc: there is no
 * positional meaning to preserve, and reading a segment back off a size-function option would be
 * work in service of a distinction that does not exist.
 *
 * So a gauge drills exactly the way the plain scalar beside it already does — `{ dims: [] }`, "show
 * me the records behind this number" — and the two things that receive it were built for that case:
 * `DrillMenu` renders no "Filter by" entries and no separator when `dims` is empty, and
 * `DrillRecordsDialog` titles itself "All records".
 *
 * Hooks cannot live in `ChartRenderer` itself past its early returns, so this is a component
 * rather than a memo.
 */
function GaugeChart({ columns, rows, cfg, onValueClick, onFinished }: {
  columns: ResultColumn[];
  rows: unknown[][];
  cfg: GaugeBuildConfig;
  /** Present when the chart is drillable; handed the cursor position, since the context it makes
   *  carries nothing else. */
  onValueClick?: (x: number, y: number) => void;
  onFinished?: () => void;
}) {
  // A VALUE key, deliberately not an identity dep — the same treatment, for the same reason,
  // `PieChart` and `CartesianChart` give their own configs above. `cfg` CANNOT be an identity dep:
  // `ChartRenderer` rebuilds it from scratch on every render (`{ ...gauge, columnSettings,
  // metricTypes }`, a fresh object each time), so `[cfg]` would memoise nothing at all while
  // looking like it did — the component would be pure overhead and this comment a lie. Measured,
  // not assumed: with `[cfg]` a parent render that changed nothing minted a new option identity.
  // `cfg` is a small, flat, plain-data record; stringifying it once per render costs nothing next
  // to the option build it saves. `columns`/`rows` stay identity deps — they're the big objects,
  // and they come straight from the query cache, which does keep them stable between renders.
  const cfgKey = JSON.stringify(cfg);
  const option = useMemo(
    () => (size: EChartsSize) => buildGaugeOption(columns, rows, cfg, size),
    // cfgKey encodes cfg by value, so nothing here can go stale — a config edit changes the key and
    // rebuilds. Listing `cfg` as well would defeat the point.
    [columns, rows, cfgKey],
  );
  // The same three lines `buildGaugeOption` opens with, and `BigNumber` and `ProgressChart` with
  // it. Repeated rather than read back off the build because the option is a FUNCTION of the
  // measured size — it can be called, not inspected — and calling it here to recover one number
  // would run the whole builder a second time (the box plot pays exactly that price, and only
  // because a boxplot element reports no name at all). A null metric means no number on the card,
  // and no number means no records worth asking about: `BigNumber` gates its own click identically.
  const mi = cfg.metric != null ? columns.findIndex((c) => c.name === cfg.metric) : -1;
  const hasValue = mi >= 0 && rows.length > 0 && rows[0][mi] != null;

  const chart = <EChartsRenderer option={option} onFinished={onFinished} />;
  if (!onValueClick || !hasValue) return chart;
  // A BUTTON WRAPPING THE CANVAS, not an ECharts `click` handler. Two reasons, and the first is the
  // one that matters: ECharts' gauge draws its arc as axis-line geometry rather than as data items,
  // so there is no per-segment `click` to subscribe to — and since every segment drills the same
  // thing (see above) there is nothing to distinguish anyway. The second is that a wrapper is the
  // only form of this that a keyboard can reach; `BigNumber` made the same call at the same seam.
  // That the click survives the trip out of ZRender's own handlers is pinned against REAL ECharts
  // in `echarts/__tests__/singleValueClick.echarts.test.tsx` — a mocked renderer could not see it.
  return (
    <button
      type="button"
      className="flex h-full w-full rounded focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      aria-label={`${cfg.metric ?? "Gauge"}. Show records`}
      onClick={(e) => onValueClick(e.clientX, e.clientY)}
    >
      {chart}
    </button>
  );
}

/**
 * The sankey branch, as its own component for exactly the reason `GaugeChart` above is one: its
 * `option` is a FUNCTION of the measured size, and an inline arrow would be a fresh identity on
 * every render of whatever renders the chart, re-running the builder and re-applying the whole
 * option through `EChartsRenderer`'s `[option]` effect each time.
 *
 * Also like the gauge, and unlike `CartesianChart`: nothing is read back off the built option. The
 * sankey DOES drill, but from what the click itself carries — an edge's `data.source`/`data.target`
 * and a node's `name` — plus the raw rows, none of which needs the option. So the handler stays in
 * `ChartRenderer`, where the columns and config it filters by already are, and arrives here as a
 * plain prop. A fresh arrow per render costs nothing: `EChartsRenderer` keeps it in a ref it
 * reassigns during render and subscribes to ECharts' click once, in its mount-only effect (see
 * `CartesianChart.onPointClick`). Only `option` is expensive to hand over anew.
 *
 * Hooks cannot live in `ChartRenderer` itself past its early returns, so this is a component
 * rather than a memo.
 */
function SankeyChart({ columns, rows, cfg, onPointClick, onFinished }: {
  columns: ResultColumn[];
  rows: unknown[][];
  cfg: SankeyBuildConfig;
  onPointClick?: (p: EChartsPointClick) => void;
  onFinished?: () => void;
}) {
  // A VALUE key, not an identity dep, for the reason spelled out in `GaugeChart` above:
  // `ChartRenderer` builds this config fresh on every render, so `[cfg]` would memoise nothing.
  const cfgKey = JSON.stringify(cfg);
  const option = useMemo(
    // `undefined` is buildSankeyOption's measureText (position 4), whose default real-canvas
    // measurer is what production wants; `size` fills position 5 — the same order buildPieOption
    // above uses, deliberately.
    () => (size: EChartsSize) => buildSankeyOption(columns, rows, cfg, undefined, size),
    [columns, rows, cfgKey],
  );
  return <EChartsRenderer option={option} onPointClick={onPointClick} onFinished={onFinished} />;
}

/**
 * The waterfall branch, as its own component for exactly the reason `GaugeChart` and `SankeyChart`
 * above are ones: its `option` became a FUNCTION of the measured size when the builder started
 * deciding its x-axis label treatment from the width (`echarts/axisLabelFit.ts`), and an inline
 * arrow would be a fresh identity on every render of whatever renders the chart — re-running the
 * builder and re-applying the WHOLE option through `EChartsRenderer`'s `[option]` effect each time.
 *
 * Like the sankey and unlike `CartesianChart`, nothing is read back off the built option: a
 * waterfall step drills from what the click itself carries (`p.name`), so the handler stays in
 * `ChartRenderer` beside the columns and config it filters by and arrives here as a plain prop. A
 * fresh arrow per render costs nothing there — `EChartsRenderer` keeps it in a ref it reassigns
 * during render and subscribes to ECharts' click once, in its mount-only effect.
 *
 * Hooks cannot live in `ChartRenderer` itself past its early returns, so this is a component
 * rather than a memo.
 */
function WaterfallChart({ columns, rows, cfg, onPointClick, onFinished }: {
  columns: ResultColumn[];
  rows: unknown[][];
  cfg: WaterfallBuildConfig;
  onPointClick?: (p: EChartsPointClick) => void;
  onFinished?: () => void;
}) {
  // A VALUE key, not an identity dep, for the reason spelled out in `GaugeChart` above:
  // `ChartRenderer` builds this config fresh on every render, so `[cfg]` would memoise nothing.
  const cfgKey = JSON.stringify(cfg);
  const option = useMemo(
    () => (size: EChartsSize) => buildWaterfallOption(columns, rows, cfg, size),
    [columns, rows, cfgKey],
  );
  return <EChartsRenderer option={option} onPointClick={onPointClick} onFinished={onFinished} />;
}

/**
 * The box plot branch, as its own component for the same reason `WaterfallChart` above is one: its
 * `option` became a FUNCTION of the measured size when the builder started deciding its x-axis
 * label treatment from the width, and an inline arrow would re-run the builder and re-apply the
 * whole option on every render of whatever renders the chart.
 *
 * Shaped like `CartesianChart` rather than like the waterfall in one way: the drill needs something
 * read back off a BUILD, so there are two memos on the same key. A `boxplot` element reports no
 * usable `name`, so the clicked category has to come from `xAxis.data[dataIndex]` — and a
 * size-function option cannot be read, only called, so the categories come from a second,
 * SIZE-LESS build. That build is the one to READ, not a cheaper one — it repeats the whole
 * grouping, sort and quantile pass, and saves only the measurement. What passing no size buys is
 * soundness: the size changes only the x-axis label decision (`interval`, `rotate`, `show` and the
 * bottom margin), never `xAxis.data`, so which size it was built at is immaterial to the answer,
 * and omitting it keeps this memo independent of the container rather than re-running on every
 * resize. Reading them back rather than regrouping the rows here is deliberate — the grouping
 * rules (insertion order, non-finite values skipped) live in the builder and would be a second
 * copy to drift.
 *
 * Hooks cannot live in `ChartRenderer` itself past its early returns, so this is a component
 * rather than a memo.
 */
function BoxplotChart({ columns, rows, cfg, onPointClick, onFinished }: {
  columns: ResultColumn[];
  rows: unknown[][];
  cfg: BoxplotBuildConfig;
  /** Handed the categories this component derived — see the second memo below. */
  onPointClick?: (p: EChartsPointClick, categories: string[]) => void;
  onFinished?: () => void;
}) {
  // A VALUE key, not an identity dep, for the reason spelled out in `GaugeChart` above:
  // `ChartRenderer` builds this config fresh on every render, so `[cfg]` would memoise nothing.
  const cfgKey = JSON.stringify(cfg);
  const option = useMemo(
    () => (size: EChartsSize) => buildBoxplotOption(columns, rows, cfg, size),
    // cfgKey encodes cfg by value, so nothing here can go stale — a config edit changes the key and
    // rebuilds. Listing `cfg` as well would defeat the point.
    [columns, rows, cfgKey],
  );
  const categories = useMemo(
    () => (buildBoxplotOption(columns, rows, cfg) as { xAxis?: { data?: string[] } }).xAxis?.data ?? [],
    [columns, rows, cfgKey],
  );
  return (
    <EChartsRenderer
      option={option}
      onPointClick={onPointClick && ((p) => onPointClick(p, categories))}
      onFinished={onFinished}
    />
  );
}

export interface ChartRendererProps {
  vizType: VizType;
  /** Either stored shape — the config is resolved through the viz's descriptor. */
  params: AnyChartParams;
  columns: ResultColumn[];
  rows: unknown[][];
  /** metric_name -> data_type, for metric value formatting. Optional; defaults to {}. */
  metricTypes?: Record<string, string>;
  onValueClick?: (ctx: DrillContext, x: number, y: number) => void;
  /** The card's width in dashboard grid columns, when it is on a grid. Supplied only by
   * `DashboardCardView`; the studio preview has no grid and omits it. */
  gridCols?: number;
  /** "This chart is done drawing." Added for the print route (`routes/print/PrintObject.tsx`),
   *  which screenshots a chrome-free page and has to know when every card on it has actually
   *  painted rather than guessing with a fixed wait. Every branch below fires it exactly once per
   *  mount: the ECharts-backed ones forward ECharts' own `finished` event (see
   *  `EChartsRenderer`'s doc comment), and the rest — a table, a big number, an empty-result
   *  message — fire it straight from `FinishedOnMount` because they draw synchronously and have
   *  nothing further coming. No caller outside the print route reads it yet, so this is a pure
   *  addition; every existing call site keeps working with it omitted. */
  onFinished?: () => void;
}

export function ChartRenderer({ vizType, params, columns, rows, metricTypes = NO_METRIC_TYPES, onValueClick, gridCols, onFinished }: ChartRendererProps) {
  // KI-389 (S3): a chart whose dataset is Blocked for the caller arrives with `params: {}` — no
  // spec, no column names — and the chart read is a 200, so there is no error to render below.
  // Every branch past this line would guess a chart out of nothing and draw an empty one; say the
  // refusal instead. `onFinished` still fires so the print page's readiness gate opens.
  if (!params.spec) {
    return (
      <FinishedOnMount onFinished={onFinished}>
        <BlockedState />
      </FinishedOnMount>
    );
  }
  // One config, from the viz's own descriptor; each branch below reads it as its type.
  const cfg = vizConfig(vizType, params);
  const spec = specOf(params);
  const cartesian = { yMetrics: [], ...cfg } as CartesianConfig;
  const scalar = cfg as ScalarConfig;
  const progress = cfg as ProgressConfig;
  const gauge = cfg as GaugeConfig;
  const funnel = cfg as FunnelConfig;
  const waterfall = cfg as WaterfallConfig;
  const smart = cfg as SmartScalarConfig;
  const box = cfg as BoxplotConfig;
  const sankey = cfg as SankeyConfig;
  const pivot = cfg as unknown as PivotConfig;
  const { columnSettings, conditionalFormatting, tableState } = shellSettings(params);
  const dimensionColumns = spec.metrics.length > 0 ? spec.dimensions : [];
  /**
   * Did this chart's QUERY ask for an order? If it did, the engine has already returned the rows in
   * it and nothing downstream may sort them again — `sortCategories` would otherwise alphabetise a
   * nominal axis whatever the query asked for, which is right for the `orderby: []` specs PR #394
   * had to defend against and wrong the moment an author asks for a sort. That is the whole of
   * what makes a sort control visible on screen rather than only in the request.
   *
   * Read from the STORED SPEC, which is the only thing here that knows what was asked for — the
   * viz config carries no sort, deliberately, because sort is a query concern.
   *
   * Optional-chained: `orderby` is required on `QuerySpec` but a spec is user data from the API, and
   * the pre-PR-#394 charts in the wild are exactly the ones that must fall through to sorting.
   */
    // A chart over typed cells (Sheets) keeps the order of its rows, numbers and dates too.
  const keepRowOrder = (params as { settings?: Record<string, unknown> }).settings?.["sheet.keep_row_order"] === true;
  const preserveCategoryOrder = keepRowOrder || (spec.orderby?.length ?? 0) > 0;
  /**
   * The same question for the BREAKOUT BANDS, and a strictly stronger test than the line above —
   * `preserveSeriesOrder` in `echarts/options/cartesian.ts` argues why at length. In one sentence:
   * "the spec carries some sort" tells you nothing about the bands, because a spec sorted by the
   * CATEGORY still hands the builder its bands in whatever order the categories happened to
   * introduce them. Only when the breakout column is the PRIMARY key does every row of one band
   * precede every row of the next, and only then is first-seen order the engine's band order.
   *
   * `[0]` and not `.some(...)`: `SortRows` documents that "the array's order is the sort precedence"
   * (it is Metabase's `SortStep`, whose reorder arrows exist for exactly that), so a clause in
   * second place sorts within the first one's ties and does not decide which band appears first.
   */
  const preserveSeriesOrder = keepRowOrder || (!!cartesian.series && spec.orderby?.[0]?.field === cartesian.series);

  if (vizType === "object") {
    return (
      <FinishedOnMount onFinished={onFinished}>
        <ObjectDetail
          columns={columns}
          rows={rows}
          columnSettings={columnSettings}
          // PER FIELD, not per record. Metabase's object detail gives its VALUE cells a click object
          // of `{ column, value }` and its label cells none (`ObjectDetailsTable.tsx:209-238`), which
          // with no `dimensions` resolves to its quick-filter drill — `column = value`. The same
          // predicate here, so "See these records" on a field answers "which other records share
          // this?" rather than "show me the one I am already looking at".
          //
          // No temporal unit is attached, and that is not an omission: the object view is a RAW-rows
          // surface (`spec.columns`, no metrics, no group-by), so its columns are never the bucketed
          // output of a `temporal_units` grouping. Reading the map here would attach a month range to
          // a raw timestamp and widen the filter from one record to a whole month.
          onFieldClick={onValueClick && ((col, value, x, y) => onValueClick({ dims: [{ col, value }] }, x, y))}
        />
      </FinishedOnMount>
    );
  }

  if (vizType === "map") {
    return <MapChart columns={columns} rows={rows} params={params} metricTypes={metricTypes} onValueClick={onValueClick} onFinished={onFinished} />;
  }

  if (vizType === "table") {
    return (
      <FinishedOnMount onFinished={onFinished}>
        <ChartTable
          columns={columns}
          rows={rows}
          columnSettings={columnSettings}
          conditionalFormatting={conditionalFormatting}
          tableState={tableState}
          dimensionColumns={dimensionColumns}
          temporalUnits={spec.temporal_units ?? {}}
          onCellDrill={onValueClick}
        />
      </FinishedOnMount>
    );
  }

  if (vizType === "pivot_table") {
    return (
      <FinishedOnMount onFinished={onFinished}>
        <PivotTable
          input={{
            columns: columns.map((c) => c.name),
            rows,
            rowDims: pivot.rows ?? [],
            colDims: pivot.cols ?? [],
            metrics: pivot.metrics ?? [],
            showRowTotals: pivot.showRowTotals ?? true,
            showColTotals: pivot.showColTotals ?? true,
            condense: pivot.condense ?? false,
            collapsed: new Set(pivot.collapsedRows ?? []),
            sortDims: pivot.sort ?? {},
            dimTotals: pivot.dimTotals,
            showValuesAs: pivot.showValuesAs,
          }}
          columnWidths={pivot.columnWidths}
          temporalUnits={spec.temporal_units ?? {}}
          columnTypes={Object.fromEntries(columns.map((c) => [c.name, c.type]))}
          columnSettings={columnSettings}
          conditionalFormatting={conditionalFormatting}
          metricTypes={metricTypes}
          onCellDrill={onValueClick}
        />
      </FinishedOnMount>
    );
  }

  if (isCartesianViz(vizType)) {
    const seriesUnit = cartesian.series ? spec.temporal_units?.[cartesian.series] : undefined;
    // Named rather than written inline on `CartesianChart` purely so the JSX below stays readable —
    // this object is fresh on every render either way, which is exactly why `CartesianChart` keys
    // its memos on its VALUE rather than its identity. Annotated, so a field that stops matching
    // `CartesianBuildConfig` is caught here rather than silently widening the prop.
    const cartesianCfg: CartesianBuildConfig = {
      // Spread rather than list the fields: this used to be a hand-maintained whitelist, and
      // four settings added in one branch were silently dropped between the panel and the
      // chart because nobody remembered to extend it.
      ...cartesian,
      kind: vizType,
      preserveCategoryOrder,
      preserveSeriesOrder,
      keepRowOrder,
      columnSettings,
      metricTypes,
      xAxisUnit: spec.temporal_units?.[cartesian.xAxis ?? ""],
      xAxisType: columns.find((c) => c.name === cartesian.xAxis)?.type,
      seriesUnit,
      seriesType: columns.find((c) => c.name === cartesian.series)?.type,
    };
    return (
      <div className="h-full w-full">
        {rows.length === 0
          ? <FinishedOnMount onFinished={onFinished}><EmptyState /></FinishedOnMount>
          : <CartesianChart columns={columns} rows={rows} cfg={cartesianCfg} onFinished={onFinished}
            // `meta` is what this handler used to read back off the built option — impossible now
            // that the option is a function, so `CartesianChart` derives it and hands it over. See
            // `cartesianMeta`.
            onPointClick={onValueClick && cartesian.xAxis ? (p, meta) => {
              // The x value carries its temporal unit, so a bucketed axis drills to the whole
              // bucket. Without it a bar grouped by month filtered `= 2026-01-01`, which is one
              // day of the month the bar actually covers — the same silent under-count the pivot
              // had, understating the result with nothing on screen to say so.
              //
              // It also retires the note that used to sit here: with an EXTRACTION unit
              // (`day_of_week`) `p.name` is the display label ("Mon"), not the raw integer, so the
              // filter could never match. `drillFilters` now drops extraction dimensions instead
              // of emitting a predicate that silently matches nothing.
              // The long-tail fold's "Other" is a bucket the chart invented, so there is nothing
              // single to filter by — and because the fold merges into a real category of that
              // name when one exists, `= 'Other'` can even return a fraction of the bar and pass
              // for an answer. Same refusal the pie makes for its own folded slice.
              if (meta.foldedCategory != null && p.name === meta.foldedCategory) return;
              const unit = spec.temporal_units?.[cartesian.xAxis as string];
              // `p.name` IS THE CLICKED CATEGORY ON EVERY SCALE, and it is worth saying why that is
              // a fact rather than an assumption, because for two releases it was not one.
              //
              // A value/time x-axis has no categories to name a point after, so ECharts fills a
              // point's `name` from `SeriesData.getName` — which answered `''` while `applyXScale`
              // emitted bare `[x, y]` arrays, and a drill built on that filtered `price = ''`:
              // nothing matched, and the drill-through looked like a chart with no rows behind it.
              // The patch for that read `data[0]` on a LINEAR scale only, where the coordinate
              // happens to be the category value; a TIMESERIES coordinate is `Date.parse`'s epoch
              // milliseconds, which the column has never held, so that arm could not be widened and
              // the timeseries drill stayed broken (egretdb/egret#387).
              //
              // `applyXScale` now emits ECharts ITEM OBJECTS carrying the raw category as their
              // `name` (`echarts/options/cartesian.ts`), so `getName` has a name list to read and
              // both special cases are gone — including the `Array.isArray(p.data)` gate that kept
              // the linear arm off the charts whose axis is really a category one (a
              // metric-vs-metric scatter, a row chart with a stored `xScale`). With one reader
              // there is no arm to gate.
              //
              // Pinned against real ECharts in `echarts/__tests__/scatterValueX.echarts.test.ts`:
              // `{name: "48.93", data: {value: [48.93, 7], name: "48.93"}}` on the value axis,
              // `{name: "2025-01-03", …}` on the time axis, `{name: "48.93", data: 7}` on the
              // category one. So this comment is not the only thing holding it up.
              //
              // The value is a STRING on every one of those, which is what an ECharts name is. The
              // backend validates a filter value against the column's generic type and parses a
              // numeric one out of a string (`chartquery.rs`, `sql_literal`), so a numeric column
              // still gets an unquoted SQL literal.
              const dims: DrillDim[] = [
                unit
                  ? { col: cartesian.xAxis as string, value: p.name, unit }
                  : { col: cartesian.xAxis as string, value: p.name },
              ];
              // The series' RAW value, not `p.seriesName` — that is the legend's label, so a
              // renamed series (or one whose column carries a date format) filtered by text no
              // row holds and drilled to nothing at all.
              if (cartesian.series) {
                const raw = meta.rawSeriesAt(p.seriesIndex) ?? p.seriesName;
                if (raw != null) {
                  dims.push(seriesUnit
                    ? { col: cartesian.series, value: raw, unit: seriesUnit }
                    : { col: cartesian.series, value: raw });
                }
              }
              onValueClick({ dims }, p.x, p.y);
            } : undefined}
          />}
      </div>
    );
  }

  if (vizType === "pie") {
    return (
      <div className="h-full w-full">
        {rows.length === 0
          ? <FinishedOnMount onFinished={onFinished}><EmptyState /></FinishedOnMount>
          : <PieChart params={params} columns={columns} rows={rows} metricTypes={metricTypes} onValueClick={onValueClick} onFinished={onFinished} />}
      </div>
    );
  }

  if (vizType === "scalar") {
    // SPREADS its config, for the reason spelled out above the five branches below: a
    // hand-maintained field list is a trap, not a safeguard. This branch used to list `metric`
    // alone, and this unit adds three more fields to the other side of it.
    return (
      <div className="h-full w-full">
        <FinishedOnMount onFinished={onFinished}>
          <BigNumber
            {...scalar}
            columns={columns}
            rows={rows}
            format={scalar.metric ? columnSettings[scalar.metric] : undefined}
            onValueClick={onValueClick}
            gridCols={gridCols}
          />
        </FinishedOnMount>
      </div>
    );
  }

  if (vizType === "progress") {
    return (
      <div className="h-full w-full">
        <FinishedOnMount onFinished={onFinished}>
          <ProgressChart
            columns={columns}
            rows={rows}
            metric={progress.metric}
            goal={progress.goal}
            goalColumn={progress.goalColumn}
            color={progress.color}
            format={progress.metric ? columnSettings[progress.metric] : undefined}
            // `{ dims: [] }`, the scalar's drill — a progress bar shows one aggregate against a goal
            // and has no dimension to filter by. See `ProgressChart`'s own note, and `GaugeChart`
            // above for the Metabase reading that settled all three of these.
            onValueClick={onValueClick && ((x, y) => onValueClick({ dims: [] }, x, y))}
          />
        </FinishedOnMount>
      </div>
    );
  }

  // THE FIVE BRANCHES BELOW SPREAD THEIR CONFIG, for the reason cartesian and pie already do.
  // Each of them used to re-list the fields it forwarded, and each list happened to match its
  // config interface — which is precisely the state the pie branch was in until a field was added
  // to one side and not the other. That cost four settings (decimals, sliceNames, hiddenSlices,
  // sliceOrder) which shipped implemented and panel-exposed but unreachable from the app, and
  // cartesian lost four of its own the same way before that. A whitelist that is correct today is
  // a trap, not a safeguard; spreading makes the two sides impossible to drift apart.
  //
  // `columnSettings` and `metricTypes` come AFTER the spread deliberately: they are the shell's,
  // not the viz's, so a stray same-named key in stored settings cannot shadow them.
  if (vizType === "gauge") {
    // Named rather than written inline on `GaugeChart`, the way the cartesian branch names its own:
    // this object is fresh on every render either way, which is exactly why `GaugeChart` keys its
    // memo on its VALUE rather than its identity. Annotated, so a field that stops matching
    // `GaugeBuildConfig` is caught here rather than silently widening the prop.
    const gaugeCfg: GaugeBuildConfig = { ...gauge, columnSettings, metricTypes };
    return (
      <div className="h-full w-full">
        {rows.length === 0
          ? <FinishedOnMount onFinished={onFinished}><EmptyState /></FinishedOnMount>
          // `{ dims: [] }` — the scalar's own drill, and for the same reason. See GaugeChart.
          : <GaugeChart columns={columns} rows={rows} cfg={gaugeCfg} onFinished={onFinished}
            onValueClick={onValueClick && ((x, y) => onValueClick({ dims: [] }, x, y))} />}
      </div>
    );
  }

  if (vizType === "funnel") {
    return (
      <div className="h-full w-full">
        {rows.length === 0
          ? <FinishedOnMount onFinished={onFinished}><EmptyState /></FinishedOnMount>
          : <FunnelChart columns={columns} rows={rows} {...funnel} columnSettings={columnSettings} metricTypes={metricTypes} onFinished={onFinished}
            // A funnel step IS a row, and its steps come from a dimension, so this is an ordinary
            // dimensional drill — the same one the waterfall and the box plot make. This branch
            // passed no handler at all, in EITHER of the funnel's two modes, so clicking a funnel
            // did nothing; `FunnelChart` wires both modes onto this one prop.
            //
            // `step.name` is `String(row[dimensionIndex])` — the RAW value, straight off the result
            // row (`funnelSteps`). The funnel happens to DRAW that same string, so raw and label
            // coincide today; taking the drawn text instead would still be wrong, because it is the
            // property that would silently stop coinciding the day steps become renameable, the way
            // series labels and slice names already did in this codebase.
            onStepClick={onValueClick && funnel.dimension ? (step, x, y) => {
              const col = funnel.dimension as string;
              const unit = spec.temporal_units?.[col];
              const dim: DrillDim = unit ? { col, value: step.name, unit } : { col, value: step.name };
              onValueClick({ dims: [dim] }, x, y);
            } : undefined}
          />}
      </div>
    );
  }

  if (vizType === "waterfall") {
    // Named rather than written inline on `WaterfallChart`, the way the gauge and sankey branches
    // name their own: this object is fresh on every render either way, which is exactly why
    // `WaterfallChart` keys its memo on its VALUE rather than its identity. Annotated, so a field
    // that stops matching `WaterfallBuildConfig` is caught here rather than silently widening the
    // prop.
    const waterfallCfg: WaterfallBuildConfig = {
      ...waterfall, preserveCategoryOrder, keepRowOrder, columnSettings, metricTypes,
      // The same line the cartesian branch above carries, from the same source, and it was missing
      // here: without it `buildWaterfallOption` cannot tell a month-bucketed step from a raw date,
      // so it drew "2026-01-01" for a step covering January and — after the axis became
      // all-or-nothing — drew nothing at all on a narrow card. The drill below already reads this
      // unit for the same column; the axis now reads it too, which is what keeps what a step is
      // LABELLED as and what it FILTERS by answers to one question.
      xAxisUnit: spec.temporal_units?.[waterfall.xAxis ?? ""],
    };
    return (
      <div className="h-full w-full">
        {rows.length === 0
          ? <FinishedOnMount onFinished={onFinished}><EmptyState /></FinishedOnMount>
          : <WaterfallChart
            columns={columns}
            rows={rows}
            cfg={waterfallCfg}
            onFinished={onFinished}
            // A waterfall step IS a row, so it drills like a bar — Metabase's does, being a
            // CartesianChart. This branch passed no handler at all, so clicking a waterfall did
            // nothing; the same seam-level omission the pie had in the studio preview.
            onPointClick={onValueClick && waterfall.xAxis ? (p) => {
              // The Total is a bar the CHART invented by summing the steps; no row holds it, so
              // `= 'Total'` would drill to nothing (or, worse, to a real category of that name).
              // Same refusal the cartesian fold makes for its "Other".
              if (waterfall.showTotal !== false && p.name === "Total") return;
              const unit = spec.temporal_units?.[waterfall.xAxis as string];
              const dim: DrillDim = unit
                ? { col: waterfall.xAxis as string, value: p.name, unit }
                : { col: waterfall.xAxis as string, value: p.name };
              onValueClick({ dims: [dim] }, p.x, p.y);
            } : undefined}
          />}
      </div>
    );
  }

  if (vizType === "smartscalar") {
    return (
      <div className="h-full w-full">
        <FinishedOnMount onFinished={onFinished}>
        <SmartScalarChart
          columns={columns}
          rows={rows}
          dimension={smart.dimension}
          metric={smart.metric}
          format={smart.metric ? columnSettings[smart.metric] : undefined}
          dimensionFormat={smart.dimension ? columnSettings[smart.dimension] : undefined}
          unit={smart.dimension ? spec.temporal_units?.[smart.dimension] : undefined}
          switchPositiveNegative={!!smart.switchPositiveNegative}
          compact={!!smart.compact}
          // Passed through unvalidated ON PURPOSE — `resolveComparisons` inside the card is the one
          // place that decides which stored rows are drawable and what to fall back to, so a stored
          // blob written by an older build (or by hand) gets the same treatment as one the panel
          // just produced. Validating here as well would be a second rule to keep in step.
          comparisons={smart.comparisons}
          // Same thread as the scalar's, for the same auto-sizer: a card owning more of the grid
          // earns a bigger ceiling for its number. Unset in the studio preview, where there is no
          // grid to measure a share of.
          gridCols={gridCols}
          /**
           * THE TREND IS NOT ONE OF THE DIMENSION-LESS CHARTS, which is worth stating because this
           * unit's own plan said it was, and being wrong about it in the other direction would have
           * cost the whole point of the drill.
           *
           * A trend is GROUPED — dimension + metric — and the number it draws is the latest row of
           * that grouping. Metabase agrees and says so in the click object it builds:
           * `SmartScalar/compute.ts:311-325` ships `dimensions: [{ value: rows[latestRowIndex]
           * [dimensionColIndex], column: cols[dimensionColIndex] }]`. So this drills to the LATEST
           * PERIOD, and with the unit attached that is the whole period, not the instant its label
           * names — the same half-open range every other bucketed chart sends.
           *
           * The fallback matters and is not a formality: `smart.dimension` is optional in the
           * stored config, and without it there is no period to name. Emitting a dim with an
           * `undefined` value would filter on nothing; `{ dims: [] }` is the honest answer and is
           * the drill the gauge and the scalar already make.
           */
          onValueClick={onValueClick && ((latest, x, y) => {
            const col = smart.dimension;
            if (!col || latest == null) return onValueClick({ dims: [] }, x, y);
            const unit = spec.temporal_units?.[col];
            const dim: DrillDim = unit ? { col, value: latest, unit } : { col, value: latest };
            onValueClick({ dims: [dim] }, x, y);
          })}
        />
        </FinishedOnMount>
      </div>
    );
  }

  if (vizType === "boxplot") {
    // Named for the same reason `gaugeCfg` and `waterfallCfg` are, and annotated for the same one.
    const boxCfg: BoxplotBuildConfig = { ...box, preserveCategoryOrder, columnSettings, metricTypes };
    const aggregated = isAggregatedBoxplotResult(columns);
    const limitNotice = !aggregated && rows.length > 0 && boxplotRowLimitNotice(rows.length, spec.row_limit) !== null;
    const dropped = aggregated ? boxplotOutliersDropped(columns, rows) : null;
    const outlierNotice = aggregated && boxplotOutliersNotShownNotice(dropped) !== null;
    const notice = limitNotice || outlierNotice;
    return (
      <div className={cn("h-full w-full", notice && "flex flex-col gap-2")}>
        {limitNotice && <BoxplotRowLimitNotice rowCount={rows.length} rowLimit={spec.row_limit} />}
        {outlierNotice && <BoxplotOutliersNotShownNotice dropped={dropped} />}
        <div className={cn("w-full", notice ? "min-h-0 flex-1" : "h-full")}>
        {rows.length === 0
          ? <FinishedOnMount onFinished={onFinished}><EmptyState /></FinishedOnMount>
          : <BoxplotChart
            columns={columns}
            rows={rows}
            cfg={boxCfg}
            onFinished={onFinished}
            // Metabase's box plot drills; egret's branch passed no handler, so clicking a box did
            // nothing. A box IS a category, and so is the point drawn above it. The categories the
            // builder settled on arrive from `BoxplotChart`, read back off a build rather than
            // recomputed — a box's own `dataIndex` and a point's `data[0]` are both indexes into
            // that list.
            onPointClick={onValueClick && box.category ? (p, boxCategories) => {
              const i = Array.isArray(p.data) ? Number((p.data as unknown[])[0]) : p.dataIndex;
              const value = boxCategories[i ?? -1] ?? p.name;
              if (value == null) return;
              const unit = spec.temporal_units?.[box.category as string];
              const dim: DrillDim = unit
                ? { col: box.category as string, value, unit }
                : { col: box.category as string, value };
              onValueClick({ dims: [dim] }, p.x, p.y);
            } : undefined}
          />}
        </div>
      </div>
    );
  }

  if (vizType === "sankey") {
    // Checked BEFORE building, the way Metabase's `checkRenderable` is. A circular flow otherwise
    // reaches ECharts, which throws "Sankey is a DAG, the original data has cycle!" onto the card —
    // the library's own wording, naming an acronym rather than a fix.
    //
    // Deliberately OUTSIDE `SankeyChart`, unmemoised, despite that component existing to keep
    // per-render work down: this check decides whether the boundary renders AT ALL — the ternary
    // below puts a message div in its place — and hooks cannot live in `ChartRenderer` past its
    // early returns. Memoising it would mean moving the error markup into `SankeyChart` too, which
    // turns a component that draws a sankey into one that decides whether there is a sankey.
    const sankeyIssue = sankeyProblem(columns, rows, sankey);
    // Named for the same reason `gaugeCfg` and `cartesianCfg` are, and annotated for the same one.
    const sankeyCfg: SankeyBuildConfig = { ...sankey, columnSettings, metricTypes };
    return (
      <div className="h-full w-full">
        {rows.length === 0
          ? <FinishedOnMount onFinished={onFinished}><EmptyState /></FinishedOnMount>
          : sankeyIssue
            ? <FinishedOnMount onFinished={onFinished}>
              <div className="flex h-full items-center justify-center p-6 text-center text-sm text-muted-foreground">
                {sankeyIssue}
              </div>
            </FinishedOnMount>
            : <SankeyChart
              columns={columns}
              rows={rows}
              cfg={sankeyCfg}
              onFinished={onFinished}
              // Metabase's sankey drills from both kinds of element; egret's branch passed no
              // handler at all — the third chart in a row with that gap. An EDGE names both of its
              // ends, so it filters on both columns; a NODE names only itself, and which column
              // that is depends on which side of the flow it sits on.
              onPointClick={onValueClick && sankey.source && sankey.target ? (p) => {
                const src = sankey.source as string;
                const tgt = sankey.target as string;
                if (p.dataType === "edge") {
                  const link = p.data as { source?: unknown; target?: unknown } | undefined;
                  if (link?.source == null || link?.target == null) return;
                  onValueClick({ dims: [
                    { col: src, value: String(link.source) },
                    { col: tgt, value: String(link.target) },
                  ] }, p.x, p.y);
                  return;
                }
                if (p.dataType !== "node" || p.name == null) return;
                // A node that anything FLOWS INTO is a value of the target column; one that only
                // emits is a value of the source column. Metabase picks the same way, and it
                // matters: the two columns can hold different vocabularies.
                const si = columns.findIndex((c) => c.name === src);
                const ti = columns.findIndex((c) => c.name === tgt);
                const hasInputs = ti >= 0 && rows.some((r) => String(r[ti] ?? "") === p.name);
                const col = hasInputs ? tgt : src;
                if ((hasInputs ? ti : si) < 0) return;
                onValueClick({ dims: [{ col, value: p.name }] }, p.x, p.y);
              } : undefined}
            />}
      </div>
    );
  }

  return <FinishedOnMount onFinished={onFinished}>{null}</FinishedOnMount>;
}
