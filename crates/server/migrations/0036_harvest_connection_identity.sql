-- Who Horae acts as in Harvest, as Harvest last said: read when connecting and
-- when an administrator checks the connection. Unknown until then.
ALTER TABLE harvest_credentials
    ADD COLUMN harvest_user TEXT,
    ADD COLUMN harvest_role TEXT CHECK (harvest_role IN ('administrator', 'manager', 'member')),
    ADD COLUMN harvest_company TEXT;
