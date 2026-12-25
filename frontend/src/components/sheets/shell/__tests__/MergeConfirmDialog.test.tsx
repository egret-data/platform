import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { MergeConfirmDialog } from "../ShellDialogs";

describe("MergeConfirmDialog", () => {
  it("says what is lost; Cancel merges nothing and OK merges", async () => {
    const onConfirm = vi.fn();
    const onOpenChange = vi.fn();
    const u = userEvent.setup();
    render(<MergeConfirmDialog open onConfirm={onConfirm} onOpenChange={onOpenChange} />);
    expect(screen.getByText("Merging keeps only the upper-left value.")).toBeInTheDocument();
    await u.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onConfirm).not.toHaveBeenCalled();
    expect(onOpenChange).toHaveBeenLastCalledWith(false);
    await u.click(screen.getByRole("button", { name: "OK" }));
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });
});
