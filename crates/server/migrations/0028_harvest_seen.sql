-- The last value Harvest gave each followed field of a record, by key (for
-- example a project's `project_type`). The import and the mirror apply a
-- followed field to a record they created only when Harvest's value changes
-- from the one recorded here, so a change made in Horae stays until Harvest
-- changes it (harvest-parity D-022).
ALTER TABLE harvest_import_map ADD COLUMN harvest_seen jsonb NOT NULL DEFAULT '{}';
