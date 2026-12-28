import {
  AlignCenter,
  AlignLeft,
  AlignRight,
  BarChart3,
  Bold,
  Merge,
  PaintRoller,
  Strikethrough,
  WrapText,
  AlignVerticalJustifyCenter,
  ALargeSmall,
  DollarSign,
  Italic,
  MoveLeft,
  MoveRight,
  Percent,
  Redo2,
  RefreshCw,
  TableProperties,
  Type,
  Underline,
  Undo2,
  ChevronDown,
  type LucideIcon,
  ZoomIn,
} from "lucide-react";
import type { CSSProperties } from "react";
import type { CellRange, ExportFormat, ExportScope } from "@/api/generated/model";
import { SHORTCUT_FORMATS } from "../grid/sheet/formats";
import { fontStack } from "../grid/sheet/cellPaint";
import { ZOOM_LEVELS } from "./zoom";
import { TABLES_IN_FILE } from "../export/ExportMenu";
import { extractActions } from "../extract/extractActions";
import { alternatingAction, condFormatAction } from "../format/condActions";
import { moveTableAction } from "../objects/moveActions";
import { isMacPlatform, shortcutText } from "./keymap";
import type { InsertChoices } from "../chrome/InsertMenu";
import type { SheetGridApi } from "./gridApi";
import type { MergeMode } from "../grid/sheet/types";
import { BORDER_PRESETS, DEFAULT_SIDE } from "./format/BorderPicker";
import type { PanelKind } from "./panels";
import { SELECT_TABLE_WHY, tableOptionsAction, type TableOptions } from "../objects/optionsAction";

export type MenuName = "File" | "Edit" | "View" | "Insert" | "Format" | "Data" | "Help";
export const MENU_ORDER: readonly MenuName[] = ["File", "Edit", "View", "Insert", "Format", "Data", "Help"];

export const READ_ONLY_WHY = "You can view this workbook but not edit it";
/** Why File > Import file… is off for a writer: one import dialog at a time. */
export const IMPORT_BUSY_WHY = "Finish the import that is open first";
export const SELECTION_WHY = "Select cells on a data or sheet tab to export them";
const NEEDS_SHEET_WHY = "Select a cell on a sheet tab to format it";
const NEEDS_DATA_WHY = "Open a data tab to use this";

/** Everything an action may read or do; the workbook screen builds one per render. */
export interface ShellContext {
  /** This workbook can be edited. */
  writable: boolean;
  /** Why the write actions are off when the reason is not "view only" (someone else has control): shown instead of READ_ONLY_WHY. */
  writeOffWhy?: string | null;
  /** The person may create workbooks in this workspace (New workbook, Make a copy). */
  canCreate: boolean;
  canTrash: boolean;
  trashing: boolean;
  tab: "data" | "sheet" | "pivot" | "chart" | null;
  canUndo: boolean;
  canRedo: boolean;
  undo: () => void;
  redo: () => void;
  /** The sheet tab's grid; null on any other tab. */
  sheetGrid: SheetGridApi | null;
  panel: PanelKind | null;
  togglePanel: (kind: PanelKind) => void;
  gridlines: boolean;
  /** The viewer's zoom in percent (View > Zoom): theirs alone, kept in this browser, never written to the workbook. */
  zoom: number;
  setZoom: (percent: number) => void;
  setGridlines: (on: boolean) => void;
  insert: InsertChoices;
  /** Why no tab can be added right now (the tab limit), or null. */
  tabLimitWhy: string | null;
  insertPivot: () => void;
  /** Pivots stand on sheets here: why their editor cannot be opened, or null. Left out in a workbook where they are tabs. */
  pivotEditorWhy?: string | null;
  insertChart: () => void;
  insertSheet: () => void;
  insertDataTab: () => void;
  /** Data > Table options… (G3 F11); null in a workbook without tables on its sheets. */
  tableOptions?: TableOptions | null;
  /** Data > Show as a table in the sheet: on a sheet one table fills; null elsewhere. */
  unfill?: (() => void) | null;
  /** Insert > table when the workbook takes tables on sheets: its label, what it says under it, and why it is off. Without it the item adds a data tab. */
  insertTable?: { label: string; note: string | null; why: string | null } | null;
  /** The active tab is a data tab whose grid is open, or a sheet with a connected table. */
  canRefresh: boolean;
  refresh: () => void;
  /** The server has refresh settings for this workbook; without them the menu item is left out. */
  hasRefreshSettings: boolean;
  openRefreshSettings: () => void;
  canGoToRow: boolean;
  goToRow: () => void;
  newWorkbook: () => void;
  openList: () => void;
  makeCopy: () => void;
  moveToTrash: () => void;
  customFormat: () => void;
  /** Ask before merging when the merge would drop a value; the dialog calls `sheetGrid.merge(mode)` on OK. */
  confirmMerge: (mode: MergeMode) => void;
  openShortcuts: () => void;
  openDocs: () => void;
  /** The person holds `sheet:export`: the export items are shown (the server refuses without it too). */
  canExport: boolean;
  /** The selected range a "selection" export sends (data or sheet tab), or null with nothing selected. */
  exportSelection: CellRange | null;
  /** Starts an export of the active tab, or of `exportSelection` with scope `selection` (S4 F3). */
  exportAs: (format: ExportFormat, scope: ExportScope) => void;
  /** Rows one export may write (the workspace's `export_max_rows`), named in the export hints. */
  exportMaxRows: number;
  /**
   * Export of one connected table over a sheet's cells, all its rows by itself. `name` is the one it takes (the selected one, or the only one of the sheet), null when it must be chosen first. Null: no such table on the open sheet.
   */
  exportTable?: { name: string | null; start: (format: ExportFormat) => void } | null;
  /** File > Import file… may start (S4 F4): a writer with no import dialog open. */
  canImport: boolean;
  /** Opens the file picker; the picked file goes to the import preview. */
  importFile: () => void;
}

export interface ToolbarSpec {
  icon: LucideIcon;
  /** Buttons of one group sit together; groups are separated by a divider. */
  group: "history" | "zoom" | "numfmt" | "font" | "size" | "text" | "cells" | "align" | "insert" | "data";
  /** The button's name when it differs from the menu label. */
  label?: string;
  /** Text drawn before the icon (the decimals buttons read `.0` and `.00`). */
  text?: string;
  pressed?: (ctx: ShellContext) => boolean;
  /** Not a button of its own: the action lives in the dropdown button of this name. */
  overflow?: "Zoom" | "More number formats" | "Align" | "Font" | "Font size" | "Vertical align" | "Wrap" | "Merge";
}

export interface ShellAction {
  id: string;
  menu: MenuName;
  label: string;
  /** Run by its keymap chord (keymap.ts, same id). Every action with a chord shows it in the menu either way. */
  bind?: boolean;
  /** The label when it depends on the workbook; `label` otherwise. */
  labelFor?: (ctx: ShellContext) => string;
  /** Said under the label while the action is on. */
  note?: (ctx: ShellContext) => string | null;
  /** Off for a viewer. */
  write?: boolean;
  enabled: (ctx: ShellContext) => boolean;
  /** Why the action is off, when `enabled` says so. */
  why?: (ctx: ShellContext) => string;
  run: (ctx: ShellContext) => void;
  /** A checkable menu item (Gridlines, Bold…). */
  checked?: (ctx: ShellContext) => boolean;
  toolbar?: ToolbarSpec;
  separatorBefore?: boolean;
  /** Left out of the menu entirely (a missing permission), rather than shown off. */
  hidden?: (ctx: ShellContext) => boolean;
  /** The Format menu submenu the item sits in (Number, Merge cells…); `Text/Font` is the Font submenu inside Text. Items without one are direct. */
  sub?: string;
  /** A colour item: the menu shows a palette that sets this style field (Text colour, Fill colour). */
  colorKey?: "color" | "fill";
  /** The label's own style: a font item is drawn in its font. */
  labelStyle?: CSSProperties;
  /** What a double click on the toolbar button does (Paint format stays armed). */
  runSticky?: (ctx: ShellContext) => void;
}

/** Whether the action is left out of the menu for this person. */
export function isHidden(action: ShellAction, ctx: ShellContext): boolean {
  return action.hidden?.(ctx) === true;
}

/** Why a format control outside the action table (the colour pickers) is off, or null. */
export function formatAvailability(ctx: ShellContext): string | null {
  if (!ctx.writable) return ctx.writeOffWhy ?? READ_ONLY_WHY;
  return canFormat(ctx) ? null : formatWhy(ctx);
}

/** The same for borders, which a pivot has none of. */
export function bordersAvailability(ctx: ShellContext): string | null {
  return ctx.writable && onPivot(ctx) ? NO_BORDERS_WHY : formatAvailability(ctx);
}

/** What a format control changes beyond the selection: a part of a pivot. Said in its tooltip. */
export function formatTitle(ctx: ShellContext, title: string): string {
  const hint = ctx.sheetGrid?.pivot?.part?.hint;
  return hint == null ? title : `${title}. ${hint}`;
}

/** The reason an action is off, or null when it can run. */
export function availability(action: ShellAction, ctx: ShellContext): string | null {
  if (action.write === true && !ctx.writable) return ctx.writeOffWhy ?? READ_ONLY_WHY;
  if (action.enabled(ctx)) return null;
  return action.why?.(ctx) ?? "Not available here";
}

const always = () => true;
/** A table on a sheet needs no new tab; a data tab does. */
const tableWhy = (ctx: ShellContext) => (ctx.insertTable == null ? ctx.tabLimitWhy : ctx.insertTable.why);
/** Cells of a sheet are what is selected: not a table over them, whose hidden cells an action would change unseen. */
const onSheet = (ctx: ShellContext) => ctx.sheetGrid !== null && ctx.sheetGrid.object == null;
const sheetWhy = (ctx: ShellContext) => (ctx.sheetGrid?.object == null ? NEEDS_SHEET_WHY : `"${ctx.sheetGrid.object.name}" is selected. Select cells of the sheet first.`);

const NO_MERGE_WHY = "Cells of a pivot cannot be merged";
const NO_BORDERS_WHY = "Cells of a pivot cannot have borders";
/** The selection is inside a pivot: its cells are its own, and a look is given to a part of it. */
const onPivot = (ctx: ShellContext) => onSheet(ctx) && ctx.sheetGrid?.pivot?.part != null;
const canFormat = (ctx: ShellContext) => onSheet(ctx) && ctx.sheetGrid?.pivot?.part?.why == null;
const formatWhy = (ctx: ShellContext) => (onSheet(ctx) ? (ctx.sheetGrid?.pivot?.part?.why ?? "") : sheetWhy(ctx));

/** One number format: its menu label and the code it sends (`null` is Automatic). */
export const NUMBER_FORMATS: { id: string; label: string; code: string | null; hint: string }[] = [
  { id: "automatic", label: "Automatic", code: null, hint: "" },
  { id: "number", label: "Number", code: SHORTCUT_FORMATS[0], hint: "1,000.12" },
  { id: "currency", label: "Currency", code: SHORTCUT_FORMATS[3], hint: "$1,000.12" },
  { id: "percent", label: "Percent", code: SHORTCUT_FORMATS[4], hint: "10%" },
  { id: "date", label: "Date", code: SHORTCUT_FORMATS[2], hint: "9-Sep-26" },
  { id: "time", label: "Time", code: SHORTCUT_FORMATS[1], hint: "3:59 PM" },
  { id: "scientific", label: "Scientific", code: SHORTCUT_FORMATS[5], hint: "1.01E+03" },
  { id: "plain", label: "Plain text", code: "@", hint: "" },
];

/** One more or one fewer decimal place on a number format code; null (Automatic) starts from `#,##0`. */
export function stepDecimals(code: string | null, delta: 1 | -1): string {
  const base = code === null || code === "@" ? "#,##0" : code;
  const at = base.indexOf(".");
  if (at === -1) {
    if (delta === -1) return base;
    const last = base.search(/0(?!.*0)/);
    return last === -1 ? `${base}.0` : `${base.slice(0, last + 1)}.0${base.slice(last + 1)}`;
  }
  let end = at + 1;
  while (base[end] === "0") end += 1;
  const digits = end - at - 1;
  if (delta === 1) return `${base.slice(0, end)}0${base.slice(end)}`;
  if (digits <= 1) return `${base.slice(0, at)}${base.slice(end)}`;
  return `${base.slice(0, end - 1)}${base.slice(end)}`;
}

export const FONT_SIZES = [6, 7, 8, 9, 10, 11, 12, 14, 18, 24, 36] as const;
/** The size a cell without one is drawn in (the server's default, `dto.rs`), in points. */
export const DEFAULT_FONT_SIZE = 10;
export const MIN_FONT_SIZE = 6;
export const MAX_FONT_SIZE = 72;
/** What the font box shows for a cell without a font: the grid draws it in the app's own font. */
export const DEFAULT_FONT_LABEL = "Default";
export const FONTS = ["Arial", "Calibri", "Courier New", "Georgia", "Roboto Mono", "Times New Roman", "Verdana"] as const;

const SELECT_NUMBER = (id: string) => NUMBER_FORMATS.find(f => f.id === id)!;

function formatAction(id: string, label: string, patch: (ctx: ShellContext) => Parameters<SheetGridApi["format"]>[0], extra: Partial<ShellAction> = {}): ShellAction {
  return {
    id,
    menu: "Format",
    label,
    write: true,
    enabled: canFormat,
    why: formatWhy,
    note: ctx => ctx.sheetGrid?.pivot?.part?.hint ?? null,
    run: ctx => ctx.sheetGrid?.format(patch(ctx)),
    ...extra,
  };
}

/** File > Export: shown only with `sheet:export`; a viewer may export (it is not a write). */
function exportAction(id: string, label: string, format: ExportFormat, scope: ExportScope): ShellAction {
  return {
    id,
    menu: "File",
    label,
    hidden: ctx => !ctx.canExport,
    enabled: scope === "tab" ? ctx => ctx.tab !== null : ctx => (ctx.tab === "data" || ctx.tab === "sheet") && ctx.exportSelection !== null,
    why: scope === "tab" ? () => "Open a tab to export it" : () => SELECTION_WHY,
    note: ctx => (scope === "tab" && ctx.exportTable != null ? TABLES_IN_FILE[format](ctx.exportMaxRows) : null),
    run: ctx => ctx.exportAs(format, scope),
  };
}

/** A connected table over the cells of a sheet by itself: in a CSV of the sheet a long one may have only its first rows. */
function exportTableAction(id: string, as: string, format: ExportFormat): ShellAction {
  return {
    id,
    menu: "File",
    label: `Export table as ${as}`,
    labelFor: ctx => (ctx.exportTable?.name == null ? `Export table as ${as}` : `Export table “${ctx.exportTable.name}” as ${as}`),
    hidden: ctx => !ctx.canExport || ctx.exportTable == null,
    enabled: ctx => ctx.exportTable?.name != null,
    why: () => SELECT_TABLE_WHY,
    run: ctx => ctx.exportTable?.start(format),
  };
}

function mergeAction(id: string, label: string, mode: MergeMode): ShellAction {
  const toolbar: ToolbarSpec = { icon: Merge, group: "cells", overflow: "Merge" };
  return {
    id,
    menu: "Format",
    label,
    sub: "Merge cells",
    write: true,
    enabled: ctx => onSheet(ctx) && !onPivot(ctx) && ctx.sheetGrid?.selection.single === false,
    why: ctx => (!onSheet(ctx) ? sheetWhy(ctx) : onPivot(ctx) ? NO_MERGE_WHY : "Select two or more cells to merge"),
    run: ctx => (ctx.sheetGrid?.selection.hiddenValues(mode) === true ? ctx.confirmMerge(mode) : ctx.sheetGrid?.merge(mode)),
    toolbar,
  };
}

/** The one action table: the menu bar, the toolbar, the shortcuts and the shortcuts dialog all read it. */
export function buildActions(): ShellAction[] {
  const numberAction = (id: string, toolbar?: ToolbarSpec): ShellAction => {
    const f = SELECT_NUMBER(id);
    return formatAction(`format.num.${id}`, f.label, () => ({ num_fmt: f.code }), { sub: "Number", bind: shortcutText(`format.num.${id}`, false) !== undefined, ...(toolbar === undefined ? {} : { toolbar }) });
  };
  const alignAction = (h: "left" | "center" | "right", icon: LucideIcon): ShellAction =>
    formatAction(`format.align.${h}`, `Align ${h}`, () => ({ h }), { sub: "Alignment", toolbar: { icon, group: "align", overflow: "Align" } });
  const toggle = (key: "b" | "i" | "u", id: string, label: string, icon: LucideIcon): ShellAction =>
    formatAction(id, label, ctx => ({ [key]: ctx.sheetGrid?.style[key] === true ? null : true }), {
      sub: "Text",
      bind: true,
      checked: ctx => ctx.sheetGrid?.style[key] === true,
      toolbar: { icon, group: "text", pressed: ctx => ctx.sheetGrid?.style[key] === true },
      ...(key === "b" ? { separatorBefore: true } : {}),
    });

  return [
    // File
    { id: "file.new", menu: "File", label: "New workbook", enabled: ctx => ctx.canCreate, why: () => "You cannot create workbooks in this workspace", run: ctx => ctx.newWorkbook() },
    { id: "file.open", menu: "File", label: "Open…", enabled: always, run: ctx => ctx.openList() },
    { id: "file.copy", menu: "File", label: "Make a copy", enabled: ctx => ctx.canCreate, why: () => "You cannot create workbooks in this workspace", run: ctx => ctx.makeCopy() },
    { id: "file.import", menu: "File", label: "Import file…", write: true, enabled: ctx => ctx.canImport, why: ctx => ctx.tabLimitWhy ?? IMPORT_BUSY_WHY, run: ctx => ctx.importFile(), separatorBefore: true },
    exportAction("file.export-xlsx", "Export tab as Excel (.xlsx)", "xlsx", "tab"),
    exportAction("file.export-csv", "Export tab as CSV", "csv", "tab"),
    exportAction("file.export-sel-xlsx", "Export selection as Excel (.xlsx)", "xlsx", "selection"),
    exportAction("file.export-sel-csv", "Export selection as CSV", "csv", "selection"),
    exportTableAction("file.export-table-xlsx", "Excel (.xlsx)", "xlsx"),
    exportTableAction("file.export-table-csv", "CSV", "csv"),
    { id: "file.history", menu: "File", label: "Version history", enabled: always, run: ctx => ctx.togglePanel("history"), separatorBefore: true },
    {
      id: "file.trash",
      menu: "File",
      label: "Move to trash",
      // No `write`: the rule is owner-or-manage (ctx.canTrash), and the backend lets a read-only owner through.
      enabled: ctx => ctx.canTrash && !ctx.trashing,
      why: ctx => (ctx.trashing ? "Moving to trash…" : "Only the owner can move this workbook to trash"),
      run: ctx => ctx.moveToTrash(),
    },
    // Edit
    { id: "edit.undo", menu: "Edit", label: "Undo", write: true, enabled: ctx => ctx.canUndo, why: () => "Nothing to undo", run: ctx => ctx.undo(), toolbar: { icon: Undo2, group: "history" } },
    { id: "edit.redo", menu: "Edit", label: "Redo", write: true, enabled: ctx => ctx.canRedo, why: () => "Nothing to redo", run: ctx => ctx.redo(), toolbar: { icon: Redo2, group: "history" } },
    { id: "edit.cut", menu: "Edit", label: "Cut", write: true, enabled: onSheet, why: sheetWhy, run: ctx => ctx.sheetGrid?.exec("cut"), separatorBefore: true },
    { id: "edit.copy", menu: "Edit", label: "Copy", enabled: onSheet, why: sheetWhy, run: ctx => ctx.sheetGrid?.exec("copy") },
    {
      id: "edit.paste",
      menu: "Edit",
      label: "Paste",
      write: true,
      enabled: () => false,
      why: () => `Press ${shortcutText("edit.paste", isMacPlatform()) ?? "Ctrl+V"}: a browser menu cannot read the clipboard`,
      run: () => undefined,
    },
    { id: "edit.delete", menu: "Edit", label: "Delete values", write: true, enabled: onSheet, why: sheetWhy, run: ctx => ctx.sheetGrid?.clear("contents") },
    { id: "edit.gotorow", menu: "Edit", label: "Go to row…", enabled: ctx => ctx.canGoToRow, why: () => NEEDS_DATA_WHY, run: ctx => ctx.goToRow(), separatorBefore: true },
    // View
    { id: "view.gridlines", menu: "View", label: "Gridlines", enabled: always, run: ctx => ctx.setGridlines(!ctx.gridlines), checked: ctx => ctx.gridlines },
    {
      id: "view.editor",
      menu: "View",
      label: "Pivot or chart editor",
      enabled: ctx => ctx.tab === "pivot" || ctx.tab === "chart" || (ctx.pivotEditorWhy === null && (ctx.sheetGrid?.pivot != null || ctx.sheetGrid?.object?.type === "chart")),
      why: ctx => ctx.pivotEditorWhy ?? (ctx.pivotEditorWhy === null ? "Select a cell of a pivot table, or a chart, to use this" : "Open a pivot table or chart tab to use this"),
      run: ctx => ctx.togglePanel(ctx.tab === "chart" || ctx.sheetGrid?.object?.type === "chart" ? "chart" : "pivot"),
      checked: ctx => ctx.panel === "pivot" || ctx.panel === "chart",
    },
    ...ZOOM_LEVELS.map(z => ({ id: `view.zoom.${z}`, menu: "View" as const, label: `${z}%`, sub: "Zoom", separatorBefore: z === ZOOM_LEVELS[0], enabled: always, run: (ctx: ShellContext) => ctx.setZoom(z), checked: (ctx: ShellContext) => ctx.zoom === z, toolbar: { icon: ZoomIn, group: "zoom" as const, overflow: "Zoom" as const } })),
    { id: "view.connections", menu: "View", label: "Data connections panel", enabled: ctx => ctx.tab === "data", why: () => NEEDS_DATA_WHY, run: ctx => ctx.togglePanel("columns") },
    // Insert
    {
      id: "insert.table",
      menu: "Insert",
      label: "Data table…",
      labelFor: ctx => ctx.insertTable?.label ?? "Data table…",
      note: ctx => ctx.insertTable?.note ?? null,
      write: true,
      enabled: ctx => tableWhy(ctx) === null,
      why: ctx => tableWhy(ctx) ?? "",
      run: ctx => ctx.insertDataTab(),
    },
    {
      id: "insert.pivot",
      menu: "Insert",
      label: "Pivot table",
      write: true,
      enabled: ctx => ctx.insert.pivot.why === null,
      why: ctx => ctx.insert.pivot.why ?? "",
      run: ctx => ctx.insertPivot(),
      toolbar: { icon: TableProperties, group: "insert", label: "Insert pivot table" },
    },
    {
      id: "insert.chart",
      menu: "Insert",
      label: "Chart",
      write: true,
      enabled: ctx => ctx.insert.chart.why === null,
      why: ctx => ctx.insert.chart.why ?? "",
      run: ctx => ctx.insertChart(),
      toolbar: { icon: BarChart3, group: "insert", label: "Insert chart" },
    },
    { id: "insert.sheet", menu: "Insert", label: "Sheet", write: true, enabled: ctx => ctx.tabLimitWhy === null, why: ctx => ctx.tabLimitWhy ?? "", run: ctx => ctx.insertSheet() },
    // Format
    numberAction("number"),
    numberAction("currency", { icon: DollarSign, group: "numfmt", label: "Format as currency" }),
    numberAction("percent", { icon: Percent, group: "numfmt", label: "Format as percent" }),
    numberAction("plain", { icon: Type, group: "numfmt", overflow: "More number formats" }),
    numberAction("automatic", { icon: ChevronDown, group: "numfmt", overflow: "More number formats" }),
    numberAction("date", { icon: ChevronDown, group: "numfmt", overflow: "More number formats" }),
    numberAction("time", { icon: ChevronDown, group: "numfmt", overflow: "More number formats" }),
    numberAction("scientific", { icon: ChevronDown, group: "numfmt", overflow: "More number formats" }),
    formatAction("format.num.dec-less", "Decrease decimal places", ctx => ({ num_fmt: stepDecimals(ctx.sheetGrid?.style.num_fmt ?? null, -1) }), { sub: "Number", toolbar: { icon: MoveLeft, group: "numfmt", text: ".0" } }),
    formatAction("format.num.dec-more", "Increase decimal places", ctx => ({ num_fmt: stepDecimals(ctx.sheetGrid?.style.num_fmt ?? null, 1) }), { sub: "Number", toolbar: { icon: MoveRight, group: "numfmt", text: ".00" } }),
    {
      id: "format.num.custom",
      menu: "Format",
      label: "Custom format…",
      sub: "Number",
      write: true,
      enabled: onSheet,
      why: sheetWhy,
      run: ctx => ctx.customFormat(),
      toolbar: { icon: ChevronDown, group: "numfmt", overflow: "More number formats" },
    },
    toggle("b", "format.bold", "Bold", Bold),
    toggle("i", "format.italic", "Italic", Italic),
    toggle("u", "format.underline", "Underline", Underline),
    formatAction("format.strike", "Strikethrough", ctx => ({ strike: ctx.sheetGrid?.style.strike === true ? null : true }), {
      sub: "Text",
      checked: ctx => ctx.sheetGrid?.style.strike === true,
      toolbar: { icon: Strikethrough, group: "text", pressed: ctx => ctx.sheetGrid?.style.strike === true },
    }),
    alignAction("left", AlignLeft),
    alignAction("center", AlignCenter),
    alignAction("right", AlignRight),
    formatAction("format.font.default", DEFAULT_FONT_LABEL, () => ({ font: null }), { sub: "Text/Font", checked: ctx => (ctx.sheetGrid?.style.font ?? null) === null, toolbar: { icon: Type, group: "font", overflow: "Font" } }),
    ...FONTS.map(name =>
      formatAction(`format.font.${name}`, name, () => ({ font: name }), { sub: "Text/Font", checked: ctx => ctx.sheetGrid?.style.font === name, labelStyle: { fontFamily: fontStack(name) ?? undefined }, toolbar: { icon: Type, group: "font", overflow: "Font" } }),
    ),
    ...FONT_SIZES.map(size =>
      formatAction(`format.size.${size}`, String(size), () => ({ size }), { sub: "Text/Font size", checked: ctx => (ctx.sheetGrid?.style.size ?? DEFAULT_FONT_SIZE) === size, toolbar: { icon: ALargeSmall, group: "size", overflow: "Font size" } }),
    ),
    ...(["top", "middle", "bottom"] as const).map(v =>
      formatAction(`format.valign.${v}`, `${v[0]!.toUpperCase()}${v.slice(1)}`, () => ({ v }), { sub: "Alignment/Vertical align", checked: ctx => (ctx.sheetGrid?.style.v ?? null) === v, toolbar: { icon: AlignVerticalJustifyCenter, group: "align", overflow: "Vertical align" } }),
    ),
    ...(["overflow", "wrap", "clip"] as const).map(w =>
      formatAction(`format.wrap.${w}`, `${w[0]!.toUpperCase()}${w.slice(1)}`, () => ({ wrap: w }), { sub: "Alignment/Wrapping", checked: ctx => (ctx.sheetGrid?.style.wrap ?? "overflow") === w, toolbar: { icon: WrapText, group: "align", overflow: "Wrap" } }),
    ),
    ...(["all", "horizontal", "vertical"] as const).map(mode =>
      mergeAction(`format.merge.${mode}`, mode === "all" ? "Merge all" : `Merge ${mode}ly`, mode),
    ),
    {
      id: "format.unmerge",
      menu: "Format",
      label: "Unmerge",
      sub: "Merge cells",
      write: true,
      enabled: ctx => onSheet(ctx) && ctx.sheetGrid?.selection.merged === true,
      why: ctx => (!onSheet(ctx) ? sheetWhy(ctx) : "The selection holds no merged cells"),
      run: ctx => ctx.sheetGrid?.unmerge(),
      toolbar: { icon: Merge, group: "cells", overflow: "Merge" },
    },
    ...BORDER_PRESETS.map(p =>
      formatAction(`format.borders.${p.id}`, p.label, () => ({}), {
        sub: "Borders",
        enabled: ctx => onSheet(ctx) && !onPivot(ctx),
        why: ctx => (onPivot(ctx) ? NO_BORDERS_WHY : sheetWhy(ctx)),
        note: () => null,
        run: ctx => ctx.sheetGrid?.borders(p.id, p.id === "none" ? undefined : DEFAULT_SIDE),
      }),
    ),
    ...(["color", "fill"] as const).map(
      (key): ShellAction => ({
        id: `format.${key === "color" ? "text" : "fill"}-colour`,
        menu: "Format",
        label: key === "color" ? "Text colour" : "Fill colour",
        colorKey: key,
        write: true,
        enabled: canFormat,
        why: formatWhy,
        run: () => undefined,
      }),
    ),
    {
      id: "format.paint",
      menu: "Format",
      label: "Paint format",
      write: true,
      enabled: onSheet,
      why: sheetWhy,
      run: ctx => (ctx.sheetGrid?.paint === "off" ? ctx.sheetGrid.armPaint(false) : ctx.sheetGrid?.disarmPaint()),
      runSticky: ctx => ctx.sheetGrid?.armPaint(true),
      toolbar: { icon: PaintRoller, group: "history", pressed: ctx => ctx.sheetGrid !== null && ctx.sheetGrid.paint !== "off" },
    },
    condFormatAction,
    alternatingAction,
    { id: "format.clear", menu: "Format", label: "Clear formatting", bind: true, write: true, enabled: canFormat, why: formatWhy, note: ctx => ctx.sheetGrid?.pivot?.part?.hint ?? null, run: ctx => ctx.sheetGrid?.clear("formats"), separatorBefore: true },
    // Data
    {
      id: "data.refresh",
      menu: "Data",
      label: "Refresh",
      enabled: ctx => ctx.canRefresh,
      why: () => NEEDS_DATA_WHY,
      run: ctx => ctx.refresh(),
      toolbar: { icon: RefreshCw, group: "data" },
    },
    // A viewer may open it too: the dialog is read-only for them.
    { id: "data.refresh-settings", menu: "Data", label: "Refresh settings…", enabled: always, hidden: ctx => !ctx.hasRefreshSettings, run: ctx => ctx.openRefreshSettings() },
    { id: "data.columns", menu: "Data", label: "Columns…", enabled: ctx => ctx.tab === "data", why: () => NEEDS_DATA_WHY, run: ctx => ctx.togglePanel("columns") },
    { id: "data.unfill", menu: "Data", label: "Show as a table in the sheet", write: true, hidden: ctx => ctx.unfill == null, enabled: always, run: ctx => ctx.unfill?.() },
    tableOptionsAction,
    ...extractActions(),
    moveTableAction,
    // Help
    { id: "help.shortcuts", menu: "Help", label: "Keyboard shortcuts", bind: true, enabled: always, run: ctx => ctx.openShortcuts() },
    { id: "help.docs", menu: "Help", label: "Egret Sheets docs", enabled: always, run: ctx => ctx.openDocs() },
  ];
}
