import type { Anchor, WorkbookDoc } from "@/api/generated/model";
import { addTab, newTabKey, takenNames } from "../../doc/docOps";
import { newObjectId } from "../../doc/objects";
import { emptyVizParams, nextNumberedName } from "../../viz/vizTabs";
import type { InsertOp } from "../insertTable";
import type { PivotObject } from "./pivotParts";

/** "Pivot N", which no sheet and no object of the workbook is called. */
function nextPivotName(doc: WorkbookDoc): string {
  return nextNumberedName("Pivot", [...takenNames(doc), ...(doc.tabs ?? []).flatMap(t => t.objects ?? [])]);
}

function emptyPivotObject(doc: WorkbookDoc, source: string, anchor: Anchor): PivotObject {
  return { type: "pivot", id: newObjectId(doc), name: nextPivotName(doc), anchor, viz: { source: { tab: source }, viz_type: "pivot_table", params: emptyVizParams("pivot_table"), filters: [] } };
}

/** A new sheet, named after the pivot at its first cell, made active: one change of the document. */
export function withPivotSheet(doc: WorkbookDoc, source: string): { doc: WorkbookDoc; key: string; pivot: PivotObject } {
  const key = newTabKey(doc);
  const pivot = emptyPivotObject(doc, source, { r: 0, c: 0 });
  return { doc: addTab(doc, { key, name: pivot.name, kind: "sheet", objects: [pivot] }), key, pivot };
}

/** The op that puts a new pivot at a cell of a sheet. */
export function buildPivotInsert(doc: WorkbookDoc, host: string, at: Anchor, source: string): InsertOp {
  return { op: "object_insert", tab: host, object: emptyPivotObject(doc, source, at) };
}
