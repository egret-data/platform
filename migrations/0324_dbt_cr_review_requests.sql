-- Slice A10 (T8c): the people asked to review a pull request. Asking changes nothing in the
-- merge gate; the rows only drive the reviewer list and the Home inbox.
CREATE TABLE dbt.cr_review_requests (
    cr_id        uuid NOT NULL,
    project_id   uuid NOT NULL,
    user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    requested_by uuid REFERENCES users(id) ON DELETE SET NULL,
    requested_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (cr_id, user_id),
    FOREIGN KEY (cr_id, project_id) REFERENCES dbt.change_requests (id, project_id) ON DELETE CASCADE
);
CREATE INDEX cr_review_requests_user_idx ON dbt.cr_review_requests (user_id);
