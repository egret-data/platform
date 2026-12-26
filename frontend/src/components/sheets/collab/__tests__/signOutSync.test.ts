import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { announceSignOut, isSignedOut, noteSignedIn, onSignOut } from "../signOutSync";
import { loadUnsent, saveUnsent } from "../unsentStore";

const ops = [{ op: "set", r: 0, c: 0, input: "x" }] as const;
const tick = () => new Promise<void>(resolve => setTimeout(resolve, 20));

beforeEach(() => {
  sessionStorage.clear();
  noteSignedIn();
});
afterEach(() => noteSignedIn());

describe("signOutSync", () => {
  it("signing out here clears every kept copy of this tab, tells listeners and stops further keeping", () => {
    saveUnsent("u1", "wb1", { baseRev: 1, ops: [...ops] });
    const heard = vi.fn();
    const off = onSignOut(heard);
    announceSignOut();
    expect(loadUnsent("u1", "wb1")).toBeNull();
    expect(heard).toHaveBeenCalledTimes(1);
    expect(isSignedOut()).toBe(true);
    off();
  });

  it("signing out in another tab reaches this one: its copy goes and it stops keeping", async () => {
    saveUnsent("u1", "wb1", { baseRev: 1, ops: [...ops] });
    const heard = vi.fn();
    const off = onSignOut(heard);
    const other = new BroadcastChannel("egret:sheets:sign-out");
    other.postMessage({ type: "sign-out" });
    await tick();
    other.close();
    expect(loadUnsent("u1", "wb1")).toBeNull();
    expect(heard).toHaveBeenCalledTimes(1);
    expect(isSignedOut()).toBe(true);
    off();
  });

  it("signing in again lets the tab keep copies once more", () => {
    announceSignOut();
    noteSignedIn();
    expect(isSignedOut()).toBe(false);
  });

  it("a listener that was removed hears nothing", () => {
    const heard = vi.fn();
    onSignOut(heard)();
    announceSignOut();
    expect(heard).not.toHaveBeenCalled();
  });
});
