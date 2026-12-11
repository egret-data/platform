-- dbt Studio P4.5: the `dbt_alert` schedule type. It watches a dbt project environment (a failing
-- node, a source past its freshness rule, a failed pipeline, a slow build) and tells the owner's
-- recipients. Same shape as migration 0128's `dataapi_alert`: the new type excludes itself from
-- `schedule_alert_needs_query` and `schedule_report_has_format`, which are both written
-- `type <> 'x' OR (...)`, so only the type vocabulary widens.
ALTER TABLE automation.schedules DROP CONSTRAINT schedule_type_valid;
ALTER TABLE automation.schedules ADD CONSTRAINT schedule_type_valid
  CHECK (type IN ('alert', 'report', 'dataapi_alert', 'dbt_alert'));

-- The condition, exactly as the API's `DbtAlertCondition` (kind, project_id, environment_id, scope,
-- threshold_pct, send_resolved). No foreign key: a project or environment that is deleted later
-- makes the run fail with a plain message, it does not delete the schedule.
ALTER TABLE automation.schedules ADD COLUMN dbt_condition jsonb;

-- A dbt alert needs its condition and measures the number of open incidents against an operator;
-- it has no query, chart or dashboard of its own.
ALTER TABLE automation.schedules ADD CONSTRAINT schedule_dbt_needs_condition
  CHECK (type <> 'dbt_alert' OR (
    dbt_condition IS NOT NULL
    AND jsonb_typeof(dbt_condition) = 'object'
    AND validator_type = 'operator'
    AND database_id IS NULL AND sql IS NULL
    AND chart_id IS NULL AND dashboard_id IS NULL));

-- And the converse: no other type carries a dbt condition.
ALTER TABLE automation.schedules ADD CONSTRAINT schedule_alert_no_dbt_columns
  CHECK (type = 'dbt_alert' OR dbt_condition IS NULL);
