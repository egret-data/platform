import { describe, expect, it } from "vitest";
import { changeText, limitText, policyText, secondsText, shiftDay, sortFreshness } from "@/routes/dbt/observability/obsModel";

describe("observability formatting", () => {
  it("writes durations in the biggest two units", () => {
    expect([0, 45, 90, 3600, 7260, 90000, null, undefined].map(secondsText)).toEqual(["0s", "45s", "1m 30s", "1h", "2h 1m", "1d 1h", "—", "—"]);
  });
  it("writes policy limits as the server stores them, in seconds", () => {
    expect([21600, 1800, 90, 172800, null].map(limitText)).toEqual(["6h", "30m", "90s", "2d", null]);
    expect(policyText({ warn_after_s: 21600, error_after_s: 43200, measure: "loaded_at_field", file: "a.yml" })).toBe("warn 6h · error 12h");
    expect(policyText({ warn_after_s: null, error_after_s: 3600, measure: "last_success", file: "a.yml" })).toBe("error 1h");
    expect(policyText(null)).toBe("No policy");
  });
  it("signs a change and dashes a missing one", () => {
    expect([18.4, -4, 0, null].map(changeText)).toEqual(["+18%", "-4%", "0%", "—"]);
  });
  it("moves a day without a clock", () => {
    expect(shiftDay("2026-12-31", 1)).toBe("2027-01-01");
    expect(shiftDay("2026-03-01", -1)).toBe("2026-02-28");
  });
  it("puts late first, then unknown, then fresh", () => {
    const f = (name: string, status: any) => ({ unique_id: name, name, resource_type: "source" as const, status });
    expect(sortFreshness([f("a", "fresh"), f("b", "unknown"), f("c", "warn"), f("d", "error")]).map((x) => x.name)).toEqual(["d", "c", "b", "a"]);
  });
});
