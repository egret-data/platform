-- Airflow A2: user-written workflows are removed, with their executions, task runs, logs and
-- file records. The hidden dbt flows (managed_by 'dbt' and 'release', reserved namespaces
-- `egret.dbt` and `egret.dbt.*`) are not touched, running ones included.

-- A server of the old version may still fire and settle runs. Its transactions take these tables
-- in more than one order (a settle: executions, then the outbox; a flow trigger: the outbox, then
-- executions), so no order of ours is free of deadlocks. Hence all of them or none: a try that
-- waits longer than 500 ms for one table gives every lock back and starts again. 500 ms is below
-- the server's deadlock_timeout. Readers are not blocked. Held until the migration commits.
DO $$
DECLARE
  tries int := 0;
BEGIN
  PERFORM set_config('lock_timeout', '500ms', true);
  LOOP
    BEGIN
      LOCK TABLE workflow.flows, workflow.triggers, workflow.executions, workflow.task_runs,
                 workflow.flow_trigger_events IN EXCLUSIVE MODE;
      EXIT;
    EXCEPTION WHEN lock_not_available THEN
      tries := tries + 1;
      IF tries >= 120 THEN
        RAISE EXCEPTION 'workflow tables are busy: stop the old egret servers, then start this version again';
      END IF;
      PERFORM pg_sleep(0.05);
    END;
  END LOOP;
  PERFORM set_config('lock_timeout', '0', true);
END $$;

-- The outbox has a foreign key to executions and had no index on it, so every execution deleted
-- below would scan the whole outbox. The index stays: it serves that key afterwards too.
CREATE INDEX workflow_flow_trigger_events_source_execution
  ON workflow.flow_trigger_events (source_execution_id);

-- Flows first. No start is in progress under the locks above. Versions, triggers, listeners and
-- backfills cascade; executions keep their row with flow_id NULL.
DELETE FROM workflow.flows WHERE managed_by IS NULL;

-- A deleted dbt job also leaves flow_id NULL, so the reserved namespace decides, not the missing
-- flow. Task runs, logs, files, metrics and child executions cascade.
DELETE FROM workflow.executions e
 WHERE e.flow_id IS NULL
   AND NOT (e.namespace = 'egret.dbt' OR starts_with(e.namespace, 'egret.dbt.'));
