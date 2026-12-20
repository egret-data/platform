import { render, screen } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { ApiError } from "@/api/client";
import { SQL_LAB_PERMISSION_MESSAGE } from "@/components/sqllab/permissionMessage";

const state = { error: new ApiError(403, "forbidden") as unknown };
vi.mock("@/api/sqllab", () => ({
  useHistory: () => ({ data: undefined, isLoading: false, isError: true, error: state.error }),
  useClearHistory: () => ({ mutateAsync: vi.fn(), isPending: false }),
}));

import { HistoryTab } from "@/components/sqllab/HistoryTab";

test("KI-385: a Viewer's History list explains the missing query:run permission", () => {
  render(<HistoryTab ws="eng" databases={[]} canRunQueries={false} onLoad={vi.fn()} onRun={vi.fn()} />);
  expect(screen.getByRole("alert")).toHaveTextContent(SQL_LAB_PERMISSION_MESSAGE);
});
