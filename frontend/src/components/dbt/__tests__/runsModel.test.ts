import { describe, expect, it } from "vitest";
import type { DbtRunRowDto } from "@/api/generated/model";
import { crNumber, dayLabel, detailText, durationText, filtersFromParams, isFiltered, partitionText, rowStatus, toParams, triggeredByText } from "@/routes/dbt/runs/runsModel";

const base: DbtRunRowDto = { kind: "pipeline", id: "r", project_id: "p", project_name: "shop", name: "daily", status: "success", triggered_by: { kind: "schedule" }, queued_at: "2026-12-10T09:00:00Z" };
const run = (o: Partial<DbtRunRowDto>): DbtRunRowDto => ({ ...base, ...o });
const NOW = Date.parse("2026-12-10T10:00:00Z");

describe("filters", () => {
  it("defaults to the last 24 hours and ignores values it does not know", () => {
    const f = filtersFromParams(new URLSearchParams("status=bogus&by=nobody&since=3y&ci=yes"));
    expect(f).toMatchObject({ status: "", by: "", since: "24h", ci: false });
    expect(isFiltered(f)).toBe(false);
  });

  it("asks for CI by adding it to the default kinds, and sends the window as `since`", () => {
    const f = filtersFromParams(new URLSearchParams("ci=1&status=error&by=asset&since=7d&pipeline=daily&model=fct_revenue&project=p1&env=prod"));
    expect(toParams(f, NOW, 25)).toEqual({
      limit: 25, project: ["p1"], env: ["prod"], kind: ["pipeline", "job", "backfill", "ci"], pipeline: "daily", model: "fct_revenue",
      status: ["error"], triggered_by: "asset", since: "2026-12-03T10:00:00.000Z",
    });
  });

  it("sends no kind and no since by default, and none for all time", () => {
    expect(toParams(filtersFromParams(new URLSearchParams("since=all")), NOW, 10)).toEqual({ limit: 10 });
    expect(toParams(filtersFromParams(new URLSearchParams()), NOW, 10)).toEqual({ limit: 10, since: "2026-12-09T10:00:00.000Z" });
  });
});

describe("row text", () => {
  it("calls a queued run Queued and a run held by a pool or an asset Waiting", () => {
    expect(rowStatus(run({ status: "waiting", waiting: { kind: "pool", name: "p", position: 1, since: "x" } }))).toEqual({ label: "Waiting", tone: "highlight" });
    expect(rowStatus(run({ status: "queued" })).label).toBe("Queued");
    expect(rowStatus(run({ status: "error" }))).toEqual({ label: "Failed", tone: "destructive" });
    // F-24: the server maps a rejected backfill to `error`; only raw_status tells it apart.
    expect(rowStatus(run({ kind: "backfill", status: "error", raw_status: "rejected" })).label).toBe("Rejected");
    expect(rowStatus(run({ kind: "backfill", status: "error", raw_status: "failed" })).label).toBe("Failed");
    expect(detailText(run({ kind: "backfill", status: "error", raw_status: "rejected", error_short: "too wide" }))?.text).toBe("Rejected: too wide");
    expect(detailText(run({ status: "queued" }))).toBeNull();
    const w = { kind: "pool" as const, name: "lake", position: 3, since: "2026-12-10T09:48:00Z" };
    expect(detailText(run({ status: "waiting", waiting: w }))?.text).toBe("Waiting for pool lake, position 3");
    expect(detailText(run({ status: "waiting", waiting: w }), Date.parse("2026-12-10T10:00:00Z"))?.text).toBe("Waiting for pool lake, position 3 · waiting 12m");
    expect(detailText(run({ status: "waiting", waiting: { kind: "asset", name: "raw", partition: "2026-12-09", since: "2026-12-10T08:00:00Z" } }), Date.parse("2026-12-10T10:05:00Z"))?.text).toBe("Waiting for asset raw (Dec 9) · waiting 2h 05m");
  });

  it("shows progress, the failing model and a backfill's partitions", () => {
    expect(detailText(run({ status: "running", progress: { step_label: "build_marts", models_done: 4, models_total: 14 } }))?.text).toBe("build_marts, 4 of 14 models");
    expect(detailText(run({ status: "running", progress: { models_done: 4 } }))?.text).toBe("4 models");
    expect(detailText(run({ status: "error", failed_model: "fct_revenue", error_short: "boom" }))).toEqual({ text: "fct_revenue: boom", tone: "error" });
    expect(detailText(run({ kind: "backfill", status: "running", children: { done: 4, total: 7, failed: 1, running: 1 } }))?.text).toBe("4 of 7 partitions · 1 failed");
    expect(detailText(run({}))).toBeNull();
  });

  it("writes days without a time zone shift, and ranges", () => {
    expect(dayLabel("2026-12-09")).toBe("Dec 9");
    expect(dayLabel("not a day")).toBe("not a day");
    expect(partitionText(run({ range: { from: "2026-12-03", to: "2026-12-09" } }))).toBe("Dec 3 to Dec 9");
    expect(partitionText(run({ partition: null }))).toBe("");
  });

  it("says who started it from the names the server sends", () => {
    expect(triggeredByText({ kind: "user", user: { id: "u", display_name: "Lan" } })).toBe("Manual · Lan");
    expect(triggeredByText({ kind: "asset", asset: "raw_orders" })).toBe("Asset raw_orders");
    expect(triggeredByText({ kind: "webhook" })).toBe("Webhook");
  });

  it("reads the change request number of a CI row", () => {
    expect(crNumber(run({ kind: "ci", name: "CR #31" }))).toBe(31);
    expect(crNumber(run({ kind: "ci", name: "something" }))).toBeNull();
  });

  it("formats durations, counting a running run up to now", () => {
    expect(durationText(run({ duration_s: 45 }), NOW)).toBe("45s");
    expect(durationText(run({ duration_s: 192 }), NOW)).toBe("3m 12s");
    expect(durationText(run({ duration_s: 1566.489000000000033 }), NOW)).toBe("26m 06s");
    expect(durationText(run({ duration_s: 12.6 }), NOW)).toBe("13s");
    expect(durationText(run({ duration_s: 3725 }), NOW)).toBe("1h 02m");
    expect(durationText(run({ status: "running", started_at: "2026-12-10T09:58:00Z" }), NOW)).toBe("2m 00s");
    expect(durationText(run({}), NOW)).toBe("");
  });
});
