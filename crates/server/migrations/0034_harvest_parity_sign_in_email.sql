-- A person's email differs because Horae keeps its own for signing in (D-028).
ALTER TABLE harvest_parity_findings
    DROP CONSTRAINT harvest_parity_findings_rule_check,
    ADD CONSTRAINT harvest_parity_findings_rule_check
        CHECK (rule IN ('rounding', 'unsupported', 'not_imported', 'deletion_pending',
                        'in_flight', 'stale', 'approval_lock', 'created_in_horae',
                        'sign_in_email'));
