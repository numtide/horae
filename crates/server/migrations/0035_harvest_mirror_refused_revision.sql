-- The connection Harvest refused, as `connection_revision` counts them: the
-- mirror may resume once someone has connected again. Timestamps could not
-- tell that from a renewed token or a changed interval.
ALTER TABLE harvest_mirrors ADD COLUMN refused_revision bigint;

-- A mirror already refused, and not reconnected since, still waits for it.
UPDATE harvest_mirrors m
   SET refused_revision = COALESCE((SELECT g.connection_revision
                                      FROM harvest_connection_generations g
                                     WHERE g.org_id = m.org_id), 0)
 WHERE m.pause_reason = 'connection_refused'
   AND NOT EXISTS (SELECT 1 FROM harvest_credentials c
                    WHERE c.org_id = m.org_id AND c.updated_at > m.updated_at);
