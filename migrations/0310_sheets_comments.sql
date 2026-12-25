-- R5 Sheets S5 B5 (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §7, §8): comments on cells
-- and rows, their places per version, and mentions. Every table hangs off `sheets.workbooks`, so
-- trash keeps them, delete for ever removes them, and a duplicate starts without any.
--
-- `sheets.comments.body` is '' once a comment is deleted. `table_row` threads (`row_key`) arrive
-- with B8; the column is here so the table does not change again.

CREATE TABLE sheets.comment_threads (
    id           uuid PRIMARY KEY,
    workbook_id  uuid NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
    kind         text NOT NULL CHECK (kind IN ('cell','row','table_row')),
    tab          text NOT NULL,          -- tab key; table_row: the table id
    r            integer,
    c            integer,
    detached     text CHECK (detached IN ('line_deleted','overwritten','tab_deleted','restored')),
    detached_ref text,                   -- content hash or source, to attach again on undo
    row_key      jsonb,                  -- table_row: {"columns":[…],"values":[…],"column":…}
    created_by   uuid NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    resolved_by  uuid,
    resolved_at  timestamptz,
    last_at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON sheets.comment_threads (workbook_id, tab);
CREATE INDEX ON sheets.comment_threads (workbook_id, last_at DESC, id DESC);

CREATE TABLE sheets.comments (
    id         uuid PRIMARY KEY,
    thread_id  uuid NOT NULL REFERENCES sheets.comment_threads(id) ON DELETE CASCADE,
    author     uuid NOT NULL,
    body       text NOT NULL,            -- '' once deleted
    created_at timestamptz NOT NULL DEFAULT now(),
    edited_at  timestamptz,
    deleted_at timestamptz
);
CREATE INDEX ON sheets.comments (thread_id, created_at);

CREATE TABLE sheets.comment_places (
    thread_id    uuid NOT NULL REFERENCES sheets.comment_threads(id) ON DELETE CASCADE,
    from_version bigint NOT NULL,
    tab          text NOT NULL,
    r            integer,
    c            integer,
    detached     text,
    PRIMARY KEY (thread_id, from_version)
);

CREATE TABLE sheets.comment_mentions (
    comment_id uuid NOT NULL REFERENCES sheets.comments(id) ON DELETE CASCADE,
    user_id    uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    read_at    timestamptz,
    mail_state text NOT NULL DEFAULT 'due' CHECK (mail_state IN ('due','sent','skipped','failed')),
    mail_tries smallint NOT NULL DEFAULT 0,
    mail_sent_at timestamptz,            -- when the mail left; one mail per person and thread in 10 min
    PRIMARY KEY (comment_id, user_id)
);
CREATE INDEX ON sheets.comment_mentions (user_id, created_at DESC) WHERE read_at IS NULL;
CREATE INDEX ON sheets.comment_mentions (created_at) WHERE mail_state = 'due';

-- `sheet:comment` for the three built-in workspace roles. A custom role is left as it is: an
-- admin grants the permission to it on purpose. The key is typed (like `sheet:export`), so
-- holding it never gives read access to a workbook.
INSERT INTO role_permissions (role_id, permission)
SELECT id, 'sheet:comment' FROM roles
 WHERE scope = 'workspace' AND name IN ('ws_viewer', 'ws_editor', 'ws_admin')
ON CONFLICT DO NOTHING;
