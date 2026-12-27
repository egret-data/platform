import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { failedText, inZone, REFRESH_RUNNING_TEXT, runRefusedText, runResultText, whenText } from "../refreshText";

const DAILY = { cadence: "daily" as const, minute: 0, hour: 8, weekday: null, timezone: "Asia/Bangkok" };

describe("the words of a workbook's refresh", () => {
  it("shows a time on the schedule's own clock, over midnight too, and as it came when the zone is not known", () => {
    expect(inZone("2027-01-01T01:00:00Z", "Asia/Bangkok")).toBe("2027-01-01 08:00 (Asia/Bangkok)");
    expect(inZone("2027-01-01T01:00:00Z", "America/New_York")).toBe("2026-12-31 20:00 (America/New_York)");
    expect(inZone("2027-01-01T17:00:00Z", "Asia/Bangkok")).toBe("2027-01-02 00:00 (Asia/Bangkok)");
    expect(inZone("2027-01-01T01:00:00Z", "Mars/Base")).toBe("2027-01-01T01:00:00Z");
    expect(inZone("soon", "Asia/Bangkok")).toBe("soon");
  });
  it("names the mode, the schedule with its zone, and a pause", () => {
    expect(whenText({ mode: "on_open", schedule: null, enabled: true })).toBe("Every time a tab opens");
    expect(whenText({ mode: "manual", schedule: null, enabled: true })).toBe("Manually");
    expect(whenText({ mode: "scheduled", schedule: DAILY, enabled: true })).toBe("Daily at 08:00 (Asia/Bangkok)");
    expect(whenText({ mode: "scheduled", schedule: DAILY, enabled: false })).toBe("Daily at 08:00 (Asia/Bangkok), paused");
  });
  it("names a table that failed, with its reason when the server gives it", () => {
    const names = [{ key: "o1", name: "Orders" }];
    expect(failedText({ key: "o1", code: "source_error", message: "The source did not answer." }, names)).toBe("Orders: The source did not answer.");
    expect(failedText({ key: "o1", code: "source_error", message: "" }, names)).toBe("Orders could not be refreshed");
    expect(failedText({ key: "o9", code: "source_error", message: "" }, names)).toBe("o9 could not be refreshed");
  });
  it("tells a run that is on its way from one that was refused", () => {
    expect(runRefusedText(new ApiError(409, "busy", "refresh_running"))).toBe(REFRESH_RUNNING_TEXT);
    expect(runRefusedText(new ApiError(403, "You cannot refresh this workbook.", "forbidden"))).toContain("You cannot refresh this workbook.");
    expect(runResultText("ok")).toBeNull();
    expect(runResultText("failed")).toBe("The refresh failed. The workbook keeps the data it had.");
  });
});
