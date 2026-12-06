-- A flow egret itself writes and owns (the schedule of a dbt job, io.egret.dbt.RunJob) is marked
-- here. It is hidden from the flow list, search and export, and the workflow API refuses to change
-- it (409 flow_system_managed): the owner rewrites it from the job.
ALTER TABLE workflow.flows
    ADD COLUMN managed_by text CHECK (managed_by IN ('dbt'));
CREATE INDEX workflow_flows_managed_idx ON workflow.flows (workspace_id, managed_by)
    WHERE managed_by IS NOT NULL;
