-- Slice A10 (issues, projects and milestones): the nine `dbt.plan_*` tables, the merge mark
-- on `dbt.change_requests`, their keys and indexes, and the seeded plan permissions.
--
-- Spec: docs/en/specs/2026-12-25-airflow-a10-planning-design.md section 4.2.
-- Every table is scoped by `workspace_id`; composite foreign keys keep a row from pointing
-- into another workspace.

ALTER TABLE dbt.projects ADD CONSTRAINT dbt_projects_id_ws UNIQUE (id, workspace_id);

CREATE TABLE dbt.plan_workspaces (
    workspace_id uuid PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
    last_number  integer NOT NULL DEFAULT 0,
    board_name   text CHECK (char_length(board_name) BETWEEN 1 AND 80)
);

CREATE TABLE dbt.plan_milestones (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    title        text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 100),
    description  text NOT NULL DEFAULT '' CHECK (char_length(description) <= 5000),
    due_date     date,
    closed_at    timestamptz,
    created_by   uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    UNIQUE (id, workspace_id)
);
CREATE UNIQUE INDEX dbt_plan_milestones_title ON dbt.plan_milestones (workspace_id, lower(title));

CREATE TABLE dbt.plan_issues (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id  uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    number        integer NOT NULL CHECK (number > 0),
    parent_id     uuid,
    type          text CHECK (type IN ('bug','feature','task')),
    title         text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 200),
    description   text NOT NULL DEFAULT '' CHECK (char_length(description) <= 60000),
    text_version  integer NOT NULL DEFAULT 1,
    status        text NOT NULL DEFAULT 'todo'
                  CHECK (status IN ('todo','in_progress','in_review','done')),
    close_reason  text CHECK (close_reason IN ('completed','not_planned','duplicate')),
    closed_at     timestamptz,
    closed_by     uuid REFERENCES users(id) ON DELETE SET NULL,
    milestone_id  uuid,
    created_by    uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now(),
    deleted_at    timestamptz,
    UNIQUE (workspace_id, number),
    UNIQUE (id, workspace_id),
    FOREIGN KEY (parent_id, workspace_id) REFERENCES dbt.plan_issues (id, workspace_id),
    FOREIGN KEY (milestone_id, workspace_id)
        REFERENCES dbt.plan_milestones (id, workspace_id) ON DELETE SET NULL (milestone_id),
    CHECK (parent_id <> id),
    CHECK ((status = 'done') = (close_reason IS NOT NULL)),
    CHECK ((status = 'done') = (closed_at IS NOT NULL)),
    CHECK (deleted_at IS NULL OR parent_id IS NULL)
);
CREATE INDEX dbt_plan_issues_ws_created
    ON dbt.plan_issues (workspace_id, created_at DESC, id DESC) WHERE deleted_at IS NULL;
CREATE INDEX dbt_plan_issues_ws_updated
    ON dbt.plan_issues (workspace_id, updated_at DESC, id DESC) WHERE deleted_at IS NULL;
CREATE INDEX dbt_plan_issues_parent ON dbt.plan_issues (parent_id);
CREATE INDEX dbt_plan_issues_milestone ON dbt.plan_issues (milestone_id);

CREATE TABLE dbt.plan_assignees (
    issue_id uuid NOT NULL, user_id uuid NOT NULL, workspace_id uuid NOT NULL,
    PRIMARY KEY (issue_id, user_id),
    FOREIGN KEY (issue_id, workspace_id) REFERENCES dbt.plan_issues (id, workspace_id) ON DELETE CASCADE,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);
CREATE INDEX dbt_plan_assignees_user ON dbt.plan_assignees (user_id);

CREATE TABLE dbt.plan_labels (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name         text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 50),
    color        text NOT NULL DEFAULT 'gray'
                 CHECK (color IN ('gray','red','orange','yellow','green','teal','blue','purple')),
    UNIQUE (id, workspace_id)
);
CREATE UNIQUE INDEX dbt_plan_labels_name ON dbt.plan_labels (workspace_id, lower(name));

CREATE TABLE dbt.plan_issue_labels (
    issue_id uuid NOT NULL, label_id uuid NOT NULL, workspace_id uuid NOT NULL,
    PRIMARY KEY (issue_id, label_id),
    FOREIGN KEY (issue_id, workspace_id) REFERENCES dbt.plan_issues (id, workspace_id) ON DELETE CASCADE,
    FOREIGN KEY (label_id, workspace_id) REFERENCES dbt.plan_labels (id, workspace_id) ON DELETE CASCADE
);
CREATE INDEX dbt_plan_issue_labels_label ON dbt.plan_issue_labels (label_id);

CREATE TABLE dbt.plan_links (
    issue_id uuid NOT NULL, change_request_id uuid NOT NULL,
    project_id uuid NOT NULL, workspace_id uuid NOT NULL,
    source     text NOT NULL CHECK (source IN ('description','person','branch')),
    created_by uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (issue_id, change_request_id, source),
    FOREIGN KEY (issue_id, workspace_id) REFERENCES dbt.plan_issues (id, workspace_id) ON DELETE CASCADE,
    FOREIGN KEY (project_id, workspace_id) REFERENCES dbt.projects (id, workspace_id) ON DELETE CASCADE,
    FOREIGN KEY (change_request_id, project_id) REFERENCES dbt.change_requests (id, project_id) ON DELETE CASCADE
);
CREATE INDEX dbt_plan_links_cr ON dbt.plan_links (change_request_id);

CREATE TABLE dbt.plan_branches (
    project_id uuid NOT NULL, workspace_id uuid NOT NULL,
    name       text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 255),
    issue_id   uuid NOT NULL,
    created_by uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, name),
    FOREIGN KEY (issue_id, workspace_id) REFERENCES dbt.plan_issues (id, workspace_id) ON DELETE CASCADE,
    FOREIGN KEY (project_id, workspace_id) REFERENCES dbt.projects (id, workspace_id) ON DELETE CASCADE
);
CREATE INDEX dbt_plan_branches_issue ON dbt.plan_branches (issue_id);

CREATE TABLE dbt.plan_timeline (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    issue_id   uuid NOT NULL, workspace_id uuid NOT NULL,
    kind       text NOT NULL CHECK (kind IN ('comment','event')),
    actor      uuid REFERENCES users(id) ON DELETE SET NULL,
    event      text, data jsonb,
    body_md    text CHECK (char_length(body_md) <= 10000),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    edited_at  timestamptz, deleted_at timestamptz,
    FOREIGN KEY (issue_id, workspace_id) REFERENCES dbt.plan_issues (id, workspace_id) ON DELETE CASCADE,
    CHECK ((kind = 'event') = (event IS NOT NULL))
);
CREATE INDEX dbt_plan_timeline_issue ON dbt.plan_timeline (issue_id, created_at, id);

-- The merge mark of section 5: a pull request first stored as merged without its merge message
-- is marked; the merge message acts on the mark and clears it. Adding a column with a constant
-- default does not rewrite the table and takes only a short lock.
ALTER TABLE dbt.change_requests ADD COLUMN plan_merge_pending boolean NOT NULL DEFAULT false;

-- When an Egret merge attempt was claimed. Only `claim_merge` writes it, so another write that
-- bumps `updated_at` cannot reopen a stale attempt's five-minute window.
ALTER TABLE dbt.change_requests ADD COLUMN merge_claimed_at timestamptz;

-- Permissions (declared in `egret-core::rbac`); both also need `dbt:read`. Who gets what follows
-- the design permissions in 0290: reading goes with `dbt:read` and writing with `dbt:develop`;
-- `ws_admin` gets both. Viewers do not hold `dbt:read` (0249), so they get neither.
INSERT INTO role_permissions (role_id, permission)
SELECT DISTINCT r.id, m.plan_perm
FROM roles r
JOIN role_permissions rp ON rp.role_id = r.id
JOIN (VALUES ('dbt:read', 'dbt:plan:read'),
             ('dbt:develop', 'dbt:plan:write')) AS m(have, plan_perm) ON m.have = rp.permission
WHERE r.scope = 'workspace'
ON CONFLICT DO NOTHING;
INSERT INTO role_permissions (role_id, permission)
SELECT id, p.permission
FROM roles, (VALUES ('dbt:plan:read'), ('dbt:plan:write')) AS p(permission)
WHERE roles.scope = 'workspace' AND roles.name = 'ws_admin'
ON CONFLICT DO NOTHING;
