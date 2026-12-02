//! Fixed catalog projections execute with pg_catalog first in the transaction's search path.
//! The activity projection excludes addresses, application names and statement text.
pub(super) const IDENTITY: &str = r#"
SELECT d.oid, d.datname::pg_catalog.text,
       l.oid, l.rolname::pg_catalog.text, r.oid, r.rolname::pg_catalog.text,
       pg_catalog.to_char(pg_catalog.timezone('UTC', pg_catalog.pg_postmaster_start_time()),
                          'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
FROM pg_catalog.pg_database d, pg_catalog.pg_roles l, pg_catalog.pg_roles r
WHERE d.datname OPERATOR(pg_catalog.=) pg_catalog.current_database()
  AND l.rolname OPERATOR(pg_catalog.=) SESSION_USER
  AND r.rolname OPERATOR(pg_catalog.=) CURRENT_USER"#;

pub(super) const SERVER: &str = r#"
SELECT pg_catalog.current_setting('server_version'),
       pg_catalog.current_setting('server_version_num'), pg_catalog.pg_encoding_to_char(d.encoding),
       pg_catalog.current_setting('TimeZone'), pg_catalog.pg_is_in_recovery(),
       pg_catalog.current_setting('transaction_read_only')::pg_catalog.bool,
       pg_catalog.pg_backend_pid(),
       pg_catalog.to_char(pg_catalog.timezone('UTC', pg_catalog.transaction_timestamp()),
                          'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
FROM pg_catalog.pg_database d WHERE d.oid OPERATOR(pg_catalog.=) $1"#;

pub(super) const SESSIONS: &str = r#"
WITH roster AS (
    SELECT a.pid, a.usename::pg_catalog.text AS login,
           a.pid OPERATOR(pg_catalog.=) pg_catalog.pg_backend_pid() AS self,
           pg_catalog.pg_has_role(a.usesysid,'USAGE')
             OR pg_catalog.pg_has_role('pg_read_all_stats'::pg_catalog.name,'USAGE') AS readable,
           a.state, a.wait_event_type, a.wait_event, a.backend_start
    FROM pg_catalog.pg_stat_activity a
    WHERE a.datid OPERATOR(pg_catalog.=) $1 AND a.usesysid IS NOT NULL
          AND a.usename IS NOT NULL AND a.pid IS NOT NULL
    ORDER BY self DESC, a.pid LIMIT $2
)
SELECT pid,login,self,readable,CASE WHEN readable THEN state END,
       CASE WHEN readable THEN wait_event_type END,CASE WHEN readable THEN wait_event END,
       CASE WHEN readable THEN pg_catalog.to_char(pg_catalog.timezone('UTC',backend_start),
                                   'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') END
FROM roster ORDER BY self DESC,pid"#;

// Every OID is chosen by a SELECT on this database. Using names to look up
// regclass/regnamespace here would misinterpret identifiers requiring quotes.
pub(super) const SCOPES: &str = r#"
WITH available AS (
    SELECT 0 AS kind, d.oid, ''::pg_catalog.text AS ns, d.datname::pg_catalog.text AS name
    FROM pg_catalog.pg_database d WHERE d.oid OPERATOR(pg_catalog.=) $1
    UNION ALL
    SELECT 1, n.oid, n.nspname::pg_catalog.text, n.nspname::pg_catalog.text
    FROM pg_catalog.pg_namespace n
    WHERE n.nspname::pg_catalog.text OPERATOR(pg_catalog.!~) '^pg_'
          AND n.nspname OPERATOR(pg_catalog.<>) 'information_schema'
          AND pg_catalog.has_schema_privilege(n.oid,'USAGE')
    UNION ALL
    SELECT 2, t.oid, n.nspname::pg_catalog.text, t.relname::pg_catalog.text
    FROM pg_catalog.pg_class t JOIN pg_catalog.pg_namespace n
        ON n.oid OPERATOR(pg_catalog.=) t.relnamespace
    WHERE n.nspname::pg_catalog.text OPERATOR(pg_catalog.!~) '^pg_'
          AND n.nspname OPERATOR(pg_catalog.<>) 'information_schema'
          AND t.relkind IN ('r','p','f') AND pg_catalog.has_schema_privilege(n.oid,'USAGE')
          AND pg_catalog.has_table_privilege(t.oid,'SELECT')
), picked AS MATERIALIZED (
    SELECT * FROM available
    ORDER BY ns COLLATE pg_catalog."C", kind, name COLLATE pg_catalog."C", oid LIMIT $2
)
SELECT kind,oid,ns,name,
    CASE kind
      WHEN 0 THEN ARRAY[pg_catalog.has_database_privilege(oid,'CONNECT'),
                        pg_catalog.has_database_privilege(oid,'CREATE'),
                        pg_catalog.has_database_privilege(oid,'TEMPORARY')]
      WHEN 1 THEN ARRAY[pg_catalog.has_schema_privilege(oid,'USAGE'),
                        pg_catalog.has_schema_privilege(oid,'CREATE')]
      ELSE ARRAY[pg_catalog.has_table_privilege(oid,'SELECT'),
                 pg_catalog.has_table_privilege(oid,'INSERT'),
                 pg_catalog.has_table_privilege(oid,'UPDATE'),
                 pg_catalog.has_table_privilege(oid,'DELETE')]
    END,
    CASE WHEN kind OPERATOR(pg_catalog.=) 2
      THEN ARRAY[pg_catalog.has_any_column_privilege(oid,'SELECT'),
                 pg_catalog.has_any_column_privilege(oid,'INSERT'),
                 pg_catalog.has_any_column_privilege(oid,'UPDATE'),false]
      ELSE ARRAY[]::pg_catalog.bool[] END
FROM picked ORDER BY ns COLLATE pg_catalog."C",kind,name COLLATE pg_catalog."C",oid"#;
