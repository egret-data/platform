import { renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { useColumnDrag } from "./columnDrag";

const drag = () => renderHook(() => useColumnDrag()).result.current;

describe("useColumnDrag: Glide's resize calls reduced to drag, fit or nothing", () => {
  it("a press that never moved saves nothing; a double-click's lone resize fits", () => {
    const d = drag();
    d.start(0, 200);
    expect(d.end()).toBe("nothing");
    expect(d.move(0, 180)).toBe("fit");
  });

  it("a drag saves its width, and two quick drags the grid takes for a double-click keep the second width", () => {
    const d = drag();
    d.start(0, 120);
    expect(d.move(0, 200)).toBe("drag");
    expect(d.end()).toBe("save");
    d.start(0, 200);
    expect(d.move(0, 260)).toBe("drag");
    expect(d.end()).toBe("save");
    // Glide asks for a fit right after the second drag because the two came fast.
    expect(d.move(0, 140)).toBe("nothing");
  });

  it("a click right after a drag is not a fit: the dragged width stays", () => {
    const d = drag();
    d.start(0, 120);
    expect(d.move(0, 200)).toBe("drag");
    expect(d.end()).toBe("save");
    // An immediate click on the same edge: press, release, then Glide's double-click resize.
    d.start(0, 200);
    expect(d.end()).toBe("nothing");
    expect(d.move(0, 140), "the click must not fit over the dragged width").toBe("nothing");
  });

  it("a genuine double-click after a drag still fits", () => {
    const d = drag();
    d.start(0, 120);
    expect(d.move(0, 200)).toBe("drag");
    expect(d.end()).toBe("save");
    // The click that follows the drag (ignored)…
    d.start(0, 200);
    expect(d.end()).toBe("nothing");
    expect(d.move(0, 300)).toBe("nothing");
    // …then a real double-click: two presses, then the fit resize.
    d.start(0, 200);
    expect(d.end()).toBe("nothing");
    d.start(0, 200);
    expect(d.end()).toBe("nothing");
    expect(d.move(0, 140)).toBe("fit");
  });
});
