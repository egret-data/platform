-- KI-076: folder names are unique ignoring case within one workspace + entity type,
-- and the API trims them and refuses a blank name. The old constraint compared the
-- raw name, so `Finance` and `finance` could coexist.
--
-- EXISTING DUPLICATES. Within each (workspace_id, entity_type) group whose
-- `lower(name)` collides, the oldest folder (by `created_at`, then `id`) keeps its
-- name. Every other one is renamed to `<name> (2)`, `<name> (3)`, ... — the first
-- suffix that is itself free (case-insensitively) in the same group, so an existing
-- `sales (2)` is never overwritten. Rows in other workspaces or of another entity
-- type are untouched.

ALTER TABLE analytics.folders DROP CONSTRAINT folder_name_uniq;

DO $$
DECLARE
    dup       record;
    candidate text;
    n         int;
BEGIN
    FOR dup IN
        SELECT id, workspace_id, entity_type, name
          FROM (SELECT id, workspace_id, entity_type, name, created_at,
                       row_number() OVER (
                           PARTITION BY workspace_id, entity_type, lower(name)
                           ORDER BY created_at, id) AS rank
                  FROM analytics.folders) ranked
         WHERE rank > 1
         ORDER BY workspace_id, entity_type, created_at, id
    LOOP
        n := 2;
        candidate := dup.name || ' (' || n || ')';
        WHILE EXISTS (
            SELECT 1 FROM analytics.folders
             WHERE workspace_id = dup.workspace_id
               AND entity_type = dup.entity_type
               AND lower(name) = lower(candidate)
        ) LOOP
            n := n + 1;
            candidate := dup.name || ' (' || n || ')';
        END LOOP;

        UPDATE analytics.folders SET name = candidate WHERE id = dup.id;
    END LOOP;
END
$$;

CREATE UNIQUE INDEX folders_ws_type_name_lower_key
    ON analytics.folders (workspace_id, entity_type, lower(name));

-- DOWN (sqlx runs migrations forward only; this block is the documented revert).
-- The renames above are NOT undone — they are data cleanup, and reverting the index
-- restores the old case-sensitive uniqueness only. Extracted and executed by
-- `crates/egret-bi/tests/folder_name_migration.rs`.
-- DOWN: DROP INDEX IF EXISTS analytics.folders_ws_type_name_lower_key;
-- DOWN: ALTER TABLE analytics.folders ADD CONSTRAINT folder_name_uniq
-- DOWN:     UNIQUE (workspace_id, entity_type, name);
