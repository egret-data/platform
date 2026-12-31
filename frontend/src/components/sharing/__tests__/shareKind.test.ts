import { describe, expect, it } from "vitest";
import type { ShareKind } from "../ShareDialog";

describe("ShareKind", () => {
  it("has no workflow kind (the server refuses it as unknown)", () => {
    // @ts-expect-error `tsc -b` fails here if the kind comes back.
    const kind: ShareKind = "workflow";
    expect(kind).toBe("workflow");
  });
});
