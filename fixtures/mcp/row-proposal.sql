UPDATE ONLY "public"."orders"
SET "status" = $1::pg_catalog.text
WHERE "id" OPERATOR(pg_catalog.=) $2::pg_catalog.int8
  AND "status" IS NOT DISTINCT FROM $3::pg_catalog.text
  AND tableoid OPERATOR(pg_catalog.=) $4::pg_catalog.oid
  AND xmin OPERATOR(pg_catalog.=) $5::pg_catalog.xid
  AND (pg_catalog.pg_snapshot_xmax(pg_catalog.pg_current_snapshot())::pg_catalog.text::pg_catalog.numeric
       + 2147483648) < $6::pg_catalog.numeric
RETURNING tableoid;
