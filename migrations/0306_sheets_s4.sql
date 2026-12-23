-- R5 Sheets S4 (spec 2026-12-23-r5-sheets-s4-design.md §7.6): refresh policy and point, export
-- jobs, import uploads; and the hidden refresh flow's `managed_by` value.

-- A workbook's refresh mode. No row = `on_open` (S1–S3 behaviour). `point.pins` maps the table key
-- of each pinned source (`catalog.schema.table`, the key the session pins use) to its Iceberg
-- snapshot id. The key is a source identity, never a tab name or position, so renaming or
-- reordering tabs keeps the point valid; the grid-first redesign will key it by source id.
CREATE TABLE sheets.refresh_policies (
    workbook_id uuid PRIMARY KEY REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
    mode        text        NOT NULL CHECK (mode IN ('on_open', 'scheduled', 'manual')),
    schedule    jsonb       NULL,     -- RefreshSchedule; NOT NULL iff mode = 'scheduled'
    enabled     boolean     NOT NULL DEFAULT true,
    point       jsonb       NULL,     -- { "pins": { "<table key>": <snapshot id> }, "by": uuid, "via": text }
    point_at    timestamptz NULL,
    status      jsonb       NULL,     -- RefreshStatus
    updated_by  uuid        NOT NULL,
    updated_at  timestamptz NOT NULL DEFAULT now(),
    CHECK ((mode = 'scheduled') = (schedule IS NOT NULL))
);

CREATE TABLE sheets.export_jobs (
    id           uuid PRIMARY KEY,
    workspace_id uuid        NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    workbook_id  uuid        NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
    tab_key      text        NOT NULL,
    created_by   uuid        NOT NULL,
    format       text        NOT NULL CHECK (format IN ('csv', 'xlsx')),
    state        text        NOT NULL,
    rows_written bigint      NOT NULL DEFAULT 0,
    truncated    boolean     NOT NULL DEFAULT false,
    object_key   text        NULL,
    file_name    text        NOT NULL,
    bytes        bigint      NULL,
    error        jsonb       NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL
);
CREATE INDEX export_jobs_creator_state_idx ON sheets.export_jobs (created_by, state);
CREATE INDEX export_jobs_expiry_idx ON sheets.export_jobs (expires_at) WHERE object_key IS NOT NULL;

CREATE TABLE sheets.import_uploads (
    id           uuid PRIMARY KEY,
    workspace_id uuid        NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    workbook_id  uuid        NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
    created_by   uuid        NOT NULL,
    object_key   text        NOT NULL,
    format       text        NOT NULL,
    bytes        bigint      NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL
);

-- A workbook's schedule is a hidden flow, `managed_by = 'sheets'` (B4 writes it).
ALTER TABLE workflow.flows DROP CONSTRAINT flows_managed_by_check;
ALTER TABLE workflow.flows
    ADD CONSTRAINT flows_managed_by_check CHECK (managed_by IN ('dbt', 'release', 'sheets'));
