SELECT n.oid AS namespace, c.oid AS relation, c.relowner AS owner_role, r.oid AS writer,
       i.indexrelid AS primary_index, k.attnum AS key_number, f.attnum AS field_number,
       f.attcollation AS field_collation, membership.grantor AS membership_grantor
FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
JOIN pg_am heap ON heap.oid=c.relam
JOIN pg_roles r ON r.rolname=current_user
JOIN pg_roles login ON login.rolname=session_user
JOIN pg_auth_members membership ON membership.roleid=r.oid AND membership.member=login.oid
JOIN pg_database db ON db.datname=current_database()
JOIN pg_index i ON i.indrelid=c.oid AND i.indisprimary
JOIN pg_class idx ON idx.oid=i.indexrelid JOIN pg_am tree ON tree.oid=idx.relam
JOIN pg_opclass op ON op.oid=i.indclass[0]
JOIN pg_attribute k ON k.attrelid=c.oid AND k.attnum=i.indkey[0]
JOIN pg_attribute f ON f.attrelid=c.oid
JOIN pg_collation coll ON coll.oid=f.attcollation
WHERE n.nspname::text=$1 AND c.relname::text=$2 AND k.attname::text=$3 AND f.attname::text=$4
  AND n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
  AND c.relkind='r' AND c.relpersistence='p' AND heap.amname='heap'
  AND NOT (c.relrowsecurity OR c.relforcerowsecurity OR c.relispartition)
  AND NOT EXISTS (SELECT FROM pg_inherits WHERE inhparent=c.oid OR inhrelid=c.oid)
  AND NOT EXISTS (SELECT FROM pg_policy WHERE polrelid=c.oid)
  AND NOT EXISTS (SELECT FROM pg_trigger WHERE tgrelid=c.oid)
  AND NOT EXISTS (SELECT FROM pg_rewrite WHERE ev_class=c.oid)
  AND NOT EXISTS (SELECT FROM pg_constraint WHERE (conrelid=c.oid AND contype NOT IN ('p','n')) OR confrelid=c.oid)
  AND NOT EXISTS (SELECT FROM pg_statistic_ext WHERE stxrelid=c.oid AND stxexprs IS NOT NULL)
  AND NOT EXISTS (SELECT FROM pg_attribute g WHERE g.attrelid=c.oid AND NOT g.attisdropped
                  AND (g.attgenerated<>'' OR g.atttypid>=16384))
  AND NOT EXISTS (SELECT FROM pg_index other WHERE other.indrelid=c.oid AND other.indexrelid<>i.indexrelid)
  AND i.indisvalid AND i.indisready AND i.indislive AND i.indimmediate AND i.indisunique
  AND i.indnkeyatts=1 AND i.indnatts=1 AND i.indexprs IS NULL AND i.indpred IS NULL
  AND i.indoption[0]=0 AND i.indcollation[0]=0 AND tree.amname='btree'
  AND op.oid<16384 AND op.opcdefault AND op.opcname='int8_ops'
  AND k.attnum>0 AND k.atttypid=20 AND k.attnotnull AND NOT k.attisdropped
  AND f.attnum>0 AND f.attnum<>k.attnum AND f.atttypid=25 AND f.attnotnull AND NOT f.attisdropped
  AND coll.collisdeterministic
  AND r.rolname='ds_mcp_row_writer'
  AND NOT pg_has_role(r.oid,c.relowner,'USAGE') AND NOT pg_has_role(r.oid,n.nspowner,'USAGE')
  AND NOT EXISTS (SELECT FROM pg_database d WHERE d.datname=current_database() AND pg_has_role(r.oid,d.datdba,'USAGE'))
  AND NOT (r.rolcanlogin OR r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication OR r.rolbypassrls)
  AND NOT EXISTS (SELECT FROM pg_auth_members WHERE member=r.oid)
  AND NOT membership.admin_option
  AND coalesce((to_jsonb(membership)->>'set_option')::boolean,true)
  AND NOT coalesce((to_jsonb(membership)->>'inherit_option')::boolean,login.rolinherit)
  AND NOT pg_has_role(login.oid,r.oid,'USAGE')
  AND NOT EXISTS (SELECT FROM pg_auth_members m WHERE m.roleid=r.oid AND m.member=login.oid AND m.grantor<>membership.grantor)
  AND NOT EXISTS (SELECT FROM pg_auth_members m WHERE m.roleid=r.oid AND m.member<>login.oid
      AND pg_has_role(login.oid,m.member,CASE WHEN current_setting('server_version_num')::int>=160000 THEN 'SET' ELSE 'MEMBER' END))
  AND NOT has_database_privilege(r.oid,db.oid,'CREATE,CONNECT WITH GRANT OPTION,TEMPORARY WITH GRANT OPTION')
  AND pg_has_role(session_user,r.oid,CASE WHEN current_setting('server_version_num')::int>=160000 THEN 'SET' ELSE 'MEMBER' END)
  AND has_schema_privilege(r.oid,n.oid,'USAGE') AND NOT has_schema_privilege(r.oid,n.oid,'CREATE,USAGE WITH GRANT OPTION')
  AND NOT EXISTS (SELECT FROM pg_shdepend d WHERE d.dbid=db.oid AND d.refclassid='pg_authid'::regclass
                    AND d.refobjid=r.oid AND d.deptype='o')
  AND NOT EXISTS (SELECT FROM pg_namespace ns WHERE ns.nspname !~ '^pg_' AND ns.nspname<>'information_schema'
                    AND has_schema_privilege(r.oid,ns.oid,'CREATE,USAGE WITH GRANT OPTION'))
  AND NOT EXISTS (SELECT FROM pg_class other JOIN pg_namespace ns ON ns.oid=other.relnamespace
      WHERE other.oid<>c.oid AND other.relacl IS NOT NULL AND ns.nspname !~ '^pg_' AND ns.nspname<>'information_schema'
        AND EXISTS (SELECT FROM aclexplode(other.relacl) p WHERE p.grantee IN (0,r.oid)
                    AND (p.is_grantable OR p.privilege_type IN ('INSERT','UPDATE','DELETE','TRUNCATE','REFERENCES','TRIGGER','MAINTAIN')
                         OR (other.relkind='S' AND p.privilege_type='USAGE'))))
  AND NOT EXISTS (SELECT FROM pg_attribute attr JOIN pg_class other ON other.oid=attr.attrelid
      JOIN pg_namespace ns ON ns.oid=other.relnamespace
      WHERE other.oid<>c.oid AND attr.attacl IS NOT NULL AND NOT attr.attisdropped AND ns.nspname !~ '^pg_' AND ns.nspname<>'information_schema'
        AND EXISTS (SELECT FROM aclexplode(attr.attacl) p WHERE p.grantee IN(0,r.oid)
                    AND (p.is_grantable OR p.privilege_type IN ('INSERT','UPDATE','REFERENCES'))))
  AND NOT has_table_privilege(r.oid,c.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER')
  AND NOT CASE WHEN current_setting('server_version_num')::int>=170000 THEN has_table_privilege(r.oid,c.oid,'MAINTAIN') ELSE false END
  AND NOT has_any_column_privilege(r.oid,c.oid,'INSERT,REFERENCES')
  AND NOT EXISTS (SELECT FROM pg_attribute a WHERE a.attrelid=c.oid AND NOT a.attisdropped AND (
      (has_column_privilege(r.oid,c.oid,a.attnum,'SELECT') AND a.attnum NOT IN (k.attnum,f.attnum) AND a.attname NOT IN ('xmin','tableoid'))
      OR (has_column_privilege(r.oid,c.oid,a.attnum,'UPDATE') AND a.attnum<>f.attnum)
      OR has_column_privilege(r.oid,c.oid,a.attnum,'SELECT WITH GRANT OPTION,UPDATE WITH GRANT OPTION')))
  AND (SELECT count(*) FROM pg_attribute a
       WHERE a.attrelid=c.oid AND (a.attnum IN(k.attnum,f.attnum) OR a.attname IN ('xmin','tableoid'))
         AND has_column_privilege(r.oid,c.oid,a.attnum,'SELECT')
         AND EXISTS (SELECT FROM aclexplode(a.attacl) p WHERE p.grantee=r.oid AND p.privilege_type='SELECT' AND NOT p.is_grantable))=4
  AND has_column_privilege(r.oid,c.oid,f.attnum,'UPDATE')
  AND EXISTS (SELECT FROM aclexplode(f.attacl) p WHERE p.grantee=r.oid AND p.privilege_type='UPDATE' AND NOT p.is_grantable)
