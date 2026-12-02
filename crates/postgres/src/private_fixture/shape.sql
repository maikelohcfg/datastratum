WITH policies AS MATERIALIZED (
    SELECT oid,polrelid,polcmd,polpermissive,polroles,
           encode(sha256(convert_to(coalesce(polqual::text,''),'UTF8')),'hex') AS using_expr,
           encode(sha256(convert_to(coalesce(polwithcheck::text,''),'UTF8')),'hex') AS check_expr
    FROM pg_policy WHERE polrelid IN($1,$2) ORDER BY oid LIMIT 65
), memberships AS MATERIALIZED (
    SELECT oid,rolsuper,rolbypassrls,rolinherit FROM pg_roles
    WHERE pg_has_role(current_user,oid,'USAGE') OR pg_has_role(session_user,oid,'USAGE')
    ORDER BY oid LIMIT 257
)
SELECT json_build_array(current_database(), current_user, session_user,
           inet_server_addr(), inet_server_port(), pg_postmaster_start_time() AT TIME ZONE 'UTC',
           c.oid,c.reltype,c.relfilenode,row_security_active(c.oid),
           o.oid,o.reltype,o.relfilenode,row_security_active(o.oid),
           ca.attnum,oa.attnum,fa.attnum,cp.oid,op.oid,fk.oid,cp.conindid,op.conindid,
           ci.relfilenode,oi.relfilenode,c.relowner,c.relrowsecurity,c.relforcerowsecurity,
           o.relowner,o.relrowsecurity,o.relforcerowsecurity,
           (SELECT encode(sha256(convert_to(json_agg(p ORDER BY oid)::text,'UTF8')),'hex') FROM policies p),
           (SELECT encode(sha256(convert_to(json_agg(m ORDER BY oid)::text,'UTF8')),'hex') FROM memberships m))::text,
       has_function_privilege('pg_catalog.pg_control_system()','EXECUTE')
FROM pg_class c CROSS JOIN pg_class o
JOIN pg_namespace ns ON ns.oid=o.relnamespace
JOIN pg_attribute oa ON oa.attrelid=o.oid AND oa.attname='id' AND oa.attnum=$4
JOIN pg_attribute fa ON fa.attrelid=o.oid AND fa.attname='customer_id' AND fa.attnum=$5
JOIN pg_constraint op ON op.conrelid=o.oid AND op.contype='p' AND op.conkey=ARRAY[oa.attnum]
JOIN pg_class oi ON oi.oid=op.conindid
JOIN pg_constraint fk ON fk.conrelid=o.oid AND fk.contype='f' AND fk.conkey=ARRAY[fa.attnum]
JOIN pg_attribute ca ON ca.attrelid=fk.confrelid AND ca.attname='id' AND ca.attnum=$3
JOIN pg_constraint cp ON cp.conrelid=ca.attrelid AND cp.contype='p' AND cp.conkey=ARRAY[ca.attnum]
JOIN pg_class ci ON ci.oid=cp.conindid
WHERE c.oid=$1 AND o.oid=$2 AND ca.attrelid=c.oid AND fk.confkey=ARRAY[ca.attnum]
  AND c.relname='customers' AND o.relname='orders' AND c.relnamespace=ns.oid AND ns.nspname='public'
  AND c.relkind='r' AND o.relkind='r' AND c.relpersistence='p' AND o.relpersistence='p'
  AND NOT EXISTS (SELECT FROM pg_inherits WHERE inhparent IN(c.oid,o.oid) OR inhrelid IN(c.oid,o.oid))
  AND c.relfilenode=pg_relation_filenode(c.oid) AND o.relfilenode=pg_relation_filenode(o.oid)
  AND ci.relfilenode=pg_relation_filenode(ci.oid) AND oi.relfilenode=pg_relation_filenode(oi.oid)
  AND ca.atttypid='int8'::regtype AND oa.atttypid='int8'::regtype AND fa.atttypid='int8'::regtype
  AND ca.attnotnull AND oa.attnotnull AND fa.attnotnull
  AND ca.attgenerated='' AND oa.attgenerated='' AND fa.attgenerated=''
  AND cp.convalidated AND op.convalidated AND fk.convalidated
  AND (SELECT count(*) FROM policies)<=64 AND (SELECT count(*) FROM memberships)<=256
  AND NOT EXISTS (SELECT FROM policies WHERE cardinality(polroles)>128)
  AND current_setting('transaction_read_only')='on'
LIMIT 2
