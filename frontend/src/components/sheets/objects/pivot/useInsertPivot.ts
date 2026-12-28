import { useCallback } from "react";
import type { Anchor } from "@/api/generated/model";
import { useInsertObject, type InsertObjectOptions } from "../useInsertObject";
import { buildPivotInsert } from "./insertPivot";

/** Puts a pivot at a cell of the open sheet. */
export function useInsertPivot(options: InsertObjectOptions): (host: string, at: Anchor, source: string) => Promise<{ id: string } | { refusal: string }> {
  const insert = useInsertObject("pivot", options);
  return useCallback((host, at, source) => insert(host, JSON.stringify([host, at, source]), doc => buildPivotInsert(doc, host, at, source)), [insert]);
}
