-- A correction's notes need not match its original's: identical notes only
-- pick the original among several that agree on everything else. A later
-- original can change that pick, so each netted correction keeps its notes.
-- Corrections netted before this migration were matched on identical notes,
-- so their original's notes are theirs.
ALTER TABLE harvest_import_map
  ADD COLUMN correction_notes text,
  ADD CONSTRAINT harvest_import_map_correction_notes CHECK (
    correction_notes IS NULL OR correction_minutes IS NOT NULL);

UPDATE harvest_import_map AS c
   SET correction_notes = te.notes
  FROM time_entries AS te
 WHERE c.correction_minutes IS NOT NULL AND te.id = c.horae_id;
