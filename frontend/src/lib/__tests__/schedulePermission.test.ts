import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import { scheduleErrorText, scheduleForbiddenMessage, scheduleNoun } from "@/lib/schedulePermission";

describe("scheduleNoun", () => {
  it("names each schedule type", () => {
    expect(scheduleNoun("report")).toBe("report");
    expect(scheduleNoun("dataapi_alert")).toBe("Data API alert");
    expect(scheduleNoun("dbt_alert")).toBe("dbt alert");
    expect(scheduleNoun("alert")).toBe("alert");
  });
});

describe("scheduleForbiddenMessage", () => {
  it("names the schedule in the permission sentence", () => {
    expect(scheduleForbiddenMessage("report")).toBe("You don't have permission to change this report.");
    expect(scheduleForbiddenMessage("dataapi_alert")).toBe(
      "You don't have permission to change this Data API alert.",
    );
    expect(scheduleForbiddenMessage("dbt_alert")).toBe("You don't have permission to change this dbt alert.");
    expect(scheduleForbiddenMessage("alert")).toBe("You don't have permission to change this alert.");
  });
});

describe("scheduleErrorText", () => {
  it("returns the permission sentence for a 403", () => {
    expect(scheduleErrorText("report", new ApiError(403, "forbidden"))).toBe(
      "You don't have permission to change this report.",
    );
    expect(scheduleErrorText("dbt_alert", new ApiError(403, ""))).toBe(
      "You don't have permission to change this dbt alert.",
    );
  });

  it("prefers the permission sentence over a server reason on a 403", () => {
    expect(scheduleErrorText("dataapi_alert", new ApiError(403, "requires ws_admin"))).toBe(
      "You don't have permission to change this Data API alert.",
    );
  });

  it("ignores the fallback on a 403", () => {
    expect(scheduleErrorText("alert", new ApiError(403, "forbidden"), "Could not save the alert.")).toBe(
      "You don't have permission to change this alert.",
    );
  });

  it("falls back to the error's own text for any other status", () => {
    expect(scheduleErrorText("report", new ApiError(404, "schedule not found"))).toBe("schedule not found");
    expect(scheduleErrorText("report", new ApiError(401, "session expired"))).toBe("session expired");
    expect(scheduleErrorText("alert", new ApiError(500, "boom"))).toBe(SERVER_ERROR_TEXT);
  });

  it("falls back to the error's own text when there is no status", () => {
    expect(scheduleErrorText("alert", new Error("cron expression is invalid"))).toBe("cron expression is invalid");
  });

  it("uses the fallback text when the error has nothing readable", () => {
    expect(scheduleErrorText("report", new ApiError(400, "{\"error\":\"bad\"}"), "Could not save the report.")).toBe(
      "Could not save the report.",
    );
    expect(scheduleErrorText("report", undefined, "Could not save the report.")).toBe("Could not save the report.");
  });

  it("uses the default sentence when the error has nothing readable and no fallback is given", () => {
    expect(scheduleErrorText("report", undefined)).toBe("Something went wrong. Try again.");
  });
});

it("keeps the server's sentence when the refusal is about the folder, not the schedule", () => {
  const refusal = new ApiError(403, "You need write access to this folder.", "folder_write_required");
  expect(scheduleErrorText("alert", refusal)).toBe("You need write access to this folder.");
});
