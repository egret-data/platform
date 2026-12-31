-- Airflow A2: user-written workflows are removed, with their executions, task runs, logs and
-- file records. The hidden dbt flows (managed_by 'dbt' and 'release', reserved namespaces
-- `egret.dbt` and `egret.dbt.*`) are not touched, running ones included.

-- Flows first: a start in progress holds a key lock on its flow row, so this waits for it and
-- the next statement then sees the execution. Versions, triggers, listeners and backfills
-- cascade; executions keep their row with flow_id NULL.
DELETE FROM workflow.flows WHERE managed_by IS NULL;

-- A deleted dbt job also leaves flow_id NULL, so the reserved namespace decides, not the missing
-- flow. Task runs, logs, files, metrics and child executions cascade.
DELETE FROM workflow.executions e
 WHERE e.flow_id IS NULL
   AND NOT (e.namespace = 'egret.dbt' OR starts_with(e.namespace, 'egret.dbt.'));
