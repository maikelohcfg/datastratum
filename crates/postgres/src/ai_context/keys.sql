WITH reader AS (
    SELECT r.oid FROM pg_catalog.pg_roles r
    WHERE r.rolname=CURRENT_USER AND r.rolname='ds_ai_meta'
      AND NOT (r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication OR r.rolbypassrls)
), visible AS (
    SELECT c.oid, c.relname::text AS name,
           ($3::text[] IS NULL OR c.relname::text COLLATE pg_catalog."C"=ANY($3)) AS approved
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
    CROSS JOIN reader r
    WHERE n.nspname::text COLLATE pg_catalog."C"=$1
      AND c.relkind IN ('r','p')
      AND n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
      AND has_schema_privilege(r.oid,n.oid,'USAGE') AND has_schema_privilege($4::oid,n.oid,'USAGE')
      AND NOT has_table_privilege(r.oid,c.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER')
      AND NOT has_any_column_privilege(r.oid,c.oid,'SELECT,INSERT,UPDATE')
)
-- Every row is a key both roles may know about. Keys between approved tables come first and are
-- the only ones named; the total lets the caller count the rest.
SELECT k.conname::text, f.name, t.name,
       array_agg(a.attname::text ORDER BY pair.pos), array_agg(b.attname::text ORDER BY pair.pos),
       f.approved AND t.approved, (count(*) OVER ())::int4
FROM pg_catalog.pg_constraint k
JOIN visible f ON f.oid=k.conrelid
JOIN visible t ON t.oid=k.confrelid
CROSS JOIN reader r
JOIN LATERAL unnest(k.conkey,k.confkey) WITH ORDINALITY AS pair(src,dst,pos) ON true
JOIN pg_catalog.pg_attribute a ON a.attrelid=k.conrelid AND a.attnum=pair.src AND NOT a.attisdropped
JOIN pg_catalog.pg_attribute b ON b.attrelid=k.confrelid AND b.attnum=pair.dst AND NOT b.attisdropped
WHERE k.contype='f' AND k.convalidated AND k.conparentid=0
  AND cardinality(k.conkey) BETWEEN 1 AND 8 AND cardinality(k.confkey)=cardinality(k.conkey)
  AND (NOT $5 OR (f.approved AND t.approved))
  AND (($2::text COLLATE pg_catalog."C"=f.name AND f.approved)
    OR ($2::text COLLATE pg_catalog."C"=t.name AND t.approved))
GROUP BY k.oid,k.conname,f.name,t.name,f.approved,t.approved,k.conkey,k.conrelid,k.confrelid,r.oid
HAVING count(*)=cardinality(k.conkey)
   AND bool_and(has_column_privilege(r.oid,k.conrelid,a.attnum,'REFERENCES')
            AND has_column_privilege(r.oid,k.confrelid,b.attnum,'REFERENCES')
            AND has_column_privilege($4::oid,k.conrelid,a.attnum,'SELECT,INSERT,UPDATE,REFERENCES')
            AND has_column_privilege($4::oid,k.confrelid,b.attnum,'SELECT,INSERT,UPDATE,REFERENCES'))
ORDER BY (f.approved AND t.approved) DESC, k.oid LIMIT $6 OFFSET $7
