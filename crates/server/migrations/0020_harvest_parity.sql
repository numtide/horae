-- Harvest parity runs and their findings (spec 027, contracts/parity.md).
-- A run compares Horae with Harvest in three layers; equal pairs are only
-- counted, every other result is a finding.

CREATE TABLE harvest_parity_runs (
    id uuid PRIMARY KEY,
    org_id uuid NOT NULL REFERENCES organizations (id),
    job_id uuid NOT NULL,
    started_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    -- What Horae's data stands for: the last import's capture start with the
    -- mirror off. Harvest records changed after it are in flight.
    snapshot_at timestamptz,
    -- The import job the snapshot came from, and the stored watermarks.
    import_job_id uuid,
    watermarks jsonb NOT NULL DEFAULT '{}',
    -- First days of the months layer 2 compared, and of the weeks of 2b.
    months date[] NOT NULL DEFAULT '{}',
    weeks date[] NOT NULL DEFAULT '{}',
    harvest_rounding text NOT NULL DEFAULT 'unknown',
    horae_rounding text NOT NULL DEFAULT 'off',
    counts jsonb NOT NULL DEFAULT '{}',
    -- Per entity and field the importer does not carry: how many records
    -- differ and whether the field can change an amount.
    not_imported jsonb NOT NULL DEFAULT '[]',
    -- Expense amounts left out of the uninvoiced comparison, per window and
    -- currency.
    expenses_excluded jsonb NOT NULL DEFAULT '[]',
    unexplained integer NOT NULL DEFAULT 0 CHECK (unexplained >= 0),
    pending integer NOT NULL DEFAULT 0 CHECK (pending >= 0),
    status text NOT NULL DEFAULT 'running'
        CHECK (status IN ('running', 'succeeded', 'partial', 'failed')),
    error text,
    UNIQUE (id, org_id)
);

CREATE INDEX harvest_parity_runs_org_started_idx
    ON harvest_parity_runs (org_id, started_at DESC, id DESC);

CREATE TABLE harvest_parity_findings (
    id uuid PRIMARY KEY,
    org_id uuid NOT NULL,
    run_id uuid NOT NULL,
    layer text NOT NULL CHECK (layer IN ('records', 'totals', 'invoices')),
    entity text NOT NULL CHECK (char_length(entity) BETWEEN 1 AND 64),
    harvest_id bigint,
    horae_id uuid,
    aggregate_key jsonb,
    class text NOT NULL
        CHECK (class IN ('missing_in_horae', 'extra_in_horae', 'different', 'known')),
    rule text CHECK (rule IN ('rounding', 'unsupported', 'not_imported',
                              'deletion_pending', 'in_flight', 'stale', 'created_in_horae')),
    fields jsonb NOT NULL DEFAULT '[]',
    -- For a differing aggregate: what Horae should hold from Harvest's
    -- entries, the rounding rule's inputs. Outside the fingerprint, like the
    -- field values.
    bound jsonb,
    fingerprint bytea NOT NULL CHECK (octet_length(fingerprint) = 32),
    confirmed boolean NOT NULL DEFAULT false,
    first_seen_run_id uuid NOT NULL,
    FOREIGN KEY (run_id, org_id) REFERENCES harvest_parity_runs (id, org_id) ON DELETE CASCADE,
    CONSTRAINT harvest_parity_findings_rule_with_known CHECK ((class = 'known') = (rule IS NOT NULL)),
    CONSTRAINT harvest_parity_findings_different_has_fields CHECK (
        class <> 'different' OR jsonb_array_length(fields) > 0)
);

CREATE INDEX harvest_parity_findings_run_idx
    ON harvest_parity_findings (run_id, layer, entity, id);
CREATE INDEX harvest_parity_findings_fingerprint_idx
    ON harvest_parity_findings (run_id, fingerprint);
