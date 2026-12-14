import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent } from "@testing-library/react";

const runsMock = vi.fn();

vi.mock("@/api/alerts", () => ({
  useScheduleRuns: (...a: unknown[]) => runsMock(...a),
}));
vi.mock("@/routes/explore/Alerts", () => ({
  StateBadge: ({ state }: { state: string }) => <span>{state}</span>,
}));

import { RunLogTable } from "@/components/alerts/RunLogTable";

beforeEach(() => {
  runsMock.mockReset();
});

describe("RunLogTable", () => {
  it("shows a skeleton while runs load", () => {
    runsMock.mockReturnValue({ data: undefined, isLoading: true, isError: false });
    render(<RunLogTable ws="eng" scheduleId="s1" type="alert" />);
    expect(screen.getByTestId("list-skeleton")).toBeInTheDocument();
    expect(screen.queryByText("This schedule has not run yet.")).toBeNull();
  });

  it("shows an error with Retry instead of the empty message when loading runs fails", () => {
    const refetch = vi.fn();
    runsMock.mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: true,
      error: new Error("run log unavailable"),
      refetch,
    });
    render(<RunLogTable ws="eng" scheduleId="s1" type="alert" />);
    expect(screen.getByRole("alert")).toHaveTextContent("run log unavailable");
    expect(screen.queryByText("This schedule has not run yet.")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(refetch).toHaveBeenCalledTimes(1);
  });

  it("renders runs after a successful load", () => {
    runsMock.mockReturnValue({
      data: [
        {
          id: "r1",
          state: "success",
          started_at: "2026-09-01T00:00:00Z",
          value: 3,
          error: null,
          notification_sent_at: null,
        },
      ],
      isLoading: false,
      isError: false,
    });
    render(<RunLogTable ws="eng" scheduleId="s1" type="alert" />);
    expect(screen.getByRole("table")).toBeInTheDocument();
    expect(screen.getByText("success")).toBeInTheDocument();
  });
});
