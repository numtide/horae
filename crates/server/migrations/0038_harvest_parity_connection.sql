-- The connection a parity run read Harvest with: anyone but an administrator
-- sees part of the account, so only an administrator's run lets the mirror be
-- turned on. Unknown for earlier runs, which don't.
ALTER TABLE harvest_parity_runs
    ADD COLUMN harvest_account_id TEXT,
    ADD COLUMN harvest_role TEXT CHECK (harvest_role IN ('administrator', 'manager', 'member'));
