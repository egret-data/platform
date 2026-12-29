import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { VersionHistory } from "../VersionHistory";

const mock = vi.hoisted(() => ({ items: [] as unknown[] }));

vi.mock("@/api/generated/sheets/sheets", () => ({
  useSheetsListVersions: () => ({
    data: { data: { items: mock.items } },
    isLoading: false,
    isError: false,
  }),
  useSheetsGetVersion: () => ({ data: undefined }),
}));

interface Author {
  id: string;
  display_name: string;
}

const person = (id: string, display_name: string): Author => ({ id, display_name });

const version = (number: number, authors: Author[]) => ({
  version: number,
  author: authors[0]?.id ?? "u",
  authors,
  created_at: "2026-01-01T00:00:00Z",
  label: null,
});

const renderHistory = () =>
  render(
    <VersionHistory
      ws="ws"
      id="wb1"
      currentVersion={1}
      canRestore
      unsavedCopies={[]}
      onRestore={vi.fn()}
      onApplyCopy={vi.fn()}
    />,
  );

describe("VersionHistory author names", () => {
  it("shows a single author's name", () => {
    mock.items = [version(1, [person("u1", "Lan")])];
    renderHistory();
    expect(screen.getByText("Lan")).toBeInTheDocument();
    expect(screen.getByTitle("Lan")).toBeInTheDocument();
  });

  it("joins two authors with and", () => {
    mock.items = [version(1, [person("u1", "Lan"), person("u2", "Minh")])];
    renderHistory();
    expect(screen.getByText("Lan and Minh")).toBeInTheDocument();
    expect(screen.getByTitle("Lan, Minh")).toBeInTheDocument();
  });

  it("names the first two and counts four authors, with every name in the tooltip and for screen readers", () => {
    mock.items = [
      version(1, [person("u1", "Lan"), person("u2", "Minh"), person("u3", "An"), person("u4", "Binh")]),
    ];
    renderHistory();
    expect(screen.getByText("Lan, Minh and 2 others")).toBeInTheDocument();
    expect(screen.getByTitle("Lan, Minh, An, Binh")).toBeInTheDocument();
    expect(screen.getByText("Lan, Minh, An, Binh")).toBeInTheDocument();
  });

  it("writes one other, not one others, for three authors", () => {
    mock.items = [version(1, [person("u1", "Lan"), person("u2", "Minh"), person("u3", "An")])];
    renderHistory();
    expect(screen.getByText("Lan, Minh and 1 other")).toBeInTheDocument();
  });

  it("shows Deleted user for a person who is gone, never an email or an id", () => {
    const gone = "9a4c2f10-7b1e-4c7a-8f35-2d90b6e1a4c3";
    mock.items = [version(1, [person(gone, "Deleted user")])];
    renderHistory();
    expect(screen.getByText("Deleted user")).toBeInTheDocument();
    expect(screen.queryByText(gone)).toBeNull();
    expect(screen.queryByText(/@/)).toBeNull();
  });

  it("keeps a long name whole in the tooltip and for screen readers while the visible label stays short", () => {
    const long = "A".repeat(200);
    mock.items = [version(1, [person("u1", long), person("u2", "Minh"), person("u3", "An")])];
    renderHistory();
    expect(screen.getByTitle(`${long}, Minh, An`)).toBeInTheDocument();
    expect(screen.getByText(`${long}, Minh and 1 other`)).toBeInTheDocument();
    expect(screen.getByText(`${long}, Minh, An`)).toBeInTheDocument();
  });
});
