// Wire shapes the editor needs, copied from spec §7.2 (R5 S2). B1 generates the real ones from openapi.json;
// until it lands the host passes `check` / `functions` in as props, so nothing here calls the network.
export interface FunctionArgDoc {
  name: string;
  summary: string;
  optional: boolean;
  repeat: boolean;
}

export interface FunctionDoc {
  name: string;
  category: "math" | "logic" | "text" | "date" | "lookup" | "aggregate" | "info";
  syntax: string;
  summary: string;
  args: FunctionArgDoc[];
  paths: ("data" | "sheet")[];
  notes: string | null;
  docs_anchor: string;
}

export interface FormulaCheckRequest {
  tab: string;
  formula: string;
  at: { r: number; c: number } | null;
}

export interface FormulaCheckResponse {
  ok: boolean;
  kind: "row" | "aggregate" | "lookup" | "cell" | null;
  type: "n" | "s" | "b" | "d" | "ts" | null;
  refs: { text: string; start: number; end: number; target: "column" | "cell" | "range" | "tab_column"; tab: string | null }[];
  error: { code: string; message: string; start: number; end: number } | null;
}

export type FormulaCheckFn = (req: FormulaCheckRequest) => Promise<FormulaCheckResponse>;
