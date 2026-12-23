-- Egret Sheets S3 (spec 2026-12-23-r5-sheets-s3-design.md §6.7): dashboard tiles that show a
-- workbook chart tab (`card_type = 'sheet_chart'`, `options { workbook_id, tab_key }`).
-- The index answers "which dashboards show this workbook" for the trash and tab-delete warnings.
-- Additive; no other schema change (the workbook doc is jsonb and `card_type` is free text).
CREATE INDEX IF NOT EXISTS dashboard_cards_sheet_workbook_idx
  ON analytics.dashboard_cards ((options->>'workbook_id'))
  WHERE card_type = 'sheet_chart';
