-- When a client or project was archived. A monthly fee schedule ends on the
-- earlier of the project's and its client's archive dates, as it would on
-- `ends_on`. Every writer of `active` (the screens, /api/v1, the Harvest
-- importer and mirror) goes through this trigger, so none of them has to
-- stamp it. Restoring clears it, and the schedule runs as if never archived.

ALTER TABLE clients ADD COLUMN archived_at timestamptz;
ALTER TABLE projects ADD COLUMN archived_at timestamptz;

-- The archive moment was never recorded; the last write is the closest known.
-- The backfill is not an edit, so it leaves updated_at and edit_revision alone.
ALTER TABLE clients DISABLE TRIGGER clients_set_updated_at;
ALTER TABLE projects DISABLE TRIGGER projects_set_updated_at;
ALTER TABLE projects DISABLE TRIGGER projects_edit_revision;
UPDATE clients SET archived_at = updated_at WHERE NOT active;
UPDATE projects SET archived_at = updated_at WHERE NOT active;
ALTER TABLE clients ENABLE TRIGGER clients_set_updated_at;
ALTER TABLE projects ENABLE TRIGGER projects_set_updated_at;
ALTER TABLE projects ENABLE TRIGGER projects_edit_revision;

CREATE FUNCTION set_archived_at() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  IF NEW.active THEN
    NEW.archived_at = NULL;
  ELSIF TG_OP = 'INSERT' OR OLD.active THEN
    NEW.archived_at = COALESCE(NEW.archived_at, now());
  END IF;
  RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION set_archived_at() FROM PUBLIC;

CREATE TRIGGER clients_set_archived_at BEFORE INSERT OR UPDATE OF active ON clients
    FOR EACH ROW EXECUTE FUNCTION set_archived_at();
CREATE TRIGGER projects_set_archived_at BEFORE INSERT OR UPDATE OF active ON projects
    FOR EACH ROW EXECUTE FUNCTION set_archived_at();
