import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { VersionHistory } from "../VersionHistory";

vi.mock("@/api/generated/sheets/sheets", () => ({
  useSheetsListVersions: () => ({
    data: { data: { items: [3, 1].map(version => ({ version, author: "Ana", created_at: "2026-01-01T00:00:00Z", label: null })) } },
    isLoading: false,
    isError: false,
  }),
  useSheetsGetVersion: () => ({ data: undefined }),
}));

describe("VersionHistory after cell writes", () => {
  // A cell write moves the server's version without the document editor adopting it.
  it("takes the newest saved version as current, not the older one the editor still holds", () => {
    render(<VersionHistory ws="ws" id="wb1" currentVersion={1} canRestore unsavedCopies={[]} onRestore={vi.fn()} onApplyCopy={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Restore version 1" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Restore version 3" })).toBeDisabled();
    expect(screen.getByText("current").parentElement).toHaveTextContent("Version 3");
  });
});
