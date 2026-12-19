-- A report that targets a dashboard can only be png or pdf.
--
-- A dashboard has no single table, so csv/text has nothing to render: the
-- runner's `build_chart_report` needs `chart_id` and fails every run with
-- "report is missing its chart". 0112 pinned this with the CHECK
-- `schedule_report_format_matches_target`; 0115 dropped that CHECK (a report
-- may now have several targets, and a CHECK cannot look into another table)
-- and its comment wrongly claimed the rule survived. This restores it. (0115 is
-- not edited: an applied migration must stay byte-identical for its checksum.)
--
-- Existing bad rows. Between 0115 and now the API accepted dashboard + csv/text,
-- so such rows can exist and would make the guard unusable (every later UPDATE
-- of them would fail). They already fail on every run, so they are moved to
-- `pdf`, the format that renders a dashboard; nothing is deleted and the
-- schedule keeps its cron, recipients and targets. They are also paused
-- (`active = false`): switching a schedule that failed every run to a working
-- format would otherwise make it start mailing PDFs to its recipients without
-- anyone asking for that. Re-enable each one by hand after checking the format.
UPDATE automation.schedules s
   SET report_format = 'pdf', active = false, updated_at = now()
 WHERE s.type = 'report'
   AND s.report_format IN ('csv', 'text')
   AND (s.dashboard_id IS NOT NULL
        OR EXISTS (SELECT 1 FROM automation.schedule_targets t
                    WHERE t.schedule_id = s.id AND t.kind = 'dashboard'));

-- The rule spans `schedules` and `schedule_targets`, so it is a constraint
-- trigger on both. DEFERRABLE INITIALLY DEFERRED: an update writes the
-- schedule row first and replaces its targets after, so the rule is judged on
-- the final state at commit, not on a half-written one.
CREATE OR REPLACE FUNCTION automation.check_report_format_matches_targets()
RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  sid uuid;
BEGIN
  IF TG_TABLE_NAME = 'schedules' THEN
    sid := NEW.id;
  ELSE
    sid := NEW.schedule_id;
  END IF;

  IF EXISTS (
    SELECT 1 FROM automation.schedules s
     WHERE s.id = sid
       AND s.type = 'report'
       AND s.report_format IN ('csv', 'text')
       AND (s.dashboard_id IS NOT NULL
            OR EXISTS (SELECT 1 FROM automation.schedule_targets t
                        WHERE t.schedule_id = s.id AND t.kind = 'dashboard'))
  ) THEN
    RAISE EXCEPTION 'schedule_report_format_matches_target: a report with a dashboard target must be png or pdf'
      USING ERRCODE = 'check_violation',
            CONSTRAINT = 'schedule_report_format_matches_target';
  END IF;
  RETURN NULL;
END;
$$;

DROP TRIGGER IF EXISTS schedule_report_format_matches_target ON automation.schedules;
CREATE CONSTRAINT TRIGGER schedule_report_format_matches_target
  AFTER INSERT OR UPDATE OF type, report_format, dashboard_id ON automation.schedules
  DEFERRABLE INITIALLY DEFERRED
  FOR EACH ROW EXECUTE FUNCTION automation.check_report_format_matches_targets();

DROP TRIGGER IF EXISTS schedule_target_format_matches_target ON automation.schedule_targets;
CREATE CONSTRAINT TRIGGER schedule_target_format_matches_target
  AFTER INSERT OR UPDATE OF kind, schedule_id ON automation.schedule_targets
  DEFERRABLE INITIALLY DEFERRED
  FOR EACH ROW EXECUTE FUNCTION automation.check_report_format_matches_targets();
