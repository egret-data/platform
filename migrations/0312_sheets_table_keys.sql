-- R5 Sheets S5 B8 (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §7.2, §8): the row key of a
-- connected table, 1 to 4 of its columns that together name one row. A comment on a row keeps its
-- own copy of the columns and values (`sheets.comment_threads.row_key`), so changing the key
-- affects new comments only. `object_id` is the data tab key or the table object's id.

CREATE TABLE sheets.table_keys (
    workbook_id uuid NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
    object_id   text NOT NULL,
    columns     text[] NOT NULL CHECK (cardinality(columns) BETWEEN 1 AND 4),
    set_by      uuid NOT NULL,
    set_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (workbook_id, object_id)
);
