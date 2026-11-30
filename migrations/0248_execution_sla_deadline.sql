-- MAX_DURATION SLA (package #16): the instant a RUNNING execution's flow-level
-- `MAX_DURATION` expires, `created_at + min(parsed MaxDuration durations)`.
-- NULL for every execution without one (no MaxDuration SLA, a loop iteration,
-- or one that has reached a terminal state). Set at the first RUNNING entry
-- and cleared at the terminal one; the waker scans it by the partial index.
ALTER TABLE workflow.executions ADD COLUMN sla_deadline timestamptz;

CREATE INDEX workflow_executions_sla_deadline
  ON workflow.executions (sla_deadline)
  WHERE sla_deadline IS NOT NULL;
