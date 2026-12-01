-- Shadow operations (spec 027, research R-12): each time entry a mirror pass
-- applies is first replayed through Horae's time operation and rolled back;
-- the outcome waits here for the next parity run, which groups it into the
-- `operations` layer.

CREATE TABLE harvest_operation_replays (
    id uuid PRIMARY KEY,
    org_id uuid NOT NULL REFERENCES organizations (id),
    pass_job_id uuid,
    -- The parity run that took it; none until one does.
    run_id uuid,
    replayed_at timestamptz NOT NULL DEFAULT now(),
    action text NOT NULL CHECK (action IN ('create', 'update', 'delete')),
    outcome text NOT NULL CHECK (outcome IN ('equal', 'different', 'refused', 'skipped')),
    rule text CHECK (rule IN ('owner_refused', 'approval_lock')),
    -- A refusal's kind and message, or why it was skipped.
    code text,
    harvest_id bigint NOT NULL,
    horae_id uuid,
    person_id uuid,
    fields jsonb NOT NULL DEFAULT '[]',
    pattern bytea NOT NULL CHECK (octet_length(pattern) = 32),
    -- The person had never been activated in Horae and was treated as
    -- active inside the replay only.
    treated_as_active boolean NOT NULL DEFAULT false,
    FOREIGN KEY (run_id, org_id) REFERENCES harvest_parity_runs (id, org_id) ON DELETE CASCADE,
    CHECK (rule IS NULL OR outcome = 'refused')
);

CREATE INDEX harvest_operation_replays_run_idx ON harvest_operation_replays (org_id, run_id);
CREATE INDEX harvest_operation_replays_pattern_idx
    ON harvest_operation_replays (org_id, pattern, replayed_at);

ALTER TABLE harvest_parity_findings
    DROP CONSTRAINT harvest_parity_findings_layer_check,
    ADD CONSTRAINT harvest_parity_findings_layer_check
        CHECK (layer IN ('records', 'totals', 'invoices', 'operations')),
    DROP CONSTRAINT harvest_parity_findings_class_check,
    ADD CONSTRAINT harvest_parity_findings_class_check
        CHECK (class IN ('missing_in_horae', 'extra_in_horae', 'different', 'refused', 'known')),
    DROP CONSTRAINT harvest_parity_findings_rule_check,
    ADD CONSTRAINT harvest_parity_findings_rule_check
        CHECK (rule IN ('rounding', 'unsupported', 'not_imported', 'deletion_pending',
                        'in_flight', 'stale', 'owner_refused', 'approval_lock'));

-- When a person was first active. The import creates Harvest's people
-- inactive; a replay treats one who was never activated as active (they will
-- be after the cutover), but skips one an administrator deactivated.
ALTER TABLE users ADD COLUMN activated_at timestamptz;
UPDATE users SET activated_at = created_at WHERE active;

CREATE FUNCTION users_record_activation() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.active AND NEW.activated_at IS NULL THEN
        NEW.activated_at := now();
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER users_record_activation BEFORE INSERT OR UPDATE OF active ON users
    FOR EACH ROW EXECUTE FUNCTION users_record_activation();
