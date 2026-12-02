-- The last `is_active` Harvest gave a person: the import and the mirror apply
-- Harvest's value to a person they created only when it changes, so an
-- archive or activation done in Horae stays until Harvest changes. NULL until
-- a run first reads the person.
ALTER TABLE harvest_import_map ADD COLUMN harvest_active boolean;
