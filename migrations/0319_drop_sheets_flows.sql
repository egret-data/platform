-- Airflow A1: the hidden Sheets refresh flows are gone (the scheduler is
-- automation.sheet_refreshes). Executions of `egret.sheets` that were never finished would wait
-- for a handler that no longer exists, so they end as KILLED exactly as an engine kill writes
-- them: history appends KILLED, started_at follows the engine's RUNNING rule, ended_at is
-- GREATEST(now(), started_at) and updated_at moves. Finished executions stay as history.

UPDATE workflow.executions e
   SET state = 'KILLED',
       history = e.history || '["KILLED"]'::jsonb,
       started_at = CASE
           WHEN (e.history || '["KILLED"]'::jsonb) ? 'RUNNING' THEN e.started_at
           ELSE NULL
       END,
       ended_at = GREATEST(now(), e.started_at),
       updated_at = now()
 WHERE e.namespace = 'egret.sheets'
   AND NOT workflow.state_is_terminal(e.state);

-- Triggers go through ON DELETE CASCADE; executions keep their rows (flow_id SET NULL).
DELETE FROM workflow.flows WHERE managed_by = 'sheets';

ALTER TABLE workflow.flows DROP CONSTRAINT flows_managed_by_check;
ALTER TABLE workflow.flows
    ADD CONSTRAINT flows_managed_by_check CHECK (managed_by IN ('dbt', 'release'));
