-- Every relation of an approved statement, observed in one statement and so in
-- one snapshot, after this transaction holds all of their locks. Run again
-- after Bind, it confirms that planning used the same relations.
WITH wanted AS (
  SELECT w.position, w.nspname, w.relname, c.oid,
    c.relkind = 'r'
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
    -- The name still leads to the relation this transaction locked. A schema
    -- renamed after the lock moves the name to another relation.
    AND EXISTS (
      SELECT 1 FROM pg_catalog.pg_locks l
      WHERE l.locktype = 'relation' AND l.granted AND l.relation = c.oid
        AND l.pid = pg_catalog.pg_backend_pid() AND l.database = held.database
    ) AS approved
  FROM ROWS FROM (
    pg_catalog.unnest($1::pg_catalog.text[]), pg_catalog.unnest($2::pg_catalog.text[])
  ) WITH ORDINALITY AS w(nspname, relname, position)
  CROSS JOIN (
    SELECT d.oid AS database FROM pg_catalog.pg_database d
    WHERE d.datname = pg_catalog.current_database()
  ) AS held
  JOIN pg_catalog.pg_namespace n ON n.nspname = w.nspname
  JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid AND c.relname = w.relname
  JOIN pg_catalog.pg_am am ON am.oid = c.relam
)
SELECT
  COALESCE(pg_catalog.array_agg(w.oid ORDER BY w.position), '{}'),
  COALESCE(pg_catalog.bool_and(w.approved), true),
  -- This transaction holds no other user relation than the approved tables and
  -- their indexes, which planning locks. A view or table that took over an
  -- approved name between the check and Parse would appear here.
  NOT EXISTS (
    SELECT 1 FROM pg_catalog.pg_locks l
    WHERE l.locktype = 'relation' AND l.relation >= 16384
      AND l.pid = pg_catalog.pg_backend_pid()
      AND l.database = (
        SELECT d.oid FROM pg_catalog.pg_database d
        WHERE d.datname = pg_catalog.current_database()
      )
      AND l.relation NOT IN (SELECT oid FROM wanted)
      AND NOT EXISTS (
        SELECT 1 FROM pg_catalog.pg_index i
        WHERE i.indexrelid = l.relation AND i.indrelid IN (SELECT oid FROM wanted)
      )
  ),
  -- The first qualified name that is not a column of the relation it names.
  -- PostgreSQL would read it as a function call on the whole row.
  (
    SELECT q.position
    FROM ROWS FROM (
      pg_catalog.unnest($3::pg_catalog.text[]), pg_catalog.unnest($4::pg_catalog.text[]),
      pg_catalog.unnest($5::pg_catalog.text[])
    ) WITH ORDINALITY AS q(nspname, relname, attname, position)
    WHERE NOT EXISTS (
      SELECT 1 FROM wanted r
      JOIN pg_catalog.pg_attribute a ON a.attrelid = r.oid
      WHERE r.nspname = q.nspname AND r.relname = q.relname AND a.attname = q.attname
        AND a.attnum > 0 AND NOT a.attisdropped
    )
    ORDER BY q.position LIMIT 1
  )
FROM wanted w
