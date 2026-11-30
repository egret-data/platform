-- Workflow metrics (package #15a): what a task measured while it ran.
--
-- One row per metric a task's Outcome carried, written by apply_outcome in the
-- same fenced transaction as the task run's outputs.
--
-- * Composite FK with `workspace_id` on 0138's
--   `workflow_executions_id_workspace_key` (as 0166's execution_files), so a row
--   can never name another workspace's execution; ON DELETE CASCADE because a
--   metric is part of its execution's record.
-- * `task_run_id` carries NO foreign key, for 0159's reasons on
--   `task_logs.task_run_id`.
-- * `namespace` / `flow_key` are denormalised from the flow the execution ran
--   (Kestra's MetricEntry carries them) so a metric reads without a join.
-- * `type` is 'counter' | 'gauge' | 'timer'; a timer's `value` is seconds.
CREATE TABLE workflow.metrics (
  id            uuid             PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id  uuid             NOT NULL,
  execution_id  uuid             NOT NULL,
  task_run_id   uuid             NOT NULL,
  task_id       text             NOT NULL,
  namespace     text             NOT NULL,
  flow_key      text             NOT NULL,
  type          text             NOT NULL CHECK (type IN ('counter', 'gauge', 'timer')),
  name          text             NOT NULL,
  value         double precision NOT NULL,
  tags          jsonb            NOT NULL DEFAULT '{}'::jsonb,
  timestamp     timestamptz      NOT NULL,
  FOREIGN KEY (execution_id, workspace_id)
    REFERENCES workflow.executions (id, workspace_id) ON DELETE CASCADE
);

CREATE INDEX workflow_metrics_ws_execution_idx
  ON workflow.metrics (workspace_id, execution_id);
