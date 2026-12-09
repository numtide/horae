-- When Harvest last refused the connection outside an import, whose job says
-- so itself. The mirror cannot be turned on over a refused connection.
ALTER TABLE harvest_credentials ADD COLUMN refused_at TIMESTAMPTZ;
