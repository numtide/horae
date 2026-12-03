-- A Harvest entry of negative hours corrects an earlier one (same person,
-- project, task, date and notes) that could not be edited. The import nets it
-- into that entry's Horae row and maps the correction to the same row, with
-- its own minutes here, so a later change to either entry recomputes the net.
-- NULL marks every other mapping.
ALTER TABLE harvest_import_map
  ADD COLUMN correction_minutes integer,
  ADD CONSTRAINT harvest_import_map_correction_minutes CHECK (
    correction_minutes IS NULL
    OR (correction_minutes <= 0 AND harvest_entity_type = 'time_entry'));
