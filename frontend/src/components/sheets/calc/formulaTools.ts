import { useCallback, useMemo, useRef, useState } from "react";

import { ApiError } from "@/api/client";
import type { FormulaCheckRequest, FormulaCheckResponse, FunctionDoc } from "@/api/generated/model";
import { sheetsCheckFormula, useSheetsListFunctions } from "@/api/generated/sheets/sheets";

export const FORMULA_HELP_UNAVAILABLE = "Formula help is not available yet. You can still save a formula; it is checked when the workbook saves.";

/** 501 `not_implemented` (the route is frozen but not built) and 503 (Sheets off) mean "no help", not "broken". */
export function isHelpUnavailable(error: unknown): boolean {
  return error instanceof ApiError && (error.status === 501 || error.status === 503);
}

const NONE: readonly FunctionDoc[] = [];

/**
 * The function list and the live check for the formula editor, from the generated client. While B4 and B5 are stubs
 * both answer 501: the editor then has no autocomplete and no underline, and `unavailable` lets the screen say so.
 */
export function useFormulaTools(ws: string, workbookId: string): { functions: readonly FunctionDoc[]; check: (req: FormulaCheckRequest) => Promise<FormulaCheckResponse>; unavailable: boolean } {
  const list = useSheetsListFunctions(ws, { query: { retry: false, staleTime: 5 * 60_000 } });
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

  const functions = useMemo(() => (list.data?.status === 200 ? (list.data.data.items) : NONE), [list.data]);
  return { functions, check, unavailable: checkOff || isHelpUnavailable(list.error) };
}

/** The reason the server gives for a broken formula column: a sentence written for people (not a raw API error). */
export function columnProblemText(problem: { message: string } | null | undefined): string | null {
  if (problem === null || problem === undefined) return null;
  const { message } = problem;
  return message;
}
