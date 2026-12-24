# Pivot golden fixtures

Shared by the browser's pivot engine (`frontend/src/components/chart/pivot/engine.ts`, `buildPivot`) and the
Rust cross-tab layout (G4 T2). Both must give the same labels, order, totals and percentages for every file.

Each file is `{ name, input, output }`:

- `input` is a `PivotInput` (see `engine.ts`) with `collapsed` as an array of JSON-encoded row paths. `columns` and
  `rows` are the flat ROLLUP(row dims) × ROLLUP(column dims) result the backend returns, with one `__grp_k` marker
  per dimension (`1` = rolled up).
- `output` is `buildPivot(input)` serialised as JSON (`topHeader`, `colLeaves`, `bodyRows`; keys that are
  `undefined` are absent).

Label order (`comparePivotValues`): null first; then numbers and numeric-looking text by value; then text by the
Unicode root collation (tertiary strength); any tie by the code points of the label's text. Descending reverses it.

Do not edit these files by hand. The cases live in `frontend/src/components/chart/pivot/__tests__/goldenCases.ts`;
regenerate with `UPDATE_PIVOT_GOLDEN=1 npx vitest run golden` from `frontend/`.
