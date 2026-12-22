import { useCallback, useMemo, useRef, useState } from "react";

import { ApiError } from "@/api/client";
import type { FormulaCheckRequest, FormulaCheckResponse, FunctionDoc } from "@/api/generated/model";
import { sheetsCheckFormula, useSheetsListFunctions } from "@/api/generated/sheets/sheets";

export const FORMULA_HELP_UNAVAILABLE = "Formula help is not available yet. You can still save a formula; it is checked when the workbook saves.";

/** 503 (Sheets off) means "no help", not "broken". The routes no longer answer 501: it is a failure like any other. */
export function isHelpUnavailable(error: unknown): boolean {
  return error instanceof ApiError && error.status === 503;
}

const NONE: readonly FunctionDoc[] = [];

/** The function list changes only with a server release: one read per session is plenty. */
export const FUNCTIONS_STALE_MS = 60 * 60_000;

/** The spreadsheet functions the server knows (`GET /sheets/functions`), cached for an hour and kept for a day. */
export function useFunctions(ws: string): { functions: readonly FunctionDoc[]; unavailable: boolean } {
  const list = useSheetsListFunctions(ws, { query: { retry: false, staleTime: FUNCTIONS_STALE_MS, gcTime: 24 * 60 * 60_000, refetchOnWindowFocus: false } });
  const functions = useMemo(() => (list.data?.status === 200 ? list.data.data.items : NONE), [list.data]);
  return { functions, unavailable: isHelpUnavailable(list.error) };
}

/**
 * `POST /sheets/{id}/formula/check` as a plain function for the editor (which debounces it, 250 ms after the last keystroke, and keeps
 * only the newest answer). Once the server says 503 the check stays off and `unavailable` is true.
 */
export function useFormulaCheck(ws: string, workbookId: string): { check: (req: FormulaCheckRequest) => Promise<FormulaCheckResponse>; unavailable: boolean } {
  const [checkOff, setCheckOff] = useState(false);
  const off = useRef(false);
  const check = useCallback(
    async (req: FormulaCheckRequest): Promise<FormulaCheckResponse> => {
      if (off.current) throw new Error("formula check unavailable");
      try {
        // Generated fetcher, called directly: the editor wants a plain promise per keystroke batch, not a mutation (FE-DATA-2 exception).
        const response = await sheetsCheckFormula(ws, workbookId, req);
        return response.data as FormulaCheckResponse;
      } catch (error) {
        if (isHelpUnavailable(error)) {
          off.current = true;
          setCheckOff(true);
        }
        throw error;
      }
    },
    [workbookId, ws],
  );
  return { check, unavailable: checkOff };
}

/** Both, for a screen that shows the formula editor. */
export function useFormulaTools(ws: string, workbookId: string): { functions: readonly FunctionDoc[]; check: (req: FormulaCheckRequest) => Promise<FormulaCheckResponse>; unavailable: boolean } {
  const { functions, unavailable: listOff } = useFunctions(ws);
  const { check, unavailable: checkOff } = useFormulaCheck(ws, workbookId);
  return { functions, check, unavailable: checkOff || listOff };
}

/** The reason the server gives for a broken formula column: a sentence written for people (not a raw API error). */
export function columnProblemText(problem: { message: string } | null | undefined): string | null {
  if (problem === null || problem === undefined) return null;
  const { message } = problem;
  return message;
}
