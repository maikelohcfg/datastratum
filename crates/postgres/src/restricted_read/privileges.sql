-- Observe the authenticated login and what it could change outside a
-- read-only transaction. Lists are bounded samples for the operator's review.
WITH me AS (
  SELECT r.oid, r.rolname, r.rolsuper, r.rolcreaterole, r.rolcreatedb, r.rolreplication, r.rolbypassrls
  FROM pg_catalog.pg_roles r WHERE r.rolname = current_user
), assumable AS (
  SELECT r.rolname, r.rolsuper
  FROM pg_catalog.pg_roles r
  WHERE r.rolname <> session_user
    AND pg_catalog.pg_has_role(session_user, r.oid, 'MEMBER')
), writes AS (
  SELECT 1 AS o, 'SUPERUSER' AS label FROM me WHERE rolsuper
  UNION ALL SELECT 2, 'CREATEROLE' FROM me WHERE rolcreaterole
  UNION ALL SELECT 3, 'CREATEDB' FROM me WHERE rolcreatedb
  UNION ALL SELECT 4, 'REPLICATION' FROM me WHERE rolreplication
  UNION ALL SELECT 5, 'CREATE on database ' || pg_catalog.quote_ident(pg_catalog.current_database())
    WHERE pg_catalog.has_database_privilege(pg_catalog.current_database(), 'CREATE')
  UNION ALL (
    SELECT 6, 'CREATE on schema ' || pg_catalog.quote_ident(n.nspname)
    FROM pg_catalog.pg_namespace n
    WHERE n.nspname NOT LIKE 'pg\_%' AND n.nspname <> 'information_schema'
      AND pg_catalog.has_schema_privilege(n.oid, 'CREATE')
    ORDER BY 2 LIMIT 4)
  UNION ALL (
    SELECT 7, CASE WHEN pg_catalog.pg_has_role(c.relowner, 'USAGE') THEN 'owns ' ELSE 'can modify ' END
             || pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname)
    FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f')
      AND n.nspname NOT LIKE 'pg\_%' AND n.nspname <> 'information_schema'
      AND (pg_catalog.pg_has_role(c.relowner, 'USAGE')
           OR pg_catalog.has_table_privilege(c.oid, 'DELETE,TRUNCATE,TRIGGER')
           OR pg_catalog.has_any_column_privilege(c.oid, 'INSERT,UPDATE'))
    ORDER BY 2 LIMIT 6)
)
SELECT current_user::text,
       session_user::text,
       pg_catalog.current_setting('server_version'),
       pg_catalog.current_database()::text,
       -- Server file and program access bypasses every database permission and a
       -- read-only transaction (COPY ... TO PROGRAM, COPY ... TO a file,
       -- pg_read_file), so PostgreSQL documents these roles as superuser-equivalent.
       COALESCE((SELECT rolsuper FROM me), false)
         OR EXISTS (SELECT 1 FROM assumable WHERE rolsuper
                      OR rolname IN ('pg_execute_server_program', 'pg_write_server_files', 'pg_read_server_files')),
       COALESCE((SELECT pg_catalog.array_agg(rolname::text ORDER BY rolname) FROM (SELECT rolname FROM assumable ORDER BY rolname LIMIT 8) a), '{}'),
       COALESCE((SELECT pg_catalog.array_agg(label ORDER BY o, label) FROM writes), '{}'),
       -- A login can always signal its own other sessions unless EXECUTE was revoked.
       pg_catalog.has_function_privilege('pg_catalog.pg_terminate_backend(integer, bigint)', 'EXECUTE')
         OR pg_catalog.has_function_privilege('pg_catalog.pg_cancel_backend(integer)', 'EXECUTE'),
       -- pg_read_all_stats (and pg_monitor, which includes it) shows every
       -- session's statement text in pg_stat_activity. Reading the account
       -- table's password hashes (pg_authid, pg_shadow) or user mappings'
       -- options is equally out of bounds; pg_read_all_data grants that, as can
       -- a direct grant. Checked for the login and every role it can assume.
       EXISTS (SELECT 1 FROM assumable WHERE rolname IN ('pg_read_all_stats', 'pg_monitor'))
         OR EXISTS (
           SELECT 1 FROM pg_catalog.pg_roles r
           CROSS JOIN (VALUES ('pg_catalog.pg_authid'), ('pg_catalog.pg_shadow'),
                              ('pg_catalog.pg_user_mapping')) t(name)
           WHERE (r.rolname = session_user OR pg_catalog.pg_has_role(session_user, r.oid, 'MEMBER'))
             AND pg_catalog.has_any_column_privilege(r.oid, t.name, 'SELECT'))
