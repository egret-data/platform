import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { COEDIT_LOAD_FAILED_TEXT, createCoeditBus, useCoedit } from "./useCoedit";

vi.mock("./coeditQueue", () => {
  throw new Error("the chunk did not load");
});

describe("co-edit when its code does not load", () => {
  it("keeps what was typed, then and later, and says so", async () => {
    const bus = createCoeditBus();
    const options = { coedit: { enabled: true, client: "0b6f4f3e-7d1a-4c55-9b0e-2a4f6c1d8e90", bus } };
    const hook = renderHook(() => useCoedit(options as unknown as Parameters<typeof useCoedit>[0]));
    await act(async () => {
      await hook.result.current!.submit([{ op: "set", r: 0, c: 0, input: "typed" }]);
    });
    await waitFor(() => expect(hook.result.current!.problem?.message).toBe(COEDIT_LOAD_FAILED_TEXT));
    expect(hook.result.current!.kept?.copyText).toContain("typed");
    await act(async () => {
      await hook.result.current!.submit([{ op: "set", r: 1, c: 0, input: "more" }]);
    });
    expect(hook.result.current!.kept?.copyText).toContain("more");
  });
});
