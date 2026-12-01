-- The number of a job's latest attempt, across manual retries (which reset
-- `attempts`). A claim numbers its new attempt from this column of the row it
-- locked, not from `max(attempt)` in its statement snapshot, which can miss an
-- attempt committed between the snapshot and the lock.
ALTER TABLE horae_jobs ADD COLUMN last_attempt integer NOT NULL DEFAULT 0;

UPDATE horae_jobs j
   SET last_attempt = a.attempt
  FROM (SELECT job_id, max(attempt) AS attempt FROM horae_job_attempts GROUP BY job_id) a
 WHERE a.job_id = j.id;
