-- When the sweeper took back the personal-schema grant of a user who was deleted or deactivated.
-- The row itself stays (the schema name is never issued to anyone else); the mark only keeps the
-- sweeper from looking at it again. A session start for that user (a reactivated account) clears
-- it, because the start grants the schema again.
ALTER TABLE dbt.personal_schemas ADD COLUMN revoked_at timestamptz;
