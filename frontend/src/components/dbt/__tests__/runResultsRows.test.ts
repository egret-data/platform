import { expect, it } from "vitest";
import { buildResults } from "../artifactModels";

it("dbt's -1 rows_affected (the adapter does not know) is no row count", () => {
  const { rows } = buildResults({
    results: [
      { unique_id: "model.a", status: "success", execution_time: 1, adapter_response: { rows_affected: -1 } },
      { unique_id: "model.b", status: "success", execution_time: 1, adapter_response: { rows_affected: 0 } },
      { unique_id: "model.c", status: "success", execution_time: 1, adapter_response: { rows_affected: 7 } },
    ],
  });
  expect(Object.fromEntries(rows.map((r) => [r.id, r.rows]))).toEqual({ "model.a": null, "model.b": 0, "model.c": 7 });
});
