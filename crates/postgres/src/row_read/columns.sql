SELECT n.oid, c.oid, r.oid, i.indexrelid, a.attname::text, a.attnum, a.atttypid,
       NOT a.attnotnull AS nullable, a.attnum=i.indkey[0] AS is_key
FROM pg_class c
JOIN pg_namespace n ON n.oid=c.relnamespace
JOIN pg_am heap ON heap.oid=c.relam
JOIN pg_roles r ON r.rolname=current_user
JOIN pg_index i ON i.indrelid=c.oid AND i.indisprimary
JOIN pg_class idx ON idx.oid=i.indexrelid
JOIN pg_am tree ON tree.oid=idx.relam
JOIN pg_opclass op ON op.oid=i.indclass[0]
JOIN pg_attribute a ON a.attrelid=c.oid
WHERE n.nspname::text=$1 AND c.relname::text=$2
  AND n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
  AND c.relkind='r' AND c.relpersistence IN ('p','u') AND heap.amname='heap'
  AND NOT (c.relrowsecurity OR c.relforcerowsecurity OR c.relispartition)
  AND NOT EXISTS (SELECT FROM pg_inherits WHERE inhparent=c.oid OR inhrelid=c.oid)
  AND NOT EXISTS (SELECT FROM pg_policy WHERE polrelid=c.oid)
  AND NOT EXISTS (SELECT FROM pg_attribute g WHERE g.attrelid=c.oid AND NOT g.attisdropped AND g.attgenerated<>'')
  AND NOT EXISTS (SELECT FROM pg_statistic_ext s WHERE s.stxrelid=c.oid AND s.stxexprs IS NOT NULL)
  AND NOT EXISTS (
      SELECT FROM pg_index other JOIN pg_class oi ON oi.oid=other.indexrelid
      WHERE other.indrelid=c.oid AND (oi.relam>=16384 OR other.indexprs IS NOT NULL
          OR other.indpred IS NOT NULL OR EXISTS (SELECT FROM unnest(other.indclass) k WHERE k>=16384)))
  AND tree.amname='btree' AND op.oid<16384 AND op.opcdefault AND op.opcname='int8_ops'
  AND i.indnkeyatts=1 AND i.indisunique AND i.indisvalid AND i.indisready AND i.indislive
  AND i.indoption[0]=0 AND i.indcollation[0]=0
  AND r.rolname='ds_mcp_reader'
  AND NOT pg_has_role(r.oid,c.relowner,'USAGE') AND NOT pg_has_role(r.oid,n.nspowner,'USAGE')
  AND NOT EXISTS (SELECT FROM pg_database d WHERE d.datname=current_database() AND pg_has_role(r.oid,d.datdba,'USAGE'))
  AND NOT (r.rolcanlogin OR r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication OR r.rolbypassrls)
  AND NOT EXISTS (SELECT FROM pg_auth_members WHERE member=r.oid)
  AND pg_has_role(session_user, r.oid, CASE WHEN current_setting('server_version_num')::int>=160000 THEN 'SET' ELSE 'MEMBER' END)
  AND has_schema_privilege(r.oid,n.oid,'USAGE') AND NOT has_schema_privilege(r.oid,n.oid,'CREATE')
  AND NOT has_table_privilege(r.oid,c.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER')
  AND NOT CASE WHEN current_setting('server_version_num')::int>=170000
      THEN has_table_privilege(r.oid,c.oid,'MAINTAIN') ELSE false END
  AND NOT has_any_column_privilege(r.oid,c.oid,'INSERT,UPDATE,REFERENCES')
  AND a.attnum>0 AND NOT a.attisdropped AND a.atttypid IN (16,20,25)
  AND has_column_privilege(r.oid,c.oid,a.attnum,'SELECT')
  AND EXISTS (SELECT FROM aclexplode(a.attacl) p WHERE p.grantee=r.oid AND p.privilege_type='SELECT' AND NOT p.is_grantable)
  AND NOT has_column_privilege(r.oid,c.oid,a.attnum,'SELECT WITH GRANT OPTION')
ORDER BY is_key DESC, a.attnum
LIMIT 1601
