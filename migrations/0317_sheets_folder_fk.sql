-- Egret Sheets folders: a workbook belongs to an analytics.folders row of entity_type 'sheet'.
-- Deleting a folder leaves its workbooks in Uncategorized (folder_id NULL), like charts,
-- dashboards, datasets, saved queries, apps, alerts and workflows.
--
-- 0303 added `folder_id` without the foreign key. Clear any row that points at a folder
-- that is already gone before adding it, so the constraint can be created.
--
-- A deny on such a folder still holds for its workbooks through the id. It is carried to each
-- workbook before the id is cleared, with the same principal, role and expiry, so that the
-- upgrade gives nobody access. Shares of such a folder are not carried.
--
-- Safe to run twice: the constraint is added only when it is missing, and after the first run
-- no workbook points at a missing folder.

INSERT INTO access_grants
    (principal_type, principal_id, role_id, scope_type, scope_id, object_type, effect,
     granted_by, created_at, expires_at)
SELECT g.principal_type, g.principal_id, g.role_id, 'object', w.id, 'sheet', 'deny',
       g.granted_by, g.created_at, g.expires_at
  FROM sheets.workbooks w
  JOIN access_grants g
    ON g.scope_type = 'object' AND g.object_type = 'folder' AND g.effect = 'deny'
   AND g.scope_id = w.folder_id
 WHERE NOT EXISTS (SELECT 1 FROM analytics.folders f WHERE f.id = w.folder_id)
ON CONFLICT ON CONSTRAINT access_grants_principal_role_scope_effect_key DO UPDATE
   SET expires_at = CASE
         WHEN access_grants.expires_at IS NULL OR EXCLUDED.expires_at IS NULL THEN NULL
         ELSE GREATEST(access_grants.expires_at, EXCLUDED.expires_at)
       END;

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
