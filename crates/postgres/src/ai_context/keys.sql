WITH reader AS (
    SELECT r.oid FROM pg_catalog.pg_roles r
    WHERE r.rolname=CURRENT_USER AND r.rolname='ds_ai_meta'
      AND NOT (r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication OR r.rolbypassrls)
), approved AS (
    SELECT c.oid, c.relname::text AS name
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
    CROSS JOIN reader r
    WHERE n.nspname::text COLLATE pg_catalog."C"=$1
      AND c.relname::text COLLATE pg_catalog."C"=ANY($3::text[])
      AND c.relkind IN ('r','p')
      AND n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
      AND has_schema_privilege(r.oid,n.oid,'USAGE') AND has_schema_privilege($4::oid,n.oid,'USAGE')
      AND NOT has_table_privilege(r.oid,c.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER')
      AND NOT has_any_column_privilege(r.oid,c.oid,'SELECT,INSERT,UPDATE')
)
SELECT k.conname::text, f.name, t.name,
       array_agg(a.attname::text ORDER BY pair.pos), array_agg(b.attname::text ORDER BY pair.pos)
FROM pg_catalog.pg_constraint k
JOIN approved f ON f.oid=k.conrelid
JOIN approved t ON t.oid=k.confrelid
CROSS JOIN reader r
JOIN LATERAL unnest(k.conkey,k.confkey) WITH ORDINALITY AS pair(src,dst,pos) ON true
JOIN pg_catalog.pg_attribute a ON a.attrelid=k.conrelid AND a.attnum=pair.src AND NOT a.attisdropped
JOIN pg_catalog.pg_attribute b ON b.attrelid=k.confrelid AND b.attnum=pair.dst AND NOT b.attisdropped
WHERE k.contype='f' AND k.convalidated AND k.conparentid=0
  AND cardinality(k.conkey) BETWEEN 1 AND 8 AND cardinality(k.confkey)=cardinality(k.conkey)
  AND ($2::text COLLATE pg_catalog."C"=f.name OR $2::text COLLATE pg_catalog."C"=t.name)
GROUP BY k.oid,k.conname,f.name,t.name,k.conkey,k.conrelid,k.confrelid,r.oid
HAVING count(*)=cardinality(k.conkey)
   AND bool_and(has_column_privilege(r.oid,k.conrelid,a.attnum,'REFERENCES')
            AND has_column_privilege(r.oid,k.confrelid,b.attnum,'REFERENCES')
            AND has_column_privilege($4::oid,k.conrelid,a.attnum,'SELECT,INSERT,UPDATE,REFERENCES')
            AND has_column_privilege($4::oid,k.confrelid,b.attnum,'SELECT,INSERT,UPDATE,REFERENCES'))
ORDER BY k.oid LIMIT 32
