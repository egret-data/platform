-- dbt Studio P4.3 (PR-A/PR-B, contract stage): reviews, the host-login identity map, the
-- per-head file snapshot, merge bookkeeping on change requests, the loaded project policy and
-- the workspace floor. Nothing writes these tables yet; the handlers answer 501 until the logic
-- lands (see `egret-dbt::review_api`).
--
-- Workspace scoping is by project (or by workspace for the identity map and the floor), with the
-- same composite foreign keys as 0267, so a row can never name a change request of another
-- project.

-- One row per review. A review is tied to the commit the reviewer looked at; a push makes it
-- `stale`, it is never deleted.
CREATE TABLE dbt.cr_reviews (
    id               uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id       uuid NOT NULL,
    cr_id            uuid NOT NULL,
    -- NULL for a host login nobody mapped to an egret user.
    reviewer_user_id uuid REFERENCES users(id) ON DELETE SET NULL,
    reviewer_login   text,
    verdict          text NOT NULL CHECK (verdict IN ('approve','request_changes','comment')),
    state            text NOT NULL DEFAULT 'active' CHECK (state IN ('active','stale','dismissed')),
    source           text NOT NULL CHECK (source IN ('egret','github')),
    -- The host's review id; makes webhook and reconcile idempotent.
    host_review_id   text,
    head_sha         text NOT NULL CHECK (head_sha ~ '^[0-9a-f]{40}$'),
    body             text,
    dismissed_by     uuid REFERENCES users(id) ON DELETE SET NULL,
    dismiss_reason   text,
    submitted_at     timestamptz NOT NULL DEFAULT now(),
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now(),
    CHECK (reviewer_user_id IS NOT NULL OR reviewer_login IS NOT NULL),
    FOREIGN KEY (cr_id, project_id) REFERENCES dbt.change_requests (id, project_id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX dbt_cr_reviews_host_review
    ON dbt.cr_reviews (cr_id, host_review_id) WHERE host_review_id IS NOT NULL;
CREATE INDEX dbt_cr_reviews_cr ON dbt.cr_reviews (cr_id, submitted_at DESC, id DESC);

-- A host login confirmed by an admin to be an egret user. Self-declared mappings are not
-- accepted: they would let someone borrow another person's login to pass the "the author does
-- not review their own change" check.
CREATE TABLE dbt.host_identities (
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    host_kind    text NOT NULL CHECK (host_kind IN ('github')),
    login        text NOT NULL,
    user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    confirmed_by uuid REFERENCES users(id) ON DELETE SET NULL,
    confirmed_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX dbt_host_identities_login
    ON dbt.host_identities (workspace_id, host_kind, lower(login));

-- The files of a change request at one head, as the host listed them.
CREATE TABLE dbt.cr_snapshots (
    cr_id          uuid NOT NULL,
    project_id     uuid NOT NULL,
    head_sha       text NOT NULL CHECK (head_sha ~ '^[0-9a-f]{40}$'),
    files          jsonb NOT NULL DEFAULT '[]'::jsonb,
    truncated      boolean NOT NULL DEFAULT false,
    design_records jsonb NOT NULL DEFAULT '[]'::jsonb,
    fetched_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (cr_id, head_sha),
    FOREIGN KEY (cr_id, project_id) REFERENCES dbt.change_requests (id, project_id) ON DELETE CASCADE
);

-- Change class and merge bookkeeping. Open change requests stay valid: `change_class` is NULL
-- until the gate is first read, and `merge_state` starts at 'none'.
ALTER TABLE dbt.change_requests
    ADD COLUMN change_class          text CHECK (change_class IN ('minor','model_extending','unknown')),
    ADD COLUMN class_head_sha        text CHECK (class_head_sha ~ '^[0-9a-f]{40}$'),
    -- A person raised the class; never lowered.
    ADD COLUMN class_override        text CHECK (class_override IN ('model_extending')),
    ADD COLUMN merge_state           text NOT NULL DEFAULT 'none'
                                     CHECK (merge_state IN ('none','merging','unknown','failed','merged')),
    -- Stops two merge clicks at once.
    ADD COLUMN merge_attempt_id      uuid,
    ADD COLUMN merged_by             uuid REFERENCES users(id) ON DELETE SET NULL,
    ADD COLUMN merge_method          text CHECK (merge_method IN ('squash','merge','rebase')),
    ADD COLUMN merge_override_reason text,
    -- The host refused a merge (branch protection); kept until the head changes.
    ADD COLUMN host_block_reason     text,
    ADD COLUMN host_block_head       text CHECK (host_block_head ~ '^[0-9a-f]{40}$');

-- The last valid `egret.yml` read from the project's default branch. An invalid file never
-- replaces it, so the gate cannot get looser through a typo.
CREATE TABLE dbt.project_policy (
    project_id uuid PRIMARY KEY REFERENCES dbt.projects(id) ON DELETE CASCADE,
    source_sha text CHECK (source_sha ~ '^[0-9a-f]{40}$'),
    doc        jsonb NOT NULL DEFAULT '{}'::jsonb,
    errors     jsonb NOT NULL DEFAULT '[]'::jsonb,
    loaded_at  timestamptz NOT NULL DEFAULT now()
);

-- The workspace floor: a project may be stricter, never looser.
CREATE TABLE dbt.workspace_policy_floor (
    workspace_id uuid PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
    doc          jsonb NOT NULL DEFAULT '{}'::jsonb,
    updated_by   uuid REFERENCES users(id) ON DELETE SET NULL,
    updated_at   timestamptz NOT NULL DEFAULT now()
);

-- Permissions. `dbt:review` and `dbt:merge` go to `ws_admin` and `ws_editor`: the author cannot
-- review their own change request and the gate cannot be skipped, so giving an editor the merge
-- button does not open a shortcut. `ws_viewer` gets neither (nor `dbt:cr:read`, which 0267 gave
-- only to `ws_admin` and `ws_editor`). `dbt:gate:override` and `dbt:gate:floor` are platform
-- keys: `platform_admin` needs no row.
INSERT INTO role_permissions (role_id, permission)
SELECT id, p.permission
FROM roles,
     (VALUES ('dbt:review'), ('dbt:merge')) AS p(permission)
WHERE roles.scope = 'workspace' AND roles.name IN ('ws_admin', 'ws_editor')
ON CONFLICT DO NOTHING;
