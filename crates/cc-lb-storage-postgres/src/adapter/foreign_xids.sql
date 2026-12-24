-- Joining the running list is required: it proves the transaction still held its
-- backend slot when both columns were read.
SELECT COALESCE(array_agg(s.x::text), '{}')
FROM pg_snapshot_xip(pg_current_snapshot()) AS s(x)
JOIN (
    SELECT backend_xid AS xid, datid FROM pg_stat_activity
    UNION ALL
    SELECT p.transaction, d.oid
    FROM pg_prepared_xacts AS p JOIN pg_database AS d ON d.datname = p.database
) AS t ON t.xid = s.x::xid
WHERE t.datid <> (SELECT oid FROM pg_database WHERE datname = current_database())
