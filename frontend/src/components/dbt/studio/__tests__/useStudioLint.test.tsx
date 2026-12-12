import type { ReactNode } from "react";
import { act, renderHook } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { DBT_NOT_CONFIGURED_MESSAGE, SESSION_TLS_FAILED_MESSAGE } from "../../dbtErrors";

const api = vi.hoisted(() => ({ dbtLint: vi.fn(), dbtFormat: vi.fn() }));
vi.mock("@/api/generated/dbt/dbt", async (orig) => ({ ...(await orig<object>()), dbtLint: api.dbtLint, dbtFormat: api.dbtFormat }));

import { lintErrorMessage, useStudioLint } from "../useStudioLint";

const wrapper = ({ children }: { children: ReactNode }) => (
  <QueryClientProvider client={new QueryClient()}>{children}</QueryClientProvider>
);
const CASES = [
  ["dbt_not_configured", 503, DBT_NOT_CONFIGURED_MESSAGE],
  ["session_tls_failed", 503, SESSION_TLS_FAILED_MESSAGE],
] as const;

describe("lintErrorMessage", () => {
  for (const [code, status, message] of CASES) {
    it(`says ${code} in words, without the code`, () => {
      for (const what of ["Lint", "Format", "Fix"] as const) {
        const text = lintErrorMessage(new ApiError(status, "raw server text", code), what);
        expect(text).toBe(message);
        expect(text).not.toContain(code);
      }
    });
  }
});

describe("useStudioLint with the new error codes", () => {
  for (const [code, status, message] of CASES) {
    it(`Lint, Fix and Format report ${code} in words`, async () => {
      const err = new ApiError(status, "raw server text", code);
      api.dbtLint.mockRejectedValue(err);
      api.dbtFormat.mockRejectedValue(err);
      const { result } = renderHook(() => useStudioLint("acme", "p1"), { wrapper });

      await act(async () => { expect(await result.current.runLint("models/a.sql", "select 1")).toBe(false); });
      expect(result.current.lint).toEqual({ status: "error", path: "models/a.sql", message });

      let fix: unknown;
      await act(async () => { fix = await result.current.runFix("models/a.sql", "select 1"); });
      expect(fix).toEqual({ kind: "error", message });

      let format: unknown;
      await act(async () => { format = await result.current.runFormat("models/a.sql", "select 1"); });
      expect(format).toEqual({ kind: "error", message });
      expect(JSON.stringify([result.current.lint, fix, format])).not.toContain(code);
    });
  }
});
