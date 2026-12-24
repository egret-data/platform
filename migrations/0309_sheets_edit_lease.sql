-- R5 Sheets S5 B2 (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §4, §5, §8): one editor
-- at a time. The edit lease is a row per workbook; every decision on it compares with
-- `clock_timestamp()`, never `now()`. Lock order: `sheets.workbooks` row, then the lease row.

-- `layout_rev`: the last `rev` that moved rows or columns, changed the ordered tab keys or restored
-- a version. `doc_rev`: the last `rev` made by a PUT or a restore. Both start at `rev`, the safe
-- side for old data. `last_write_id`: the `X-Egret-Sheet-Write` of the last accepted write, so a
-- retried write whose answer was lost reads `applied: true`.
ALTER TABLE sheets.workbooks
    ADD COLUMN layout_rev bigint NOT NULL DEFAULT 0,
    ADD COLUMN doc_rev    bigint NOT NULL DEFAULT 0,
    ADD COLUMN last_write_id uuid;
UPDATE sheets.workbooks SET layout_rev = rev, doc_rev = rev;

CREATE TABLE sheets.edit_leases (
    workbook_id   uuid PRIMARY KEY REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
    lease_id      uuid,                 -- NULL: released, reserved for the receiver
    holder_user   uuid,
    holder_client uuid,
    acquired_at   timestamptz,
    expires_at    timestamptz,
    last_edit_at  timestamptz,
    to_user       uuid,                 -- hand-over receiver
    to_client     uuid,
    to_reason     text CHECK (to_reason IN ('take_over','request','own_tab')),
    to_deadline   timestamptz,          -- grace ends; after a release: the release time
    CHECK ((lease_id IS NULL) = (holder_user IS NULL)),
    CHECK ((to_user IS NULL) = (to_deadline IS NULL)),
    CHECK (lease_id IS NOT NULL OR to_user IS NOT NULL)
);

CREATE TABLE sheets.edit_requests (
    id           uuid PRIMARY KEY,
    workbook_id  uuid NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
    user_id      uuid NOT NULL,
    client       uuid NOT NULL,
    created_at   timestamptz NOT NULL,
    UNIQUE (workbook_id, user_id)
);
