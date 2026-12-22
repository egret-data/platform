import type { SheetColumnMeta, SheetTab } from "@/api/generated/model";

const src = (id: string, type: SheetColumnMeta["type"], over: Partial<SheetColumnMeta> = {}): SheetColumnMeta => ({
  id,
  title: id,
  type,
  key: false,
  masked: false,
  calc: false,
  formula: null,
  error: null,
  ...over,
});

/** Source columns Region, Revenue, Cost, as a data tab over a table reports them. */
export const SOURCE_META: SheetColumnMeta[] = [src("region", "s", { title: "Region" }), src("revenue", "n", { title: "Revenue" }), src("cost", "n", { title: "Cost" })];

export const NET_META: SheetColumnMeta = src("c_net", "n", { title: "Net", calc: true, formula: "=[@Revenue]-[@Cost]" });

export const META_WITH_NET: SheetColumnMeta[] = [...SOURCE_META, NET_META];

export function dataTab(over: Partial<SheetTab> = {}): SheetTab {
  return { key: "t1", name: "Sales", kind: "data", source: { type: "dataset", dataset_id: "x" }, ...over };
}
