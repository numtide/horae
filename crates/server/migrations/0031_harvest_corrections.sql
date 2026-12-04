-- A Harvest entry of negative hours corrects an earlier one (same person,
-- project, task, date, notes and billable flag) that could not be edited. The
-- import nets it into that entry's Horae row and maps the correction to the
-- same row, with its own minutes here, so a later change to either entry
-- recomputes the net. NULL marks every other mapping.
--
-- A correction nets only into an original Harvest bills the same way and at
-- the same rate, so each imported time entry keeps Harvest's billable flag,
-- billing state and billable rate as the import last read them. NULL where
-- unknown: other entities, and entries imported before this migration.
ALTER TABLE harvest_import_map
  ADD COLUMN correction_minutes integer,
  ADD COLUMN harvest_billable boolean,
  ADD COLUMN harvest_invoiced boolean,
  ADD COLUMN harvest_rate_cents bigint,
  ADD CONSTRAINT harvest_import_map_correction_minutes CHECK (
    correction_minutes IS NULL
    OR (correction_minutes <= 0 AND harvest_entity_type = 'time_entry'));
