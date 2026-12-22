-- Workspace settings: typed per-workspace configuration that is neither a module
-- entitlement (`workspace_features`, on/off only) nor server configuration.
-- Egret Sheets S1 is the first consumer (spec §6 "Admin (workspace settings)"):
-- an absent row is the code-defined default in `egret_sheets::settings::SETTINGS`.
CREATE TABLE workspace_settings (
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  key          text NOT NULL,
  value        jsonb NOT NULL,
  updated_at   timestamptz NOT NULL DEFAULT now(),
  updated_by   uuid NULL,
  PRIMARY KEY (workspace_id, key)
);
