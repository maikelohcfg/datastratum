-- Every relation of an approved statement, observed in one statement and so in
-- one snapshot, after this transaction holds all of their locks. Run again
-- after Bind, it confirms that planning used the same relations.
WITH held AS (
  SELECT d.oid AS database, d.datdba
  FROM pg_catalog.pg_database d
  WHERE d.datname = pg_catalog.current_database()
),
-- A login that is a superuser, or can become one or a server program or file
-- role, runs anything that planning evaluates with those rights.
powerful AS (
  SELECT EXISTS (
    SELECT 1 FROM pg_catalog.pg_roles r
    WHERE (
        r.rolsuper
        OR r.rolname IN ('pg_execute_server_program', 'pg_write_server_files', 'pg_read_server_files')
      )
      AND pg_catalog.pg_has_role(session_user, r.oid, 'MEMBER')
  ) AS login
),
wanted AS (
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
    ) AS approved,
    -- For a powerful login, the table, its schema and any parent must be
    -- beyond the reach of every role that is not a superuser: such a role
    -- could add an index or statistics expression, or move the name, between
    -- the check and planning.
    powerful.login AND (
      c.relispartition
      OR EXISTS (SELECT 1 FROM pg_catalog.pg_inherits i WHERE i.inhrelid = c.oid)
      OR EXISTS (
        SELECT 1
        FROM (VALUES (c.relowner), (n.nspowner)) AS o(owner)
        CROSS JOIN LATERAL (
          SELECT CASE WHEN o.owner = 'pg_database_owner'::pg_catalog.regrole
            THEN held.datdba ELSE o.owner END AS owner
        ) AS e
        JOIN pg_catalog.pg_roles m ON NOT m.rolsuper
          AND (m.oid = e.owner OR pg_catalog.pg_has_role(m.oid, e.owner, 'MEMBER'))
      )
    ) AS exposed
  FROM ROWS FROM (
    pg_catalog.unnest($1::pg_catalog.text[]), pg_catalog.unnest($2::pg_catalog.text[])
  ) WITH ORDINALITY AS w(nspname, relname, position)
  CROSS JOIN held
  CROSS JOIN powerful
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
      AND l.database = (SELECT database FROM held)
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
  ),
  -- The first table a powerful login must not read.
  (SELECT pg_catalog.min(x.position) FROM wanted x WHERE x.exposed)
FROM wanted w
