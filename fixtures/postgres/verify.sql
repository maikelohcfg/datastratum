-- Deliberately read-only. Division by zero stops psql if any fixture invariant fails.
BEGIN READ ONLY;
SET LOCAL TIME ZONE 'UTC';
SELECT 1 / (count(*) = 1)::int FROM ds_fixture_control.identity WHERE target = :'target' AND size = :'size';
SELECT 1 / (count(*) = :customers)::int FROM public.customers;
SELECT 1 / (count(*) = :products)::int FROM public.products;
SELECT 1 / (count(*) = :orders)::int FROM public.orders;
SELECT 1 / (count(*) = :orders * 3)::int FROM public.order_items;
SELECT 1 / (count(*) = :orders)::int FROM public.payments;
SELECT 1 / (count(*) = :products * 5)::int FROM public.inventory;
SELECT 1 / (count(*) = 2)::int FROM public.ambiguous_rows WHERE label = 'duplicate' AND value = 7;
SELECT 1 / (count(*) = 1)::int FROM public.type_cases
WHERE id = 1 AND big_value = 9007199254740993 AND exact_value = 12345678901234567890.123456789012345678
  AND nullable_text IS NULL AND binary_value = decode('00ffab','hex') AND document->>'verified' = 'true'
  AND sample_array = ARRAY[0,1,NULL] AND instant = timestamptz '2024-11-03 06:30:00+00' AND "Case Sensitive" = 'literal';
SELECT 1 / (count(*) = 1)::int FROM public.type_cases WHERE id = 2 AND nullable_text = '' AND exact_value = -0.000000000000000001;
SELECT 1 / (has_table_privilege('ds_reader', 'public.orders', 'SELECT')
             AND NOT has_table_privilege('ds_reader', 'public.orders', 'UPDATE')
             AND has_table_privilege('ds_writer', 'public.orders', 'UPDATE'))::int;
SELECT 1 / ((count(*) = 1) = (:'target' = 'development'))::int FROM information_schema.columns
WHERE table_schema = 'public' AND table_name = 'customers' AND column_name = 'phone';
SELECT 1 / ((position('placed_at DESC' IN pg_get_indexdef('public.orders_customer_lookup'::regclass)) > 0)
            = (:'target' = 'development'))::int;
SELECT 1 / (count(*) = 1 AND bool_and((position('refunded' IN pg_get_constraintdef(oid)) > 0) = (:'target' = 'development')))::int
FROM pg_constraint WHERE conrelid = 'public.orders'::regclass AND conname = 'orders_status_check';
SELECT 1 / (public.order_total(1) = SUM(unit_price * quantity))::int FROM public.order_items WHERE order_id = 1;
COMMIT;
