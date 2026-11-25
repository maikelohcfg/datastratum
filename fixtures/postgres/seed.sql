-- Only bootstrap-owned, empty DataStratum fixtures accept a seed. A second
-- simultaneous seed is serialized by the control row lock and fails safely.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
SELECT 1 / (count(*) = 1)::int
FROM (SELECT target FROM ds_fixture_control.identity
      WHERE target = :'target' AND size IS NULL FOR UPDATE) AS identity;
SET LOCAL search_path = public, pg_catalog;

CREATE TABLE customers (
    id bigint PRIMARY KEY,
    name text NOT NULL,
    email text NOT NULL UNIQUE,
    credit_limit numeric(24,8) NOT NULL,
    joined_at timestamptz NOT NULL,
    notes text
);
CREATE TABLE products (id bigint PRIMARY KEY, sku text NOT NULL UNIQUE, price numeric(16,2) NOT NULL);
CREATE TABLE orders (
    id bigint PRIMARY KEY,
    customer_id bigint NOT NULL REFERENCES customers(id),
    status text NOT NULL,
    placed_at timestamptz NOT NULL,
    total numeric(18,2) NOT NULL,
    row_version integer NOT NULL DEFAULT 1
);
CREATE TABLE order_items (
    order_id bigint REFERENCES orders(id),
    line_number smallint,
    product_id bigint NOT NULL REFERENCES products(id),
    quantity integer NOT NULL CHECK (quantity > 0),
    unit_price numeric(16,2) NOT NULL,
    PRIMARY KEY (order_id, line_number)
);
CREATE TABLE payments (
    id bigint PRIMARY KEY,
    order_id bigint NOT NULL UNIQUE REFERENCES orders(id),
    amount numeric(18,2) NOT NULL,
    paid_at timestamptz
);
CREATE TABLE inventory (
    product_id bigint REFERENCES products(id),
    warehouse_id smallint,
    on_hand integer NOT NULL CHECK (on_hand >= 0),
    PRIMARY KEY (product_id, warehouse_id)
);
CREATE TABLE type_cases (
    id bigint PRIMARY KEY, big_value bigint, exact_value numeric(38,18),
    nullable_text text, binary_value bytea, document jsonb, sample_array integer[],
    local_time timestamp, instant timestamptz, "Case Sensitive" text
);
CREATE TABLE ambiguous_rows (label text, value integer);

INSERT INTO customers
SELECT i, 'Customer ' || i, 'customer' || i || '@example.invalid', 1000.00000001 + i::numeric / 100,
       timestamptz '2024-01-01 00:00:00+00' + i * interval '1 minute',
       CASE WHEN i % 3 = 0 THEN '' WHEN i % 3 = 1 THEN 'fixture' END
FROM generate_series(1, :customers) AS i;
INSERT INTO products
SELECT i, 'SKU-' || i, 1.00 + i::numeric / 100 FROM generate_series(1, :products) AS i;
INSERT INTO orders
SELECT i, 1 + ((i - 1) % :customers), (ARRAY['open','paid','shipped'])[1 + i % 3],
       timestamptz '2024-01-01 00:00:00+00' + i * interval '1 second',
       SUM((1 + (i + ln) % 3) * (1.00 + (1 + (i + ln) % :products)::numeric / 100)), 1
FROM generate_series(1, :orders) AS i CROSS JOIN generate_series(1, 3) AS ln GROUP BY i;
INSERT INTO order_items
SELECT i, ln, 1 + (i + ln) % :products, 1 + (i + ln) % 3,
       1.00 + (1 + (i + ln) % :products)::numeric / 100
FROM generate_series(1, :orders) AS i CROSS JOIN generate_series(1, 3) AS ln;
INSERT INTO payments SELECT id, id, total, CASE WHEN status <> 'open' THEN placed_at + interval '5 minutes' END FROM orders;
INSERT INTO inventory SELECT i, wh, (i * 7 + wh) % 89
FROM generate_series(1, :products) AS i CROSS JOIN generate_series(1, 5) AS wh;
INSERT INTO type_cases VALUES
  (1, 9007199254740993, 12345678901234567890.123456789012345678, NULL, decode('00ffab','hex'),
   '{"verified":true}', ARRAY[0, 1, NULL], timestamp '2024-11-03 01:30:00',
   timestamptz '2024-11-03 01:30:00-05','literal'),
  (2, -9007199254740993, -0.000000000000000001, '', ''::bytea, 'null'::jsonb,
   ARRAY[]::integer[], NULL, timestamptz '2024-11-03 01:30:00-04', 'quoted');
INSERT INTO ambiguous_rows VALUES ('duplicate', 7), ('duplicate', 7);

SELECT :'target' = 'development' AS is_dev \gset
\if :is_dev
    ALTER TABLE customers ADD COLUMN phone text;
    UPDATE customers SET phone = '+1-555-' || lpad(id::text, 7, '0') WHERE id % 2 = 0;
    ALTER TABLE orders ADD CONSTRAINT orders_status_check CHECK (status IN ('open', 'paid', 'shipped', 'refunded'));
    CREATE INDEX orders_customer_lookup ON orders(customer_id, placed_at DESC);
\else
    ALTER TABLE orders ADD CONSTRAINT orders_status_check CHECK (status IN ('open', 'paid', 'shipped'));
    CREATE INDEX orders_customer_lookup ON orders(customer_id);
\endif
CREATE VIEW customer_totals AS SELECT customer_id, count(*) AS order_count, sum(total) AS revenue FROM orders GROUP BY customer_id;
CREATE FUNCTION order_total(bigint) RETURNS numeric LANGUAGE sql STABLE
AS $$ SELECT total FROM public.orders WHERE id = $1 $$;
UPDATE ds_fixture_control.identity SET size = :'size' WHERE target = :'target';
ANALYZE;
COMMIT;
