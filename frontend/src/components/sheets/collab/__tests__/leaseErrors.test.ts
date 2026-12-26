import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { appliedOf, leaseCode, stateOf } from "../leaseErrors";
import { editState } from "./fixtures";

describe("lease error bodies (spec §9.4)", () => {
  it("reads the EditState from details.state, not from the top of the body", () => {
    const state = editState({ status: "held" });
    expect(stateOf({ code: "edit_locked", details: { state } })).toBe(state);
    expect(stateOf({ code: "edit_locked", state })).toBeNull();
    expect(stateOf({ details: { state: { status: "held" } } })).toBeNull();
    expect(stateOf(undefined)).toBeNull();
  });

  it("reads details.applied, and only a literal true", () => {
    expect(appliedOf({ details: { current_version: 3, applied: true } })).toBe(true);
    expect(appliedOf({ details: { applied: "true" } })).toBe(false);
    expect(appliedOf({ applied: true })).toBe(false);
    expect(appliedOf(null)).toBe(false);
  });

  it("names a 409 edit_locked or edit_lost, and nothing else", () => {
    expect(leaseCode(new ApiError(409, "x", "edit_lost"))).toBe("edit_lost");
    expect(leaseCode(new ApiError(409, "x", "version_conflict"))).toBeNull();
    expect(leaseCode(new ApiError(403, "x", "edit_locked"))).toBeNull();
  });
});
