import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { ViewColumn } from "../doc/docOps";
import { viewColumns } from "../doc/docOps";
import { BrokenFormulas } from "./BrokenFormulas";
import { META_WITH_NET, NET_META, dataTab } from "./calcFixtures";

const BAD = { ...NET_META, id: "c_bad", title: "Bad", formula: "=[@Nope]", error: { code: "#REF!", message: "This formula refers to a column that does not exist: Nope." } };

function columns(): ViewColumn[] {
  return viewColumns(dataTab(), [...META_WITH_NET, BAD]);
}

describe("BrokenFormulas", () => {
  it("renders nothing when every calculated column computes", () => {
    const { container } = render(<BrokenFormulas columns={viewColumns(dataTab(), META_WITH_NET)} onFix={vi.fn()} />);
    expect(container).toBeEmptyDOMElement();
  });

  it("lists each broken column with the server's sentence; source columns and healthy calc columns are not listed", () => {
    render(<BrokenFormulas columns={columns()} onFix={vi.fn()} />);
    const list = screen.getByRole("region", { name: "Broken formulas" });
    const items = within(list).getAllByRole("listitem");
    expect(items).toHaveLength(1);
    expect(items[0]).toHaveTextContent("Bad");
    expect(items[0]).toHaveTextContent("This formula refers to a column that does not exist: Nope.");
    expect(within(list).queryByText("Net")).toBeNull();
  });

  it("a source column that carries an error is not listed as a broken formula", () => {
    const sourceWithError = { ...META_WITH_NET[0]!, error: { code: "#REF!", message: "The source column is unavailable." } };
    const cols = viewColumns(dataTab(), [sourceWithError, ...META_WITH_NET.slice(1)]);
    const { container } = render(<BrokenFormulas columns={cols} onFix={vi.fn()} />);
    expect(container).toBeEmptyDOMElement();
  });

  it("Fix asks the host to focus the formula bar on that column", async () => {
    const onFix = vi.fn();
    render(<BrokenFormulas columns={columns()} onFix={onFix} />);
    await userEvent.setup().click(screen.getByRole("button", { name: "Fix Bad" }));
    expect(onFix).toHaveBeenCalledWith("c_bad");
  });

  it("a read-only viewer sees the list but no Fix button", () => {
    render(<BrokenFormulas columns={columns()} onFix={vi.fn()} canWrite={false} />);
    expect(screen.getByRole("region", { name: "Broken formulas" })).toBeVisible();
    expect(screen.queryByRole("button", { name: /Fix/ })).toBeNull();
  });
});
