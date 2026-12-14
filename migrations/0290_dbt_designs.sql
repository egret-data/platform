-- dbt Studio PR 22 (G17): designs. A design is a numbered, reviewed document (the plan for a
-- pipeline) that lives in the database; `docs/designs/<name>.md` is only its export path.
-- Every table carries `project_id` and uses the composite-FK style of `dbt.change_requests`.

CREATE TABLE dbt.designs (
    id                 uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id         uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    -- Slug, unique per project; the API refuses the reserved name `new`.
    name               text NOT NULL CHECK (name ~ '^[a-z0-9][a-z0-9_-]{0,62}$' AND name <> 'new'),
    title              text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 200),
    state              text NOT NULL DEFAULT 'draft'
                       CHECK (state IN ('draft','in_review','approved','rejected')),
    -- Workspace members; an array cannot carry a foreign key, so a deleted user stays here and
    -- is left out of the answers.
    owners             uuid[] NOT NULL DEFAULT '{}' CHECK (cardinality(owners) <= 10),
    deadline           date,
    -- Pipeline names, free text (not validated against the repository).
    pipelines          text[] NOT NULL DEFAULT '{}' CHECK (cardinality(pipelines) <= 50),
    current_revision   int NOT NULL DEFAULT 1,
    submitted_revision int,
    approved_revision  int,
    submitted_by       uuid REFERENCES users(id) ON DELETE SET NULL,
    approved_by        uuid REFERENCES users(id) ON DELETE SET NULL,
    approved_at        timestamptz,
    rejected_reason    text,
    rejected_by        uuid REFERENCES users(id) ON DELETE SET NULL,
    rejected_at        timestamptz,
    -- NULL once the user is deleted.
    created_by         uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at         timestamptz NOT NULL DEFAULT now(),
    updated_at         timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, name),
    UNIQUE (id, project_id)
);
CREATE INDEX dbt_designs_project_updated ON dbt.designs (project_id, updated_at DESC, id DESC);

CREATE TABLE dbt.design_revisions (
    design_id   uuid NOT NULL REFERENCES dbt.designs(id) ON DELETE CASCADE,
    rev         int NOT NULL,
    body_md     text NOT NULL CHECK (octet_length(body_md) <= 262144),
    -- sha256 (hex) of `body_md` after `\r\n` became `\n`.
    content_sha text NOT NULL,
    author      uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (design_id, rev)
);

-- Comments and events share one table: `kind = 'event'` rows are the history.
CREATE TABLE dbt.design_comments (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    design_id   uuid NOT NULL REFERENCES dbt.designs(id) ON DELETE CASCADE,
    kind        text NOT NULL CHECK (kind IN ('comment','event')),
    author      uuid REFERENCES users(id) ON DELETE SET NULL,
    event       text CHECK (event IN ('created','edited','submitted','withdrawn','approved',
                                      'rejected','reopened','linked_cr','unlinked_cr')),
    body_md     text CHECK (char_length(body_md) <= 10000),
    revision    int,
    content_sha text,
    data        jsonb,
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((kind = 'event') = (event IS NOT NULL))
);
CREATE INDEX dbt_design_comments_design ON dbt.design_comments (design_id, created_at, id);

-- A change request links at most one design, in its own project. RESTRICT: a linked design
-- cannot be deleted (the API answers `design_in_use` first).
ALTER TABLE dbt.change_requests ADD COLUMN design_id uuid;
ALTER TABLE dbt.change_requests
    ADD CONSTRAINT dbt_change_requests_design
    FOREIGN KEY (design_id, project_id) REFERENCES dbt.designs (id, project_id) ON DELETE RESTRICT;
CREATE INDEX dbt_change_requests_design ON dbt.change_requests (design_id) WHERE design_id IS NOT NULL;

-- Permissions (declared in `egret-core::rbac`); each also needs `dbt:read`. Who gets what follows
-- what a role already does in dbt Studio: reading goes with `dbt:read`, writing with `dbt:develop`
-- and approving with `dbt:review` (the people who approve change requests). The author and the
-- submitter of a design can never approve it (`design_self_approval`).
INSERT INTO role_permissions (role_id, permission)
SELECT DISTINCT r.id, m.design_perm
FROM roles r
JOIN role_permissions rp ON rp.role_id = r.id
JOIN (VALUES ('dbt:read', 'dbt:design:read'),
             ('dbt:develop', 'dbt:design:write'),
             ('dbt:review', 'dbt:design:approve')) AS m(have, design_perm) ON m.have = rp.permission
WHERE r.scope = 'workspace'
ON CONFLICT DO NOTHING;
INSERT INTO role_permissions (role_id, permission)
SELECT id, p.permission
FROM roles, (VALUES ('dbt:design:read'), ('dbt:design:write'), ('dbt:design:approve')) AS p(permission)
WHERE roles.scope = 'workspace' AND roles.name = 'ws_admin'
ON CONFLICT DO NOTHING;
