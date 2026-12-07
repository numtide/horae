-- A correction's notes need not match its original's: identical notes only
-- pick the original among several that agree on everything else. A later
-- original can change that pick, so each netted correction keeps its notes,
-- and its own person, project, task and date: when Harvest moves its original
-- to another day or key, the correction stays behind and is matched again
-- among the entries of its own.
--
-- Corrections netted before this migration were matched on the original's
-- key and identical notes, so their original's entry gives all five (as it
-- reads now: an original Harvest changed since may give its new ones).
ALTER TABLE harvest_import_map
  ADD COLUMN correction_notes text,
  ADD COLUMN correction_user_id uuid,
  ADD COLUMN correction_project_id uuid,
  ADD COLUMN correction_task_id uuid,
  ADD COLUMN correction_spent_date date,
  ADD CONSTRAINT harvest_import_map_correction_terms CHECK (
    correction_minutes IS NOT NULL
    OR (correction_notes IS NULL AND correction_user_id IS NULL
        AND correction_project_id IS NULL AND correction_task_id IS NULL
        AND correction_spent_date IS NULL));

UPDATE harvest_import_map AS c
   SET correction_notes = te.notes,
       correction_user_id = te.user_id,
       correction_project_id = te.project_id,
       correction_task_id = te.task_id,
       correction_spent_date = te.spent_date
  FROM time_entries AS te
 WHERE c.correction_minutes IS NOT NULL AND te.id = c.horae_id;
