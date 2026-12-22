import { render } from "@testing-library/react";
import { DataEditor, GridCellKind } from "@glide-grid";
import { describe, expect, it } from "vitest";

/**
 * The vendored grid styles itself through `@linaria/react`, which `@linaria/vite` compiles
 * (CSS extracted, class and `--var` props injected). A toolchain pair that does not match
 * leaves the raw template in JS and a runtime that throws or renders `mocked-styled-N`.
 */
describe("vendored grid: linaria compilation", () => {
  it("mounts with a compiled container class and its size custom properties", () => {
    const { container } = render(
      <DataEditor
        columns={[{ title: "a", id: "a", width: 100 }]}
        rows={3}
        width={400}
        height={200}
        getCellContent={() => ({ kind: GridCellKind.Text, data: "x", displayData: "x", allowOverlay: false })}
      />,
    );
    const wrapper = container.firstElementChild as HTMLElement;
    expect(wrapper).not.toBeNull();
    // linaria's runtime adds `mocked-styled-N` under NODE_ENV=test; a compiled component also
    // carries its extracted class (`<hash>`), which is what the CSS file is keyed on.
    const compiled = wrapper.className.split(/\s+/).filter(name => name !== "" && !name.startsWith("mocked-styled-"));
    expect(compiled).not.toHaveLength(0);
    // The dynamic width/height interpolations become style custom properties.
    expect(wrapper.getAttribute("style") ?? "").toMatch(/--[\w-]+:\s*400px/);
    expect(wrapper.getAttribute("style") ?? "").toMatch(/--[\w-]+:\s*200px/);
    expect(container.querySelector(".dvn-scroller")).toBeNull();
  });
});
