import { render, screen } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { ApiError } from "@/api/client";

const catalogs = {
  data: undefined,
  isLoading: false,
  isError: true,
  error: new ApiError(403, "forbidden"),
};

vi.mock("@/api/sqllab", () => ({
  useDatabases: () => ({ data: [{ id: "db-prov", name: "trino-prod", engine: "trino", engine_id: "eng-1" }] }),
  useCatalogs: () => catalogs,
  useSchemas: () => ({ data: [] }),
  useTables: () => ({ data: [] }),
  useColumns: () => ({ data: [] }),
  useSearchObjects: () => ({ data: undefined, isLoading: false, isError: false }),
  fqnOf: (h: { catalog: string; schema: string; table: string }) => (h.catalog ? `${h.catalog}.${h.schema}.${h.table}` : `${h.schema}.${h.table}`),
}));

import { DataPanel } from "@/components/sqllab/DataPanel";
import { SQL_LAB_PERMISSION_MESSAGE } from "@/components/sqllab/permissionMessage";

function renderPanel() {
  return render(
    <DataPanel ws="eng" dbId="db-prov" onDb={vi.fn()} onInsert={vi.fn()} onWords={vi.fn()} />,
  );
}

test("KI-385: a Viewer's 403 on the Explorer explains the missing query:run permission", () => {
  renderPanel();
  expect(screen.getByText(SQL_LAB_PERMISSION_MESSAGE)).toBeInTheDocument();
  expect(screen.queryByText("Couldn’t load — no access or engine error.")).toBeNull();
});

test("a non-403 engine error keeps the generic Explorer wording", () => {
  const original = catalogs.error;
  catalogs.error = new ApiError(502, "engine unreachable");
  try {
    renderPanel();
    expect(screen.getByText("Couldn’t load — no access or engine error.")).toBeInTheDocument();
    expect(screen.queryByText(SQL_LAB_PERMISSION_MESSAGE)).toBeNull();
  } finally {
    catalogs.error = original;
  }
});
