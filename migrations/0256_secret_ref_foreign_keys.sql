-- A secret named by a catalog or an engine attachment must exist.
--
-- `registry.catalog_secret_refs.secret_id` and
-- `registry.engine_catalog_attachments.credential_secret_id` (migration 0147)
-- were bare uuid columns: delete was blocked only by the `used_by` count in the
-- application, so a delete that raced a catalog write, or any other path to
-- `workspace_secrets`, could leave a reference to a secret that no longer
-- exists. Same direction as the other consumers (`REFERENCES workspace_secrets(id)`),
-- RESTRICT so the delete itself fails, never silently clears the reference.
--
-- Rows that already point at a missing secret are cleaned first, or the ADD
-- CONSTRAINT would fail the whole migration:
--   * catalog_secret_refs.secret_id is part of the primary key, so the dangling
--     row is deleted. It counted for nothing in `used_by` (nothing to protect).
--   * attachments.credential_secret_id is nullable, so it is set to NULL. The
--     CHECK `attachments_client_has_credential` forbids a client id without a
--     credential, so such a row loses its `catalog_client_id` too: with the
--     secret gone egret can no longer retire that client anyway, and a NULL
--     client id is the shape `retire_minted_credential` already treats as
--     "nothing to revoke".

DELETE FROM registry.catalog_secret_refs r
 WHERE NOT EXISTS (SELECT 1 FROM workspace_secrets s WHERE s.id = r.secret_id);

UPDATE registry.engine_catalog_attachments a
   SET credential_secret_id = NULL,
       catalog_client_id    = NULL
 WHERE a.credential_secret_id IS NOT NULL
   AND NOT EXISTS (SELECT 1 FROM workspace_secrets s WHERE s.id = a.credential_secret_id);

ALTER TABLE registry.catalog_secret_refs
    ADD CONSTRAINT catalog_secret_refs_secret_fk
    FOREIGN KEY (secret_id) REFERENCES workspace_secrets(id) ON DELETE RESTRICT;

ALTER TABLE registry.engine_catalog_attachments
    ADD CONSTRAINT engine_catalog_attachments_credential_secret_fk
    FOREIGN KEY (credential_secret_id) REFERENCES workspace_secrets(id) ON DELETE RESTRICT;
