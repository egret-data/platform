-- 0314_older_column_names.sql
--
-- A renamed column's classifications now stay on its old name too, as path
-- rules already do: older versions of the table still have the column under
-- that name. Columns renamed before this version have them on the new name only.
--
-- SQL cannot recompile policies, so this only makes the list the server's start
-- fills once and works off (`egret_perm_compile::older_versions::backfill_older_names`),
-- each table in one transaction with its policies. No policy changes here.
CREATE TABLE IF NOT EXISTS catalog_tag_older_names (
    tag_id       uuid NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    warehouse_id uuid NOT NULL,
    schema_name  text NOT NULL,
    table_name   text NOT NULL,
    column_name  text NOT NULL,
    PRIMARY KEY (tag_id, warehouse_id, schema_name, table_name, column_name)
);

-- One row once the list was made, so a classification removed afterwards is
-- never put back.
CREATE TABLE IF NOT EXISTS catalog_tag_older_names_listed (
    only_row  boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    listed_at timestamptz NOT NULL DEFAULT now()
);
