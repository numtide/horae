-- How Harvest bills a Horae project the mirror matched rather than created,
-- when it differs from Horae's billing (`billing`). It names the project,
-- with the Harvest project as `harvest_id`, and no person.
ALTER TABLE harvest_mirror_differences
    ALTER COLUMN user_id DROP NOT NULL,
    DROP CONSTRAINT harvest_mirror_differences_kind_check,
    ADD CONSTRAINT harvest_mirror_differences_kind_check
        CHECK (kind IN ('member', 'manager', 'email', 'active', 'billing')),
    DROP CONSTRAINT harvest_mirror_differences_check,
    ADD CONSTRAINT harvest_mirror_differences_check
        CHECK ((kind IN ('member', 'manager', 'billing')) = (project_id IS NOT NULL)),
    ADD CONSTRAINT harvest_mirror_differences_person_check
        CHECK ((kind = 'billing') = (user_id IS NULL));
