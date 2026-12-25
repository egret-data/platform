import { describe, expect, it } from "vitest";
import { Cadence, Weekday, type RefreshSchedule } from "@/api/generated/model";
import { scheduleText } from "../SheetsSettingsText";

const base: RefreshSchedule = { cadence: Cadence.daily, minute: 0, hour: 8, weekday: null, timezone: "Asia/Bangkok" };

describe("scheduleText", () => {
  it("reads a daily schedule as a clock time", () => {
    expect(scheduleText(base)).toBe("Daily at 08:00");
  });
  it("pads the minute and the hour", () => {
    expect(scheduleText({ ...base, hour: 7, minute: 5 })).toBe("Daily at 07:05");
  });
  it("reads an hourly schedule as a minute past the hour", () => {
    expect(scheduleText({ ...base, cadence: Cadence.hourly, hour: null, minute: 15 })).toBe("Hourly at :15");
  });
  it("names the weekday of a weekly schedule", () => {
    expect(scheduleText({ ...base, cadence: Cadence.weekly, weekday: Weekday.mon, hour: 18, minute: 30 })).toBe(
      "Weekly on Monday at 18:30",
    );
    expect(scheduleText({ ...base, cadence: Cadence.weekly, weekday: Weekday.sun })).toBe("Weekly on Sunday at 08:00");
  });
  it("does not print the zone (the caller shows it next to the text)", () => {
    expect(scheduleText(base)).not.toContain("Bangkok");
  });
});
