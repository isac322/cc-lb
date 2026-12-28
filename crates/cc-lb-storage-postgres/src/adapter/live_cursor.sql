SELECT newest.seq,
       CASE WHEN newest.seq > $1 THEN ARRAY(
           SELECT virtualtransaction FROM pg_locks
           WHERE locktype = 'relation' AND mode = 'RowExclusiveLock' AND granted
             -- Databases cloned from one template share relation OIDs.
             AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
             AND relation = 'request_events_v1'::regclass
       ) END AS writers
FROM (
    SELECT COALESCE((SELECT seq FROM request_events_v1 ORDER BY seq DESC LIMIT 1), 0) AS seq
) AS newest
