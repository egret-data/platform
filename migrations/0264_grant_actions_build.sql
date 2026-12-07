-- Grant action vocabulary gains `build`: drop + alter without grant/revoke,
-- the level dbt's service accounts get. A strict superset of 0232's CHECK.
ALTER TABLE perm.grants DROP CONSTRAINT IF EXISTS grants_actions_vocab;
ALTER TABLE perm.grants
    ADD CONSTRAINT grants_actions_vocab
    CHECK (actions <@ ARRAY['browse', 'read', 'write', 'create', 'build', 'manage']);
