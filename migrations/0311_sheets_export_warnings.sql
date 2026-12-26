-- R5 Sheets G7b B7: what an exported file holds differently from the tab (merges left out, text
-- cut, a CSV of a formatted sheet), as a JSON array of { code, message, count }. Never a cell
-- value. NULL = nothing to tell, or a job from before this column.
ALTER TABLE sheets.export_jobs
    ADD COLUMN warnings jsonb;
