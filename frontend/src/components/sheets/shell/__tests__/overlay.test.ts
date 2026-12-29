import { afterEach, describe, expect, it } from "vitest";
import { overlayOpen } from "../overlay";

const add = (role: string, state?: string) => {
  const el = document.createElement("div");
  el.setAttribute("role", role);
  if (state !== undefined) el.setAttribute("data-state", state);
  document.body.append(el);
  return el;
};

afterEach(() => {
  document.body.innerHTML = "";
});

describe("overlayOpen", () => {
  it("is true while a dialog, alert dialog, menu or select's list is open", () => {
    for (const [role, state] of [["dialog"], ["alertdialog"], ["menu"], ["listbox", "open"]] as const) {
      const el = add(role, state);
      expect(overlayOpen(), role).toBe(true);
      el.remove();
    }
  });

  it("is false after they close, including one still fading out (data-state=closed)", () => {
    for (const [role, state] of [
      ["dialog", "closed"],
      ["alertdialog", "closed"],
      ["menu", "closed"],
      ["listbox", "closed"],
    ] as const) {
      const el = add(role, state);
      expect(overlayOpen(), `${role} ${state}`).toBe(false);
      el.remove();
    }
    expect(overlayOpen()).toBe(false);
  });
});
