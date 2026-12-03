-- For a differing aggregate: what Horae should hold from Harvest's entries,
-- the rounding rule's inputs. Outside the fingerprint, like the field values.
ALTER TABLE harvest_parity_findings
    ADD COLUMN bound jsonb,
    -- Horae records without Harvest provenance, counted per entity.
    DROP CONSTRAINT harvest_parity_findings_rule_check,
    ADD CONSTRAINT harvest_parity_findings_rule_check
        CHECK (rule IN ('rounding', 'unsupported', 'not_imported', 'deletion_pending',
                        'in_flight', 'stale', 'approval_lock', 'created_in_horae'));
