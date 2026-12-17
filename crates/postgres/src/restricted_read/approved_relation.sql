SELECT c.relkind = 'r'
    AND c.relpersistence IN ('p', 'u')
    AND am.amname = 'heap'
    AND NOT c.relrowsecurity
    AND NOT c.relhasrules
    -- The approved statement uses ONLY to prevent access to unverified children.
    -- Reject a parent where ONLY would change the result of the submitted SELECT.
    AND NOT EXISTS (
      SELECT 1 FROM pg_catalog.pg_inherits i WHERE i.inhparent = c.oid
    )
    AND NOT EXISTS (
      SELECT 1
      FROM pg_catalog.pg_attribute a
      JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
      WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
        AND (
          a.attgenerated <> ''
          OR t.oid >= 16384
          OR t.typnamespace <> 'pg_catalog'::pg_catalog.regnamespace
          OR t.typname NOT IN (
            'bool', 'int2', 'int4', 'int8', 'float4', 'float8', 'numeric',
            'text', 'varchar', 'bpchar', 'bytea', 'date', 'time', 'timetz',
            'timestamp', 'timestamptz', 'interval', 'uuid', 'json', 'jsonb'
          )
        )
    )
    AND NOT EXISTS (
      SELECT 1
      FROM pg_catalog.pg_index i
      JOIN pg_catalog.pg_class ix ON ix.oid = i.indexrelid
      WHERE i.indrelid = c.oid AND (
        ix.relam >= 16384 OR i.indexprs IS NOT NULL OR i.indpred IS NOT NULL
        OR EXISTS (SELECT 1 FROM pg_catalog.unnest(i.indclass) AS op(oid) WHERE op.oid >= 16384)
      )
    )
    AND NOT EXISTS (
      SELECT 1 FROM pg_catalog.pg_statistic_ext s WHERE s.stxrelid = c.oid AND s.stxexprs IS NOT NULL
    )
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
JOIN pg_catalog.pg_am am ON am.oid = c.relam
WHERE n.nspname = $1 AND c.relname = $2
