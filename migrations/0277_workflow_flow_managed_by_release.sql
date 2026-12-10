-- P4.4 (PR b2b): a pipeline's triggers (schedule, later asset) are hidden flows egret writes from the
-- release an environment pins: `managed_by = 'release'`, namespace `egret.dbt.pipeline`. Same rules
-- as the flow of a dbt job (0260): out of lists, search and export, and the workflow API refuses
-- to change them (409 flow_system_managed).
ALTER TABLE workflow.flows DROP CONSTRAINT flows_managed_by_check;
ALTER TABLE workflow.flows
    ADD CONSTRAINT flows_managed_by_check CHECK (managed_by IN ('dbt', 'release'));
