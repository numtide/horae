-- Harvest's project manager flag of each user assignment on a project and a
-- person the import or the mirror created (decided 2026-12-03). `manager`
-- is the last flag a run read (active and `is_project_manager`); `applied`
-- turns false when it changes, until the run applies the change under the
-- access gate. `designation_id` is the designation the flag made, while it
-- stands; a designation an administrator made is never recorded here.
CREATE TABLE harvest_project_managers (
    org_id uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    harvest_assignment_id bigint NOT NULL,
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    manager boolean NOT NULL,
    applied boolean NOT NULL DEFAULT false,
    designation_id uuid,
    PRIMARY KEY (org_id, harvest_assignment_id)
);

CREATE INDEX harvest_project_managers_pending
    ON harvest_project_managers (org_id) WHERE NOT applied;

-- The grants a Harvest project manager flag added to a person: managed
-- project read and write and managed time read and approve, the ones the
-- person lacked. They are removed when the person manages no project any
-- more or is no longer active. An administrator's save of the
-- person's permissions deletes the row: the grants are then theirs.
CREATE TABLE harvest_permission_grants (
    org_id uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    grants text[] NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    PRIMARY KEY (org_id, user_id)
);
