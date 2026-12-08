-- Who Horae acts as in Harvest, as Harvest last said: read when connecting and
-- when an administrator checks the connection. Unknown until then.
ALTER TABLE harvest_credentials
    ADD COLUMN harvest_user TEXT,
    ADD COLUMN harvest_role TEXT CHECK (harvest_role IN ('administrator', 'manager', 'member')),
    ADD COLUMN harvest_company TEXT,
    -- When someone last connected, and when Harvest last said who they are: a
    -- run Harvest refused before then no longer asks to reconnect.
    ADD COLUMN connected_at TIMESTAMPTZ,
    ADD COLUMN checked_at TIMESTAMPTZ;
