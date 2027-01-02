import { afterEach, describe, expect, it, vi } from "vitest";
import { newRequestId } from "../requestId";

afterEach(() => vi.unstubAllGlobals());

describe("the id of a request", () => {
  it("is a UUID also where the browser has no randomUUID (an Egret over http)", () => {
    const real = crypto;
    vi.stubGlobal("crypto", { getRandomValues: real.getRandomValues.bind(real) });
    const id = newRequestId();
    expect(id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
    expect(newRequestId()).not.toBe(id);
  });
});
