-- Egret Sheets S1 (spec §3 S1-12, §4): storage and role defaults.
CREATE SCHEMA IF NOT EXISTS sheets;

CREATE TABLE sheets.workbooks (
  id           uuid PRIMARY KEY,
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  name         text NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
  folder_id    uuid NULL,
  created_by   uuid NOT NULL,           -- owner
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now(),
  version      bigint NOT NULL DEFAULT 1,  -- history number of the current version row
  rev          bigint NOT NULL DEFAULT 1,  -- concurrency token: bumped on EVERY write (ETag / If-Match)
  deleted_at   timestamptz NULL
);
CREATE INDEX ON sheets.workbooks (workspace_id) WHERE deleted_at IS NULL;

CREATE TABLE sheets.workbook_versions (
  workbook_id uuid NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
  version     bigint NOT NULL,
  doc         jsonb NOT NULL,
  author      uuid NOT NULL,
  created_at  timestamptz NOT NULL DEFAULT now(),
  label       text NULL,                 -- "Restored from v12", "Unsaved copy"
  PRIMARY KEY (workbook_id, version)
);

CREATE TABLE sheets.boundary_index (
  cache_key  text PRIMARY KEY,           -- sha256 of S1-5 inputs
  workbook_id uuid NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
  step       integer NOT NULL,
  total      bigint NOT NULL,
  keys       jsonb NOT NULL,             -- [[k1, k2, …], …] one entry per step
  built_at   timestamptz NOT NULL DEFAULT now()
);

-- Role defaults (spec §4): viewers read, editors read/write/export, admins manage shares.
INSERT INTO role_permissions (role_id, permission)
SELECT id, 'sheet:read' FROM roles WHERE scope = 'workspace' AND name IN ('ws_viewer', 'ws_editor', 'ws_admin')
ON CONFLICT DO NOTHING;

INSERT INTO role_permissions (role_id, permission)
SELECT id, 'sheet:write' FROM roles WHERE scope = 'workspace' AND name IN ('ws_editor', 'ws_admin')
ON CONFLICT DO NOTHING;

INSERT INTO role_permissions (role_id, permission)
SELECT id, 'sheet:manage' FROM roles WHERE scope = 'workspace' AND name = 'ws_admin'
ON CONFLICT DO NOTHING;

INSERT INTO role_permissions (role_id, permission)
SELECT id, 'sheet:export' FROM roles WHERE scope = 'workspace' AND name IN ('ws_editor', 'ws_admin')
ON CONFLICT DO NOTHING;
