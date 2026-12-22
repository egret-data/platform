import { describe, expect, it } from "vitest";
import { canManageWorkbook } from "../sheetPermissions";

describe("canManageWorkbook", () => {
  const wb = { created_by: "u1" };
  it("lets the creator through without sheet:manage", () => expect(canManageWorkbook(wb, { user_id: "u1" }, false)).toBe(true));
  it("lets a sheet:manage holder through on someone else's workbook", () => expect(canManageWorkbook(wb, { user_id: "u2" }, true)).toBe(true));
  it("refuses a non-creator without sheet:manage", () => expect(canManageWorkbook(wb, { user_id: "u2" }, false)).toBe(false));
  it("refuses when nobody is signed in", () => expect(canManageWorkbook(wb, null, false)).toBe(false));
});
