SELECT "id", "status"
FROM ONLY "public"."orders"
WHERE "id" > $1::pg_catalog.int8
ORDER BY "id" ASC
LIMIT 5;
