WITH endpoints AS (
    SELECT f.oid AS f, t.oid AS t, fs.oid AS fs, ts.oid AS ts,
           r.oid AS reader
    FROM pg_catalog.pg_class f
    JOIN pg_catalog.pg_namespace fs ON fs.oid=f.relnamespace
    CROSS JOIN pg_catalog.pg_class t
    JOIN pg_catalog.pg_namespace ts ON ts.oid=t.relnamespace
    JOIN pg_catalog.pg_roles r ON r.rolname=CURRENT_USER
    WHERE fs.nspname::text COLLATE pg_catalog."C"=$1 AND f.relname::text COLLATE pg_catalog."C"=$2
      AND ts.nspname::text COLLATE pg_catalog."C"=$3 AND t.relname::text COLLATE pg_catalog."C"=$4
      AND f.relkind='r' AND t.relkind='r'
      AND f.relpersistence='p' AND t.relpersistence='p'
      AND fs.nspname !~ '^pg_' AND ts.nspname !~ '^pg_'
      AND fs.nspname<>'information_schema' AND ts.nspname<>'information_schema'
      AND r.rolname='ds_ai_meta' AND NOT (r.rolsuper OR r.rolcreaterole OR r.rolcreatedb
                                          OR r.rolreplication OR r.rolbypassrls OR r.rolcanlogin)
      AND NOT pg_has_role(r.oid,f.relowner,'USAGE') AND NOT pg_has_role(r.oid,t.relowner,'USAGE')
      AND NOT has_schema_privilege(r.oid,fs.oid,'CREATE') AND NOT has_schema_privilege(r.oid,ts.oid,'CREATE')
      AND has_schema_privilege(r.oid,fs.oid,'USAGE') AND has_schema_privilege(r.oid,ts.oid,'USAGE')
      AND has_schema_privilege($5::oid,fs.oid,'USAGE') AND has_schema_privilege($5::oid,ts.oid,'USAGE')
      AND NOT has_table_privilege(r.oid,f.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER')
      AND NOT has_table_privilege(r.oid,t.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER')
      AND NOT has_any_column_privilege(r.oid,f.oid,'SELECT,INSERT,UPDATE')
      AND NOT has_any_column_privilege(r.oid,t.oid,'SELECT,INSERT,UPDATE')
)
SELECT k.oid,k.conname::text,e.f,e.t,e.fs,e.ts,e.reader,k.conkey,k.confkey,
       array_agg(a.attname::text ORDER BY pair.pos),array_agg(b.attname::text ORDER BY pair.pos),
       array_agg(a.atttypid ORDER BY pair.pos),array_agg(b.atttypid ORDER BY pair.pos),
       k.conpfeqop,k.confupdtype::text,k.confdeltype::text,k.confmatchtype::text,
       k.condeferrable,k.condeferred
FROM endpoints e
JOIN pg_catalog.pg_constraint k ON k.contype='f' AND k.conrelid=e.f AND k.confrelid=e.t
JOIN LATERAL unnest(k.conkey,k.confkey) WITH ORDINALITY AS pair(src,dst,pos) ON true
JOIN pg_catalog.pg_attribute a ON a.attrelid=e.f AND a.attnum=pair.src AND NOT a.attisdropped
JOIN pg_catalog.pg_attribute b ON b.attrelid=e.t AND b.attnum=pair.dst AND NOT b.attisdropped
WHERE k.convalidated AND cardinality(k.conkey) BETWEEN 1 AND 8
  AND cardinality(k.confkey)=cardinality(k.conkey)
GROUP BY k.oid,k.conname,e.f,e.t,e.fs,e.ts,e.reader,k.conkey,k.confkey,k.conpfeqop,
         k.confupdtype,k.confdeltype,k.confmatchtype,k.condeferrable,k.condeferred
HAVING count(*)=cardinality(k.conkey)
   AND bool_and(has_column_privilege(e.reader,e.f,a.attnum,'REFERENCES')
            AND has_column_privilege(e.reader,e.t,b.attnum,'REFERENCES')
            AND has_column_privilege($5::oid,e.f,a.attnum,'SELECT,INSERT,UPDATE,REFERENCES')
            AND has_column_privilege($5::oid,e.t,b.attnum,'SELECT,INSERT,UPDATE,REFERENCES'))
ORDER BY k.oid LIMIT 17
