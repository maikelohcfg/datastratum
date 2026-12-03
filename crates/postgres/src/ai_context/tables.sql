SELECT c.relname::text, (count(*) OVER ())::int4
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
JOIN pg_catalog.pg_roles r ON r.rolname=CURRENT_USER
WHERE n.nspname::text COLLATE pg_catalog."C"=$1
  AND ($3::text IS NULL OR c.relname::text COLLATE pg_catalog."C"=$3)
  AND c.relkind IN ('r','p')
  AND n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
  AND r.rolname='ds_ai_meta'
  AND NOT (r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication OR r.rolbypassrls)
  AND has_schema_privilege(r.oid,n.oid,'USAGE') AND has_schema_privilege($2::oid,n.oid,'USAGE')
  AND NOT has_table_privilege(r.oid,c.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER')
  AND NOT has_any_column_privilege(r.oid,c.oid,'SELECT,INSERT,UPDATE')
  AND has_any_column_privilege(r.oid,c.oid,'REFERENCES')
  AND has_any_column_privilege($2::oid,c.oid,'SELECT,INSERT,UPDATE,REFERENCES')
ORDER BY c.relname COLLATE pg_catalog."C" LIMIT 256
