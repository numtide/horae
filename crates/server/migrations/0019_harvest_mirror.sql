-- The Harvest mirror (spec 027, PR 4): an organization's mirror state, and
-- what Harvest says that the mirror counts but never applies.

-- Assignments get provenance of their own. Horae has no row per assignment,
-- so `horae_id` is the project the assignment belongs to.
ALTER TYPE harvest_entity_type ADD VALUE 'task_assignment';
ALTER TYPE harvest_entity_type ADD VALUE 'user_assignment';

CREATE TABLE harvest_mirrors (
    id uuid PRIMARY KEY,
    org_id uuid NOT NULL UNIQUE REFERENCES organizations (id) ON DELETE CASCADE,
    state text NOT NULL CHECK (state IN ('on', 'paused', 'off')),
    pause_reason text CHECK (pause_reason IN ('administrator', 'connection_refused', 'authority_lost')),
    interval_secs integer NOT NULL DEFAULT 300 CHECK (interval_secs BETWEEN 60 AND 3600),
    -- The administrator whose authority passes run under (FR-017).
    authority_id uuid NOT NULL,
    enabled_at timestamptz NOT NULL,
    last_pass_job_id uuid,
    last_success_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((state = 'paused') = (pause_reason IS NOT NULL)),
    FOREIGN KEY (org_id, authority_id) REFERENCES users (org_id, id)
);

-- Differences the mirror leaves for an administrator to settle in Horae: a
-- project manager designation and a person's email or active flag change
-- what someone may do beyond what Harvest shows (spec 015), and a membership
-- Harvest ended still holds data only Horae has (`member`), so they are
-- recorded here instead of applied. A row goes away when Horae and Harvest
-- agree again.
CREATE TABLE harvest_mirror_differences (
    org_id uuid NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('member', 'manager', 'email', 'active')),
    -- The user assignment for `member` and `manager`, the person otherwise.
    harvest_id bigint NOT NULL,
    user_id uuid NOT NULL,
    project_id uuid,
    harvest_value text NOT NULL,
    horae_value text NOT NULL,
    seen_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, kind, harvest_id),
    CHECK ((kind IN ('member', 'manager')) = (project_id IS NOT NULL)),
    FOREIGN KEY (org_id, user_id) REFERENCES users (org_id, id) ON DELETE CASCADE,
    FOREIGN KEY (project_id, org_id) REFERENCES projects (id, org_id) ON DELETE CASCADE
);
