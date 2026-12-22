-- Egret Sheets S2 (spec 2026-12-22-r5-sheets-s2-design.md §6.1): sheet-tab content, content-addressed.
-- A sheet tab in the workbook doc holds `content: "sha256:<hex>"`; the inputs, styles and sizes
-- live here, one row per distinct content per workbook. Values are never stored (S2-5).
CREATE TABLE sheets.tab_contents (
  workbook_id uuid        NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
  hash        bytea       NOT NULL CHECK (length(hash) = 32),  -- sha256 of the canonical content JSON
  content     jsonb       NOT NULL,
  cells       integer     NOT NULL CHECK (cells >= 0),          -- non-empty cells, for the workbook cap
  created_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workbook_id, hash)
);
