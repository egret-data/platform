import { describe, expect, it } from "vitest";
import { isActiveRun, isActiveStep, RUN_STATUS_LABEL, RUN_STATUSES, stepStatusLabel, stepStatusTone } from "./runStatus";

describe("run and step statuses", () => {
  it("maps a skipped step to Skipped with a neutral tone", () => {
    expect(stepStatusLabel("skipped")).toBe("Skipped");
    expect(stepStatusTone("skipped")).toBe("neutral");
    expect(isActiveStep("skipped")).toBe(false);
  });

  it("keeps the step labels and tones for the other statuses", () => {
    expect(stepStatusLabel("success")).toBe("Success");
    expect(stepStatusTone("success")).toBe("success");
    expect(stepStatusLabel("error")).toBe("Error");
    expect(stepStatusTone("error")).toBe("destructive");
    expect(stepStatusLabel("timed_out")).toBe("Timed out");
    expect(stepStatusTone("timed_out")).toBe("destructive");
    expect(isActiveStep("running")).toBe(true);
    expect(isActiveStep("queued")).toBe(true);
  });

  it("falls back safely for an unknown status", () => {
    expect(stepStatusLabel("something_new" as never)).toBe("Unknown");
    expect(stepStatusTone("something_new" as never)).toBe("neutral");
    expect(isActiveStep("something_new" as never)).toBe(false);
  });

  it("does not add skipped to the run statuses or labels", () => {
    expect(RUN_STATUSES).not.toContain("skipped");
    expect(Object.keys(RUN_STATUS_LABEL)).not.toContain("skipped");
    expect(isActiveRun("success")).toBe(false);
  });
});
