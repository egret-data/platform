-- R5 Sheets co-editing T1a (plan 2026-12-28-r5-sheets-coedit-plan.md): what each write moved and
-- changed, so that a write made on an older revision can be moved to where its cells are now.
-- Rows are written only while `sheets.coedit` is on; a workbook keeps at most a day of them.
--
-- `steps` and `inverse` are never sent to another person: `inverse` is for a retry by the same
-- author and holds what they typed over.
--
-- Safe beside a server of the version before: it neither reads the table nor names the new
-- column. The column has no default, so adding it does not rewrite the versions.

CREATE TABLE IF NOT EXISTS sheets.workbook_ops (
    workbook_id uuid NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
    seq         bigint NOT NULL,        -- the workbook's rev after the write
    author      uuid NOT NULL,
    client      uuid NOT NULL,          -- the browser tab
    write_id    uuid NOT NULL,          -- its X-Egret-Sheet-Write
    steps       jsonb NOT NULL,
    undoes      bigint[],               -- the seqs this write takes back
    inverse     jsonb,                  -- NULL after 10 minutes or over 256 KB
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (workbook_id, seq),
    UNIQUE (workbook_id, author, write_id)
);

-- Everyone who wrote in a version, when it was more than its `author`.
ALTER TABLE sheets.workbook_versions ADD COLUMN IF NOT EXISTS authors uuid[];
