-- dbt Studio P4.1 review: the deployment timeline names who cancelled a deployment and when a
-- newer one took over. (A rejection is already in `dbt.deployment_approvals`.)
ALTER TABLE dbt.deployments
    ADD COLUMN cancelled_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    ADD COLUMN cancel_reason text,
    ADD COLUMN superseded_at timestamptz;
