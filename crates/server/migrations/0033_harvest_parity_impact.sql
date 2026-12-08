-- What the parity page shows besides the counts (contracts/parity.md).
ALTER TABLE harvest_parity_runs
    -- Whether the run compared every month or the nightly selection.
    ADD COLUMN months_mode text NOT NULL DEFAULT 'nightly'
        CHECK (months_mode IN ('nightly', 'all')),
    -- Progress: Harvest's reports read so far, of how many once known.
    ADD COLUMN reports_read integer NOT NULL DEFAULT 0 CHECK (reports_read >= 0),
    ADD COLUMN reports_total integer CHECK (reports_total >= 0);

ALTER TABLE harvest_parity_findings
    -- With the layer, entity and class, what groups findings: the field that
    -- names a difference, a replay's action, or nothing.
    ADD COLUMN cause text NOT NULL DEFAULT '',
    -- How far apart the two sides are, in minutes and in hundredths of
    -- `currency`; a missing or extra record counts whole.
    ADD COLUMN minutes_off bigint NOT NULL DEFAULT 0 CHECK (minutes_off >= 0),
    ADD COLUMN cents_off bigint NOT NULL DEFAULT 0 CHECK (cents_off >= 0),
    ADD COLUMN currency text NOT NULL DEFAULT '',
    -- The names of a record Horae does not have.
    ADD COLUMN subject jsonb;

-- Stored findings group from now on; their hours and amounts come with the
-- next run.
UPDATE harvest_parity_findings
   SET cause = CASE WHEN layer = 'operations' THEN COALESCE(aggregate_key->>'action', '')
                    ELSE COALESCE(fields->0->>'field', '') END
 WHERE class <> 'known'
   AND (layer = 'operations' OR class = 'different')
   AND (layer <> 'totals' OR entity = 'uninvoiced');
