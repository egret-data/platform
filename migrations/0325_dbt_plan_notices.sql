-- Slice A10 (T6): mentions of people in issues, issue comments and pull request comments, and
-- the notices (Home inbox and mail) for a mention, an assignment and a review request.
--
-- Spec: docs/en/specs/2026-12-25-airflow-a10-planning-design.md.

-- One notice for one person about one text (or, without a text, one issue or pull request).
CREATE TABLE dbt.plan_notices (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id    uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    user_id         uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    actor_id        uuid REFERENCES users(id) ON DELETE SET NULL,
    reason          text NOT NULL CHECK (reason IN ('mentioned','assigned','review_requested')),
    issue_id        uuid,
    cr_id           uuid,
    project_id      uuid,
    -- The comment, else the issue or pull request.
    source_id       uuid NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    read_at         timestamptz,
    mail_state      text NOT NULL DEFAULT 'due'
                    CHECK (mail_state IN ('due','sent','skipped','failed')),
    mail_tries      integer NOT NULL DEFAULT 0,
    -- Set after a failed send: the mail is not due before this.
    mail_retry_at   timestamptz,
    -- The mailer that is sending this notice now. No lock is held while it sends.
    mail_claim      uuid,
    mail_claimed_at timestamptz,
    UNIQUE (user_id, reason, source_id),
    CHECK ((issue_id IS NULL) <> (cr_id IS NULL)),
    CHECK ((cr_id IS NULL) = (project_id IS NULL)),
    CHECK ((mail_claim IS NULL) = (mail_claimed_at IS NULL)),
    FOREIGN KEY (issue_id, workspace_id)
        REFERENCES dbt.plan_issues (id, workspace_id) ON DELETE CASCADE,
    FOREIGN KEY (project_id, workspace_id)
        REFERENCES dbt.projects (id, workspace_id) ON DELETE CASCADE,
    FOREIGN KEY (cr_id, project_id)
        REFERENCES dbt.change_requests (id, project_id) ON DELETE CASCADE
);
CREATE INDEX dbt_plan_notices_unread
    ON dbt.plan_notices (user_id, workspace_id) WHERE read_at IS NULL;
CREATE INDEX dbt_plan_notices_due
    ON dbt.plan_notices (created_at) WHERE mail_state = 'due';
CREATE INDEX dbt_plan_notices_issue ON dbt.plan_notices (issue_id);
CREATE INDEX dbt_plan_notices_cr ON dbt.plan_notices (cr_id);
CREATE INDEX dbt_plan_notices_source ON dbt.plan_notices (source_id);
CREATE INDEX dbt_plan_notices_created ON dbt.plan_notices (created_at);

-- Who was ever told of a mention in a text, so that removing and adding it again tells nobody
-- twice. Kept for as long as the issue or pull request.
CREATE TABLE dbt.plan_mentioned (
    user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    source_id    uuid NOT NULL,
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    issue_id     uuid,
    cr_id        uuid,
    project_id   uuid,
    PRIMARY KEY (user_id, source_id),
    CHECK ((issue_id IS NULL) <> (cr_id IS NULL)),
    CHECK ((cr_id IS NULL) = (project_id IS NULL)),
    FOREIGN KEY (issue_id, workspace_id)
        REFERENCES dbt.plan_issues (id, workspace_id) ON DELETE CASCADE,
    FOREIGN KEY (project_id, workspace_id)
        REFERENCES dbt.projects (id, workspace_id) ON DELETE CASCADE,
    FOREIGN KEY (cr_id, project_id)
        REFERENCES dbt.change_requests (id, project_id) ON DELETE CASCADE
);
CREATE INDEX dbt_plan_mentioned_issue ON dbt.plan_mentioned (issue_id);
CREATE INDEX dbt_plan_mentioned_cr ON dbt.plan_mentioned (cr_id);

-- Mails sent, for at most one per person and issue or pull request in ten minutes. It outlives
-- the notice; rows are pruned after a day.
CREATE TABLE dbt.plan_notice_mails (
    target_id uuid NOT NULL,
    user_id   uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    sent_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX dbt_plan_notice_mails_target
    ON dbt.plan_notice_mails (user_id, target_id, sent_at);
CREATE INDEX dbt_plan_notice_mails_sent ON dbt.plan_notice_mails (sent_at);
