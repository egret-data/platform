import { describe, expect, it } from "vitest";
import {
  DbtPlanningCloseReason,
  DbtPlanningIssueType,
  DbtPlanningStatus,
} from "@/api/generated/model";
import {
  REASON_LABEL,
  STATUS_LABEL,
  TYPE_LABEL,
  boardPath,
  deliveryText,
  issuePath,
  issuesPath,
  milestonesPath,
  parseIssueKey,
} from "../planUi";

describe("parseIssueKey", () => {
  it.each([
    ["EG-9", 9],
    ["eg-9", 9],
    ["Eg-9", 9],
    ["EG-10", 10],
    ["EG-2147483647", 2147483647],
    ["9", null],
    ["#9", null],
    ["EG-09", null],
    ["EG-0", null],
    ["EG-99999999999", null],
    ["EG-x", null],
    ["EG-", null],
    [" #9", null],
    ["", null],
  ])("%s -> %s", (key, want) => expect(parseIssueKey(key)).toBe(want));
});

describe("paths", () => {
  it("builds the four pages under Pipelines", () => {
    expect(issuesPath("acme")).toBe("/pipelines/acme/issues");
    expect(issuePath("acme", 9)).toBe("/pipelines/acme/issues/EG-9");
    expect(boardPath("acme")).toBe("/pipelines/acme/board");
    expect(milestonesPath("acme")).toBe("/pipelines/acme/milestones");
  });
});

describe("deliveryText", () => {
  it.each([
    ["production", null, "Live in production"],
    ["staging", null, "In staging"],
    ["reverted", 55, "Reverted by #55"],
    ["reverted", null, "Reverted"],
    ["merged", null, null],
    ["pending", null, null],
    [null, null, null],
  ] as const)("says %s (reverted by %s) as %s", (delivery, reverted_by, text) => {
    expect(deliveryText({ delivery, reverted_by })).toBe(text);
  });

  it("says nothing for a value this build does not know", () => {
    // A newer server; `toString` is on every object and must not count as a known value either.
    for (const delivery of ["canary", "toString"]) {
      expect(deliveryText({ delivery: delivery as never, reverted_by: null })).toBeNull();
    }
  });
});

describe("labels cover every generated value", () => {
  it("has each status", () => {
    expect(Object.keys(STATUS_LABEL).sort()).toEqual(Object.values(DbtPlanningStatus).sort());
    expect(STATUS_LABEL.in_progress).toBe("In progress");
    expect(STATUS_LABEL.in_review).toBe("In review");
  });
  it("has each type", () => {
    expect(Object.keys(TYPE_LABEL).sort()).toEqual(Object.values(DbtPlanningIssueType).sort());
    expect(TYPE_LABEL.bug).toBe("Bug");
    expect(TYPE_LABEL.feature).toBe("Feature");
    expect(TYPE_LABEL.task).toBe("Task");
  });
  it("has each close reason", () => {
    expect(Object.keys(REASON_LABEL).sort()).toEqual(Object.values(DbtPlanningCloseReason).sort());
    expect(REASON_LABEL.not_planned).toBe("not planned");
  });
});
