(SELECT CASE
    WHEN pg_snapshot_xmin(pg_current_snapshot())::text = ANY (f.ids) AND NOT pg_is_in_recovery()
    THEN COALESCE(
        (SELECT x FROM pg_snapshot_xip(pg_current_snapshot()) AS x
         WHERE x::text <> ALL (f.ids) ORDER BY x LIMIT 1),
        pg_snapshot_xmax(pg_current_snapshot()))
    ELSE pg_snapshot_xmin(pg_current_snapshot())
END FROM (SELECT $1::text[] AS ids) AS f)
