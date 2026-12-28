-- Egret Sheets folders: a workbook belongs to an analytics.folders row of entity_type 'sheet'.
-- Deleting a folder leaves its workbooks in Uncategorized (folder_id NULL), like charts,
-- dashboards, datasets, saved queries, apps, alerts and workflows.
--
-- 0303 added `folder_id` without the foreign key. Clear any row that points at a folder
-- that is already gone before adding it, so the constraint can be created.
--
-- Safe to run twice: the constraint is added only when it is missing.

UPDATE sheets.workbooks w
   SET folder_id = NULL
 WHERE w.folder_id IS NOT NULL
   AND NOT EXISTS (SELECT 1 FROM analytics.folders f WHERE f.id = w.folder_id);

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conrelid = 'sheets.workbooks'::regclass
           AND conname = 'workbooks_folder_id_fkey'
    ) THEN
        ALTER TABLE sheets.workbooks
          ADD CONSTRAINT workbooks_folder_id_fkey
          FOREIGN KEY (folder_id) REFERENCES analytics.folders(id) ON DELETE SET NULL;
    END IF;
END $$;
