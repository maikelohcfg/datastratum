use super::grammar::Int;
use super::*;
use datastratum_core::{SnapshotContent, SnapshotIndex};

#[test]
fn integer_defaults_require_exact_catalog_literals_and_checked_ranges() {
    for (ty, input, sql) in [
        (Int::Small, "32767", "32767"),
        (Int::Small, "'-32768'::integer", "'-32768'::pg_catalog.int4"),
        (
            Int::Integer,
            "'-2147483648'::integer",
            "'-2147483648'::pg_catalog.int4",
        ),
        (
            Int::Big,
            "'9223372036854775807'::bigint",
            "'9223372036854775807'::pg_catalog.int8",
        ),
        (
            Int::Big,
            "'-9223372036854775808'::bigint",
            "'-9223372036854775808'::pg_catalog.int8",
        ),
        (Int::Big, "(1)::bigint", "(1)::pg_catalog.int8"),
        (Int::Integer, "'5'::smallint", "'5'::pg_catalog.int2"),
    ] {
        assert_eq!(ty.literal(input).as_deref(), Some(sql), "{input}");
    }
    for (ty, input) in [
        (Int::Small, "32768"),
        (Int::Small, "'-32769'::integer"),
        (Int::Big, "'40000'::smallint"),
        (Int::Integer, "'2147483648'::bigint"),
        (Int::Big, "'9223372036854775808'::bigint"),
        (Int::Big, "01"),
        (Int::Big, "1; SELECT 1"),
        (Int::Big, "(1)::numeric"),
        (Int::Integer, "nextval('orders_id_seq'::regclass)"),
        (Int::Integer, "GENERATED ALWAYS AS IDENTITY"),
        (Int::Small, "'1'::custom.smallint"),
        (Int::Small, "(1 + 2)"),
        (Int::Small, "0 /*hint*/"),
    ] {
        assert_eq!(ty.literal(input), None, "{input}");
    }
}

/// Spellings observed from PostgreSQL 16 `format_type` and `pg_get_expr` for
/// stored defaults, with the literal the planner emits for each.
#[test]
fn scalar_types_and_constant_defaults_regenerate_typed_literals() {
    for (native, sql) in [
        ("text", "pg_catalog.text"),
        ("character varying(20)", "character varying(20)"),
        ("character varying", "character varying"),
        ("character(3)", "character(3)"),
        ("numeric(10,2)", "numeric(10,2)"),
        ("numeric", "numeric"),
        ("boolean", "boolean"),
        ("date", "pg_catalog.date"),
        ("time without time zone", "time without time zone"),
        ("time(3) without time zone", "time(3) without time zone"),
        ("timestamp without time zone", "timestamp without time zone"),
        ("timestamp(6) with time zone", "timestamp(6) with time zone"),
        ("uuid", "pg_catalog.uuid"),
        ("json", "pg_catalog.json"),
        ("jsonb", "pg_catalog.jsonb"),
        ("real", "real"),
        ("double precision", "double precision"),
        ("bigint", "pg_catalog.int8"),
    ] {
        assert_eq!(
            Scalar::from_native(native).map(Scalar::sql).as_deref(),
            Some(sql),
            "{native}"
        );
    }
    for refused in [
        "bytea",
        "integer[]",
        "interval",
        "character varying(0)",
        "numeric(5,6)",
        "time(7) without time zone",
        "time with time zone",
        "public.text",
        "bpchar",
        "text ",
    ] {
        assert_eq!(Scalar::from_native(refused), None, "{refused}");
    }
    let ty = |n| Scalar::from_native(n).unwrap();
    for (native, input, sql) in [
        ("text", "'x''y'::text", "'x''y'::pg_catalog.text"),
        (
            "character varying(20)",
            "'abc'::character varying",
            "'abc'::character varying",
        ),
        ("character(3)", "'ab'::bpchar", "'ab'::pg_catalog.bpchar"),
        ("numeric(10,2)", "1.5", "1.5"),
        ("numeric(10,2)", "0", "0"),
        ("numeric", "'-2.25'::numeric", "'-2.25'::numeric"),
        ("numeric", "'NaN'::numeric", "'NaN'::numeric"),
        ("boolean", "true", "true"),
        ("boolean", "false", "false"),
        (
            "date",
            "'2024-02-29'::date",
            "'2024-02-29'::pg_catalog.date",
        ),
        (
            "time without time zone",
            "'12:30:00'::time without time zone",
            "'12:30:00'::time without time zone",
        ),
        (
            "time(3) without time zone",
            "'01:02:03.456'::time without time zone",
            "'01:02:03.456'::time without time zone",
        ),
        (
            "timestamp without time zone",
            "'2024-01-01 10:00:00'::timestamp without time zone",
            "'2024-01-01 10:00:00'::timestamp without time zone",
        ),
        (
            "timestamp with time zone",
            "'2024-01-01 08:00:00+00'::timestamp with time zone",
            "'2024-01-01 08:00:00+00'::timestamp with time zone",
        ),
        (
            "uuid",
            "'6f1c1b8e-9a4f-4d9e-8c55-0f6a8f4b2a11'::uuid",
            "'6f1c1b8e-9a4f-4d9e-8c55-0f6a8f4b2a11'::pg_catalog.uuid",
        ),
        (
            "json",
            "'{\"a\": 1}'::json",
            "'{\"a\": 1}'::pg_catalog.json",
        ),
        (
            "jsonb",
            "'{\"b\": [1, 2]}'::jsonb",
            "'{\"b\": [1, 2]}'::pg_catalog.jsonb",
        ),
        ("real", "1.5", "1.5"),
        ("real", "2", "2"),
        ("double precision", "'-0.1'::numeric", "'-0.1'::numeric"),
        (
            "double precision",
            "'NaN'::double precision",
            "'NaN'::double precision",
        ),
        ("double precision", "'-5'::integer", "'-5'::integer"),
    ] {
        assert_eq!(
            ty(native).literal(input).as_deref(),
            Some(sql),
            "{native}: {input}"
        );
    }
    for (native, input) in [
        ("text", "(now())::text"),
        ("timestamp with time zone", "now()"),
        (
            "timestamp without time zone",
            "'now'::timestamp without time zone",
        ),
        ("date", "'today'::date"),
        ("date", "'2024-01-01'::timestamp without time zone"),
        ("character varying(20)", "'abc'::text"),
        ("character varying(20)", "'abc'::character varying(20)"),
        ("text", "'a\\b'::text"),
        ("text", "'line\nbreak'::text"),
        ("text", "'hidden\u{200b}'::text"),
        ("text", "'x'::text || 'y'::text"),
        ("text", "'x'::text[]"),
        ("uuid", "'6F1C1B8E-9A4F-4D9E-8C55-0F6A8F4B2A11'::uuid"),
        ("numeric", "01.5"),
        ("numeric", "'1e5'::numeric"),
        ("boolean", "'t'::boolean"),
        ("json", "'{}'::jsonb"),
        ("real", "'1.5'::text"),
    ] {
        assert_eq!(ty(native).literal(input), None, "{native}: {input}");
    }
}

#[test]
fn index_grammar_accepts_multi_column_unique_and_ordered_btrees_only() {
    let parse = |s: &str| IndexDefinition::parse("Schema.Dots", "table\"name", "Index\"One", s);
    let good = r#"CREATE UNIQUE INDEX "Index""One" ON "Schema.Dots"."table""name" USING btree ("field""name", placed_at DESC, q NULLS FIRST, r DESC NULLS LAST)"#;
    let def = parse(good).unwrap();
    assert!(def.unique);
    assert_eq!(
        def.sql(
            "Index\"One_ds_replacement",
            r#""Schema.Dots"."table""name""#
        ),
        "CREATE UNIQUE INDEX \"Index\"\"One_ds_replacement\"\n  ON \"Schema.Dots\".\"table\"\"name\" USING btree (\"field\"\"name\", \"placed_at\" DESC, \"q\" NULLS FIRST, \"r\" DESC NULLS LAST);"
    );
    let plain = good.replace("CREATE UNIQUE INDEX", "CREATE INDEX");
    assert!(!parse(&plain).unwrap().unique);
    let base = r#"CREATE INDEX "Index""One" ON "Schema.Dots"."table""name" USING btree (a)"#;
    for invalid in [
        base.replace("Index\"\"One", "Index"),
        base.replace("Schema.Dots", "Schema"),
        base.replace("table\"\"name", "table"),
        base.replace("btree", "hash"),
        base.replace("(a)", "(a DESC NULLS FIRST)"),
        base.replace("(a)", "(a NULLS LAST)"),
        base.replace("(a)", "(a, a)"),
        base.replace("(a)", "(a int4_ops)"),
        base.replace("(a)", "(a COLLATE \"C\")"),
        base.replace("(a)", "(lower(a))"),
        base.replace("(a)", "((a + 1))"),
        format!("{base} WHERE (a > 1)"),
        format!("{base} INCLUDE (b)"),
        format!("{base} NULLS NOT DISTINCT"),
        format!("{base} WITH (fillfactor='70')"),
        format!("{base};"),
    ] {
        assert!(parse(&invalid).is_none(), "{invalid}");
    }
    assert_eq!(
        replacement_name("orders_customer_lookup"),
        "orders_customer_lookup_ds_replacement"
    );
    let long = "é".repeat(31);
    let name = replacement_name(&long);
    assert!(
        name.len() <= 63 && name.ends_with("_ds_replacement"),
        "{name}"
    );
}

#[test]
fn check_grammar_regenerates_supported_expressions_and_refuses_the_rest() {
    // Each definition is PostgreSQL 16's own `pg_get_constraintdef` output.
    for (native, sql, columns) in [
        (
            "CHECK ((status = ANY (ARRAY['open'::text, 'paid'::text, 'shipped'::text, 'refunded'::text])))",
            "CHECK ((\"status\" = ANY (ARRAY['open'::pg_catalog.text, 'paid'::pg_catalog.text, 'shipped'::pg_catalog.text, 'refunded'::pg_catalog.text])))",
            vec!["status"],
        ),
        (
            "CHECK (((o > 0) AND (o < 100)))",
            "CHECK (((\"o\" > 0) AND (\"o\" < 100)))",
            vec!["o"],
        ),
        (
            "CHECK (((q >= 1) AND (q <= 5)))",
            "CHECK (((\"q\" >= 1) AND (\"q\" <= 5)))",
            vec!["q"],
        ),
        (
            "CHECK ((m > (0.5)::double precision))",
            "CHECK ((\"m\" > (0.5)::double precision))",
            vec!["m"],
        ),
        (
            "CHECK ((c = 'ab'::bpchar))",
            "CHECK ((\"c\" = 'ab'::pg_catalog.bpchar))",
            vec!["c"],
        ),
        (
            "CHECK (((b)::text = ANY ((ARRAY['a'::character varying, 'b'::character varying])::text[])))",
            "CHECK (((\"b\")::pg_catalog.text = ANY ((ARRAY['a'::character varying, 'b'::character varying])::pg_catalog.text[])))",
            vec!["b"],
        ),
        (
            "CHECK ((d >= (0)::numeric))",
            "CHECK ((\"d\" >= (0)::numeric))",
            vec!["d"],
        ),
        (
            "CHECK (((a IS NOT NULL) OR (b IS NULL)))",
            "CHECK (((\"a\" IS NOT NULL) OR (\"b\" IS NULL)))",
            vec!["a", "b"],
        ),
        (
            "CHECK ((NOT (p = 3)))",
            "CHECK ((NOT (\"p\" = 3)))",
            vec!["p"],
        ),
        (
            "CHECK ((d <> ALL (ARRAY[1.5, 2.5])))",
            "CHECK ((\"d\" <> ALL (ARRAY[1.5, 2.5])))",
            vec!["d"],
        ),
        ("CHECK (e)", "CHECK (\"e\")", vec!["e"]),
        (
            "CHECK (((f >= '2020-01-01'::date) AND (i < '2030-01-01 00:00:00+00'::timestamp with time zone)))",
            "CHECK (((\"f\" >= '2020-01-01'::pg_catalog.date) AND (\"i\" < '2030-01-01 00:00:00+00'::timestamp with time zone)))",
            vec!["f", "i"],
        ),
        (
            "CHECK ((\"Mixed Case\" <> ''::text))",
            "CHECK ((\"Mixed Case\" <> ''::pg_catalog.text))",
            vec!["Mixed Case"],
        ),
        (
            "CHECK ((quantity > 0)) NOT VALID",
            "CHECK ((\"quantity\" > 0))",
            vec!["quantity"],
        ),
    ] {
        let def = CheckDefinition::parse(native).unwrap_or_else(|| panic!("{native}"));
        assert_eq!(def.sql(), sql);
        assert_eq!(def.columns(), columns);
        assert_eq!(def.not_valid, native.ends_with("NOT VALID"));
    }
    let deep = format!("CHECK ({}a{})", "(NOT ".repeat(40), ")".repeat(40));
    for refused in [
        "CHECK ((length(a) < 10))",
        "CHECK ((a OPERATOR(public.=) 1))",
        "CHECK ((a ~~ 'x%'::text))",
        "CHECK ((a = 'a\\b'::text))",
        "CHECK ((a = 'x'::public.text))",
        "CHECK ((a = 'x'::citext))",
        "CHECK ((public.f(a) = 1))",
        "CHECK ((a = 1)) NO INHERIT",
        "CHECK ((a = 1));",
        "CHECK ((a = 1) )",
        "CHECK (a = 1)",
        "CHECK ((a  = 1))",
        "CHECK ((a = (SELECT 1)))",
        "CHECK ((a = ANY ((SELECT 1))))",
        "CHECK ((a = 01))",
        "CHECK ((t.a = 1))",
        "EXCLUDE USING gist (a WITH =)",
        deep.as_str(),
    ] {
        assert!(CheckDefinition::parse(refused).is_none(), "{refused}");
    }
    let a = CheckDefinition::parse("CHECK ((p > 0))").unwrap();
    let b = CheckDefinition::parse("CHECK ((p > 0)) NOT VALID").unwrap();
    assert!(a.same_expression(&b) && !a.not_valid && b.not_valid);
}

fn column(name: &str, ty: &str, default: Option<&str>) -> SnapshotColumn {
    SnapshotColumn {
        name: name.into(),
        native_type: ty.into(),
        nullable: true,
        default_expression: default.map(str::to_string),
    }
}
fn required(name: &str, ty: &str) -> SnapshotColumn {
    SnapshotColumn {
        nullable: false,
        ..column(name, ty, None)
    }
}
fn table(name: &str, cols: Vec<SnapshotColumn>) -> SnapshotTable {
    SnapshotTable {
        name: name.into(),
        columns: cols,
        keys: vec![],
        indexes: vec![],
    }
}
fn index(name: &str, column: &str) -> SnapshotIndex {
    SnapshotIndex {
        name: name.into(),
        definition: format!("CREATE INDEX {name} ON s.entries USING btree ({column})"),
        replica_identity: None,
    }
}
fn key(name: &str, kind: SnapshotKeyKind, definition: &str) -> SnapshotKey {
    SnapshotKey {
        name: name.into(),
        kind,
        definition: Some(definition.into()),
    }
}
fn content(tables: Vec<SnapshotTable>) -> SnapshotContent {
    SnapshotContent {
        format_version: 1,
        schema: "s".into(),
        coverage: SnapshotCoverage::CapturedScope,
        tables,
        table_constraints: true,
    }
}
fn kinds(plan: &MigrationPlan) -> Vec<(Step, &str, u32)> {
    plan.steps
        .iter()
        .map(|s| (s.kind, s.object.name.as_str(), s.transaction))
        .collect()
}

/// The `public` tables the PostgreSQL fixtures seed with deliberate drift,
/// using the exact definitions PostgreSQL 16 reports for each target.
fn seeded(development: bool) -> SnapshotContent {
    let mut customers = table(
        "customers",
        vec![
            required("id", "bigint"),
            required("name", "text"),
            required("email", "text"),
            required("credit_limit", "numeric(24,8)"),
            required("joined_at", "timestamp with time zone"),
            column("notes", "text", None),
        ],
    );
    if development {
        customers.columns.push(column("phone", "text", None));
    }
    customers.keys = vec![
        key(
            "customers_email_key",
            SnapshotKeyKind::Unique,
            "UNIQUE (email)",
        ),
        key(
            "customers_pkey",
            SnapshotKeyKind::Primary,
            "PRIMARY KEY (id)",
        ),
    ];
    customers.indexes =
        vec![
        SnapshotIndex {
            name: "customers_email_key".into(),
            definition:
                "CREATE UNIQUE INDEX customers_email_key ON public.customers USING btree (email)"
                    .into(), replica_identity: None,
        },
        SnapshotIndex {
            name: "customers_pkey".into(),
            definition: "CREATE UNIQUE INDEX customers_pkey ON public.customers USING btree (id)"
                .into(), replica_identity: None,
        },
    ];
    let mut orders = table(
        "orders",
        vec![
            required("id", "bigint"),
            required("customer_id", "bigint"),
            required("status", "text"),
            required("placed_at", "timestamp with time zone"),
            required("total", "numeric(18,2)"),
            SnapshotColumn {
                nullable: false,
                ..column("row_version", "integer", Some("1"))
            },
        ],
    );
    let statuses = if development {
        "'open'::text, 'paid'::text, 'shipped'::text, 'refunded'::text"
    } else {
        "'open'::text, 'paid'::text, 'shipped'::text"
    };
    orders.keys = vec![
        key(
            "orders_customer_id_fkey",
            SnapshotKeyKind::Foreign,
            "FOREIGN KEY (customer_id) REFERENCES public.customers(id)",
        ),
        key("orders_pkey", SnapshotKeyKind::Primary, "PRIMARY KEY (id)"),
        key(
            "orders_status_check",
            SnapshotKeyKind::Check,
            &format!("CHECK ((status = ANY (ARRAY[{statuses}])))"),
        ),
    ];
    orders.indexes = vec![
        SnapshotIndex {
            name: "orders_customer_lookup".into(),
            definition: format!(
                "CREATE INDEX orders_customer_lookup ON public.orders USING btree ({})",
                if development {
                    "customer_id, placed_at DESC"
                } else {
                    "customer_id"
                }
            ),
            replica_identity: None,
        },
        SnapshotIndex {
            name: "orders_pkey".into(),
            definition: "CREATE UNIQUE INDEX orders_pkey ON public.orders USING btree (id)".into(),
            replica_identity: None,
        },
    ];
    let mut capture = content(vec![customers, orders]);
    capture.schema = "public".into();
    capture
}

#[test]
fn seeded_development_drift_promotes_to_staging_and_leaves_no_difference() {
    let (dev, staging) = (seeded(true), seeded(false));
    let pair = Comparison::new("dev".into(), "staging".into(), dev.clone(), staging).unwrap();
    let plan = pair.migration_plan().unwrap();
    assert!(plan.omissions.is_empty(), "{:?}", plan.omissions);
    assert_eq!(
        kinds(&plan),
        [
            (Step::DropCheck, "orders_status_check", 1),
            (Step::AddColumn, "phone", 1),
            (Step::BuildReplacementIndex, "orders_customer_lookup", 1),
            (Step::DropIndex, "orders_customer_lookup", 1),
            (Step::RenameIndex, "orders_customer_lookup", 1),
            (Step::AddCheck, "orders_status_check", 1),
            (Step::ValidateCheck, "orders_status_check", 2),
        ]
    );
    let deps: Vec<_> = plan.steps.iter().map(|s| s.depends_on.clone()).collect();
    assert_eq!(
        deps,
        [
            vec![],
            vec![],
            vec![],
            vec![3],
            vec![3, 4],
            vec![1],
            vec![6]
        ]
    );
    let destructive: Vec<_> = plan
        .steps
        .iter()
        .filter(|s| s.risk.destructive)
        .map(|s| s.number)
        .collect();
    assert_eq!(destructive, [1, 4]);
    // Every main-transaction step on orders holds ACCESS EXCLUSIVE from the start.
    for s in &plan.steps[..6] {
        assert_eq!(s.risk.blocking, Blocking::ReadsAndWrites, "{}", s.number);
    }
    assert!(
        plan.steps[2]
            .lock
            .contains("Another step in this transaction")
    );
    assert_eq!(plan.steps[2].risk.data, Data::Scans);
    assert_eq!(plan.steps[5].risk.data, Data::None);
    assert_eq!(
        plan.steps[6].risk,
        MigrationRisk {
            blocking: Blocking::SchemaChanges,
            data: Data::Validates,
            destructive: false
        }
    );
    assert_eq!(
        plan.sql,
        r#"BEGIN;

ALTER TABLE ONLY "public"."orders"
  DROP CONSTRAINT "orders_status_check";

ALTER TABLE ONLY "public"."customers"
  ADD COLUMN "phone" pg_catalog.text;

CREATE INDEX "orders_customer_lookup_ds_replacement"
  ON "public"."orders" USING btree ("customer_id", "placed_at" DESC);

DROP INDEX "public"."orders_customer_lookup";

ALTER INDEX "public"."orders_customer_lookup_ds_replacement"
  RENAME TO "orders_customer_lookup";

ALTER TABLE ONLY "public"."orders"
  ADD CONSTRAINT "orders_status_check" CHECK (("status" = ANY (ARRAY['open'::pg_catalog.text, 'paid'::pg_catalog.text, 'shipped'::pg_catalog.text, 'refunded'::pg_catalog.text]))) NOT VALID;

COMMIT;

-- Runs after the first transaction commits. A failed validation leaves the constraint NOT VALID.
BEGIN;

ALTER TABLE ONLY "public"."orders"
  VALIDATE CONSTRAINT "orders_status_check";

COMMIT;"#
    );
    let expected = pair.expected_migration_target(&plan).unwrap();
    let after = Comparison::new("dev".into(), "after".into(), dev, expected.clone()).unwrap();
    assert_eq!(after.page(None, 0).items, []);
    let verified = pair.migration_verification(&plan, &expected).unwrap();
    assert!(verified.expected && !verified.original);
}

#[test]
fn seeded_staging_definitions_demote_development_with_destructive_steps() {
    let (dev, staging) = (seeded(true), seeded(false));
    let pair = Comparison::new("staging".into(), "dev".into(), staging.clone(), dev).unwrap();
    let plan = pair.migration_plan().unwrap();
    assert!(plan.omissions.is_empty(), "{:?}", plan.omissions);
    assert_eq!(
        kinds(&plan),
        [
            (Step::DropCheck, "orders_status_check", 1),
            (Step::DropColumn, "phone", 1),
            (Step::BuildReplacementIndex, "orders_customer_lookup", 1),
            (Step::DropIndex, "orders_customer_lookup", 1),
            (Step::RenameIndex, "orders_customer_lookup", 1),
            (Step::AddCheck, "orders_status_check", 1),
            (Step::ValidateCheck, "orders_status_check", 2),
        ]
    );
    assert!(plan.steps[1].sql.ends_with("DROP COLUMN \"phone\";"));
    assert!(plan.steps[1].risk.destructive);
    let expected = pair.expected_migration_target(&plan).unwrap();
    let after = Comparison::new("staging".into(), "after".into(), staging, expected).unwrap();
    assert_eq!(after.page(None, 0).items, []);
}

#[test]
fn the_replica_identity_index_is_never_dropped_or_replaced() {
    let marked = |mut capture: SnapshotContent| {
        let orders = capture
            .tables
            .iter_mut()
            .find(|t| t.name == "orders")
            .unwrap();
        let lookup = orders
            .indexes
            .iter_mut()
            .find(|i| i.name == "orders_customer_lookup")
            .unwrap();
        lookup.replica_identity = Some(true);
        capture
    };
    // Replacing the changed index would drop the replica identity.
    let pair = Comparison::new(
        "dev".into(),
        "staging".into(),
        seeded(true),
        marked(seeded(false)),
    )
    .unwrap();
    let plan = pair.migration_plan().unwrap();
    assert!(
        !plan
            .steps
            .iter()
            .any(|s| s.object.name == "orders_customer_lookup")
    );
    assert!(!plan.sql.contains("orders_customer_lookup"));
    let refused = plan
        .omissions
        .iter()
        .find(|o| o.observation.object.name == "orders_customer_lookup")
        .unwrap();
    assert!(
        refused.reason.contains("replica identity"),
        "{}",
        refused.reason
    );
    // The other differences are still planned.
    assert!(plan.steps.iter().any(|s| s.kind == Step::AddColumn));
    // A target-only replica identity index is not dropped either.
    let mut source = table("entries", vec![column("id", "integer", None)]);
    source.indexes.push(index("entries_id", "id"));
    let mut target = source.clone();
    target.indexes.push(index("entries_identity", "id"));
    target.indexes[1].replica_identity = Some(true);
    let pair = Comparison::new(
        "l".into(),
        "r".into(),
        content(vec![source.clone()]),
        content(vec![target.clone()]),
    )
    .unwrap();
    let plan = pair.migration_plan().unwrap();
    assert!(plan.steps.is_empty());
    assert!(
        plan.omissions[0]
            .reason
            .contains("REPLICA IDENTITY USING INDEX")
    );
    // The same unmarked index is an ordinary destructive drop.
    target.indexes[1].replica_identity = None;
    let pair = Comparison::new(
        "l".into(),
        "r".into(),
        content(vec![source]),
        content(vec![target]),
    )
    .unwrap();
    let plan = pair.migration_plan().unwrap();
    assert_eq!(kinds(&plan), [(Step::DropIndex, "entries_identity", 1)]);
}

#[test]
fn validation_only_plans_run_in_one_transaction_with_a_weaker_lock() {
    let mut source = table("entries", vec![column("qty", "integer", None)]);
    source.keys.push(key(
        "qty_positive",
        SnapshotKeyKind::Check,
        "CHECK ((qty > 0))",
    ));
    let mut target = source.clone();
    target.keys[0].definition = Some("CHECK ((qty > 0)) NOT VALID".into());
    let pair = Comparison::new(
        "l".into(),
        "r".into(),
        content(vec![source.clone()]),
        content(vec![target]),
    )
    .unwrap();
    let plan = pair.migration_plan().unwrap();
    assert_eq!(kinds(&plan), [(Step::ValidateCheck, "qty_positive", 1)]);
    assert_eq!(plan.steps[0].risk.blocking, Blocking::SchemaChanges);
    assert!(plan.steps[0].lock.starts_with("SHARE UPDATE EXCLUSIVE"));
    assert!(!plan.sql.contains("-- Runs after"));
    let expected = pair.expected_migration_target(&plan).unwrap();
    assert_eq!(expected.tables[0], source);
    // A target that already validated the expression is never weakened.
    let mut weaker = source.clone();
    weaker.keys[0].definition = Some("CHECK ((qty > 0)) NOT VALID".into());
    let pair = Comparison::new(
        "l".into(),
        "r".into(),
        content(vec![weaker]),
        content(vec![source]),
    )
    .unwrap();
    let plan = pair.migration_plan().unwrap();
    assert!(plan.steps.is_empty());
    assert!(plan.omissions[0].reason.contains("already validated"));
}

#[test]
fn additions_defaults_drops_and_unique_indexes_cover_every_supported_shape() {
    let mut source = table(
        "entries",
        vec![
            column("id", "bigint", None),
            column("label", "text", Some("'none'::text")),
            column("legacy_default", "integer", None),
            SnapshotColumn {
                nullable: false,
                ..column("active", "boolean", Some("true"))
            },
            column(
                "code",
                "character varying(12)",
                Some("'n/a'::character varying"),
            ),
            column("ratio", "double precision", Some("'-0.5'::numeric")),
            column("born", "date", None),
            column("token", "uuid", None),
        ],
    );
    source.indexes = vec![SnapshotIndex {
        name: "entries_code_born".into(),
        definition: "CREATE UNIQUE INDEX entries_code_born ON s.entries USING btree (code, born DESC NULLS LAST)".into(), replica_identity: None,
    }];
    let mut target = table(
        "entries",
        vec![
            column("id", "bigint", None),
            column("label", "text", Some("'unset'::text")),
            column("legacy_default", "integer", Some("7")),
            column("obsolete", "jsonb", None),
        ],
    );
    target.indexes = vec![index("entries_stale", "id")];
    let pair = Comparison::new(
        "l".into(),
        "r".into(),
        content(vec![source.clone()]),
        content(vec![target]),
    )
    .unwrap();
    let plan = pair.migration_plan().unwrap();
    assert!(plan.omissions.is_empty(), "{:?}", plan.omissions);
    assert_eq!(
        kinds(&plan),
        [
            (Step::DropIndex, "entries_stale", 1),
            (Step::DropColumn, "obsolete", 1),
            (Step::AddColumn, "active", 1),
            (Step::AddColumn, "code", 1),
            (Step::AddColumn, "ratio", 1),
            (Step::AddColumn, "born", 1),
            (Step::AddColumn, "token", 1),
            (Step::SetDefault, "label", 1),
            (Step::DropDefault, "legacy_default", 1),
            (Step::CreateIndex, "entries_code_born", 1),
        ]
    );
    let sql: Vec<_> = plan.steps.iter().map(|s| s.sql.as_str()).collect();
    assert!(
        sql[2].ends_with("ADD COLUMN \"active\" boolean DEFAULT true NOT NULL;"),
        "{}",
        sql[2]
    );
    assert!(
        sql[3].ends_with(
            "ADD COLUMN \"code\" character varying(12) DEFAULT 'n/a'::character varying;"
        )
    );
    assert!(sql[4].ends_with("ADD COLUMN \"ratio\" double precision DEFAULT '-0.5'::numeric;"));
    assert!(sql[6].ends_with("ADD COLUMN \"token\" pg_catalog.uuid;"));
    assert!(sql[7].ends_with("SET DEFAULT 'none'::pg_catalog.text;"));
    assert!(sql[8].ends_with("ALTER COLUMN \"legacy_default\" DROP DEFAULT;"));
    assert_eq!(
        sql[9],
        "CREATE UNIQUE INDEX \"entries_code_born\"\n  ON \"s\".\"entries\" USING btree (\"code\", \"born\" DESC NULLS LAST);"
    );
    assert_eq!(plan.steps[9].depends_on, [4, 6]);
    assert!(plan.steps[9].effect.contains("duplicate keys"));
    let destructive: Vec<_> = plan
        .steps
        .iter()
        .filter(|s| s.risk.destructive)
        .map(|s| s.number)
        .collect();
    assert_eq!(destructive, [1, 2]);
    assert!(!plan.sql.contains("-- Runs after"));
    let expected = pair.expected_migration_target(&plan).unwrap();
    let after =
        Comparison::new("l".into(), "after".into(), content(vec![source]), expected).unwrap();
    assert_eq!(after.page(None, 0).items, []);
}

#[test]
fn unsupported_differences_are_listed_with_reasons_and_remain_after_applying() {
    let mut source = table(
        "entries",
        vec![
            column("id", "bigint", None),
            column("payload", "bytea", None),
            required("strict", "integer"),
        ],
    );
    source.keys = vec![
        key(
            "entries_fn_check",
            SnapshotKeyKind::Check,
            "CHECK ((length(name) < 10))",
        ),
        key("entries_id_key", SnapshotKeyKind::Unique, "UNIQUE (id)"),
        key("entries_pkey", SnapshotKeyKind::Primary, "PRIMARY KEY (id)"),
    ];
    source.indexes = vec![
        SnapshotIndex {
            name: "entries_id_key".into(),
            definition: "CREATE UNIQUE INDEX entries_id_key ON s.entries USING btree (id)".into(),
            replica_identity: None,
        },
        SnapshotIndex {
            name: "entries_lower".into(),
            definition: "CREATE INDEX entries_lower ON s.entries USING btree (lower(id::text))"
                .into(),
            replica_identity: None,
        },
        SnapshotIndex {
            name: "entries_pkey".into(),
            definition: "CREATE UNIQUE INDEX entries_pkey ON s.entries USING btree (id)".into(),
            replica_identity: None,
        },
    ];
    let mut target = table(
        "entries",
        vec![column("id", "bigint", None), column("kept", "text", None)],
    );
    target.indexes = vec![index("kept_lookup", "kept")];
    let pair = Comparison::new(
        "l".into(),
        "r".into(),
        content(vec![source.clone()]),
        content(vec![target]),
    )
    .unwrap();
    let plan = pair.migration_plan().unwrap();
    assert_eq!(kinds(&plan), [(Step::DropIndex, "kept_lookup", 1)]);
    for (name, fragment) in [
        ("payload", "supported built-in type"),
        ("strict", "preceding required column"),
        ("kept", "may refer to this column"),
        ("entries_fn_check", "outside the supported forms"),
        ("entries_id_key", "UNIQUE or EXCLUDE"),
        ("entries_pkey", "primary key"),
        ("entries_lower", "outside the supported B-tree forms"),
    ] {
        assert!(
            plan.omissions
                .iter()
                .any(|o| o.observation.object.name == name && o.reason.contains(fragment)),
            "{name}: {fragment}"
        );
    }
    let indexes: Vec<_> = plan
        .omissions
        .iter()
        .filter(|o| o.observation.object.kind == Kind::Index)
        .map(|o| (o.observation.object.name.as_str(), o.reason.as_str()))
        .collect();
    assert!(
        indexes.contains(&("entries_id_key", KEY_INDEX))
            && indexes.contains(&("entries_pkey", KEY_INDEX))
    );
    let unique = plan
        .omissions
        .iter()
        .find(|o| {
            o.observation.object.name == "entries_id_key" && o.observation.object.kind == Kind::Key
        })
        .unwrap();
    assert_eq!(unique.key_kind, Some(SnapshotKeyKind::Unique));
    // After the planned drop, a new comparison reports exactly the omitted differences.
    let expected = pair.expected_migration_target(&plan).unwrap();
    let after =
        Comparison::new("l".into(), "after".into(), content(vec![source]), expected).unwrap();
    let remaining: Vec<_> = after
        .page(None, 0)
        .items
        .into_iter()
        .map(|o| o.object)
        .collect();
    let mut omitted: Vec<_> = plan
        .omissions
        .iter()
        .map(|o| o.observation.object.clone())
        .collect();
    omitted.sort();
    assert_eq!(remaining, omitted);
}

#[test]
fn one_sided_table_constraint_knowledge_limits_planning() {
    let mut source = table("entries", vec![column("qty", "integer", None)]);
    source.keys.push(key(
        "qty_positive",
        SnapshotKeyKind::Check,
        "CHECK ((qty > 0))",
    ));
    let mut older = content(vec![table("entries", vec![column("qty", "integer", None)])]);
    older.table_constraints = false;
    let pair = Comparison::new(
        "l".into(),
        "r".into(),
        content(vec![source.clone()]),
        older.clone(),
    )
    .unwrap();
    assert_eq!(pair.uncertain_count(), 1);
    assert!(pair.migration_plan().is_none());
    // Two captures that both predate constraint capture still compare their keys.
    let mut legacy = content(vec![table("entries", vec![column("qty", "integer", None)])]);
    legacy.table_constraints = false;
    let pair = Comparison::new("l".into(), "r".into(), legacy, older).unwrap();
    assert_eq!(pair.uncertain_count(), 0);
}

#[test]
fn omission_reasons_preserve_position_dependency_default_and_schema_name_evidence() {
    let mut source = table(
        "entries",
        vec![
            column("inside", "integer", None),
            column("a", "integer", Some("1")),
            column("b", "integer", None),
            column("counter", "bigint", Some("'9223372036854775807'::bigint")),
            column("id", "integer", Some("2")),
            column("append", "smallint", None),
            column("unsupported", "bytea", None),
            column("after", "integer", None),
        ],
    );
    for (name, col) in [
        ("inside_lookup", "inside"),
        ("accepted", "append"),
        ("skipped", "after"),
        ("occupied", "a"),
        ("reserved", "b"),
    ] {
        source.indexes.push(index(name, col));
    }
    let mut target = table(
        "entries",
        vec![
            column("b", "integer", None),
            column("a", "integer", Some("2")),
            column("counter", "bigint", None),
            column("id", "integer", Some("GENERATED BY DEFAULT AS IDENTITY")),
            column("target_only", "text", None),
        ],
    );
    target.indexes.push(index("unrelated", "id"));
    let mut sibling = table("occupied", vec![column("x", "integer", None)]);
    sibling.indexes.push(SnapshotIndex {
        name: "reserved".into(),
        definition: "CREATE INDEX reserved ON s.occupied USING btree (x)".into(),
        replica_identity: None,
    });
    let pair = Comparison::new(
        "l".into(),
        "r".into(),
        content(vec![source, sibling.clone()]),
        content(vec![target, sibling]),
    )
    .unwrap();
    let plan = pair.migration_plan().unwrap();
    let proposed: Vec<_> = plan
        .steps
        .iter()
        .map(|step| step.object.name.as_str())
        .collect();
    assert_eq!(
        proposed,
        ["unrelated", "target_only", "append", "counter", "accepted"]
    );
    assert_eq!(plan.steps[4].depends_on, vec![3]);
    assert!(
        plan.steps[3]
            .sql
            .ends_with("SET DEFAULT '9223372036854775807'::pg_catalog.int8;")
    );
    for (name, fragment) in [
        ("a", "relative order"),
        ("id", "generation clause"),
        ("inside", "reference order"),
        ("after", "preceding"),
        ("skipped", "accepted creation"),
        ("inside_lookup", "accepted creation"),
        ("occupied", "belongs to"),
        ("reserved", "belongs to"),
    ] {
        assert!(
            plan.omissions
                .iter()
                .any(|o| o.observation.object.name == name && o.reason.contains(fragment)),
            "{name}: {fragment}"
        );
    }
}

#[test]
fn each_emitted_identifier_must_be_visible_in_exact_sql() {
    let visible = [
        "Départ",
        "Order \"Lines\"",
        "Menge 数",
        "Emplacement",
        "Créneau",
        "Rang",
        "Après",
    ];
    // Each case replaces exactly one identifier. Every column and index still has
    // typed evidence and both index definitions use native PostgreSQL quoting.
    let plan_for = |names: [&str; 7]| {
        let [
            schema,
            table_name,
            default_col,
            added_col,
            index_added,
            index_existing,
            following,
        ] = names;
        let sql_index = |name: &str, col: &str| SnapshotIndex {
            name: name.into(),
            definition: format!(
                "CREATE INDEX {} ON {}.{} USING btree ({})",
                quoted(name),
                quoted(schema),
                quoted(table_name),
                quoted(col)
            ),
            replica_identity: None,
        };
        let mut source = table(
            table_name,
            vec![
                column(default_col, "integer", Some("1")),
                column(added_col, "smallint", None),
                column(following, "smallint", None),
            ],
        );
        source.indexes = vec![
            sql_index(index_added, added_col),
            sql_index(index_existing, default_col),
        ];
        let target = table(table_name, vec![column(default_col, "integer", Some("2"))]);
        let saved = |t| {
            let mut capture = content(vec![t]);
            capture.schema = schema.into();
            capture
        };
        let pair = Comparison::new("l".into(), "r".into(), saved(source), saved(target)).unwrap();
        let plan = pair.migration_plan().unwrap();
        for omitted in &plan.omissions {
            assert!(
                pair.detail(&omitted.observation.object)
                    .unwrap()
                    .reference
                    .is_some()
            );
        }
        plan
    };
    let normal = plan_for(visible);
    assert_eq!(normal.steps.len(), 5);
    assert!(normal.sql.contains(r#""Départ"."Order ""Lines""""#));
    for (position, unsafe_name, remaining) in [
        (0, "schema\u{202e}", 0), // bidi override
        (1, "table\n", 0),
        (2, "field\u{00a0}", 3), // also rejects an index on an existing hidden name
        (3, "column\u{200b}", 2), // the next append and dependent index lose their producer
        (4, "index\u{2028}", 4),
        (5, "index\u{2029}", 4),
        (6, "trailing\u{e0001}", 4), // non-BMP format character
    ] {
        let mut names = visible;
        names[position] = unsafe_name;
        let plan = plan_for(names);
        assert_eq!(plan.steps.len(), remaining, "identifier {position}");
        assert_eq!(plan.steps.len() + plan.omissions.len(), 5);
        assert!(!plan.sql.contains(unsafe_name));
        assert!(plan.omissions.iter().any(|item| item.reason == HIDDEN_NAME));
    }
}

#[test]
fn fresh_observation_compares_exact_planned_effects_omissions_and_unexpected_changes() {
    let mut source = table(
        "entries",
        vec![
            column("quantity", "integer", Some("1")),
            column("slot", "smallint", None),
        ],
    );
    source.indexes.push(index("slot_lookup", "slot"));
    let untouched = table("extras", vec![column("note", "text", None)]);
    let original = content(vec![
        table(
            "entries",
            vec![
                column("quantity", "integer", Some("2")),
                column("legacy", "bytea", None),
            ],
        ),
        untouched.clone(),
    ]);
    let pair = Comparison::new(
        "desired".into(),
        "baseline".into(),
        content(vec![source]),
        original.clone(),
    )
    .unwrap();
    let plan = pair.migration_plan().unwrap();
    let expected = pair.expected_migration_target(&plan).unwrap();
    assert_eq!(
        expected.tables[0]
            .columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec!["quantity", "slot"]
    );
    let correct = pair.migration_verification(&plan, &expected).unwrap();
    assert!(correct.expected && !correct.original);
    assert_eq!(
        correct
            .rows
            .iter()
            .filter(|r| r.state == VerifiedState::Expected)
            .count(),
        4
    );
    assert_eq!(
        correct
            .rows
            .iter()
            .filter(|r| r.state == VerifiedState::Unchanged)
            .count(),
        1
    );
    let old = pair.migration_verification(&plan, &original).unwrap();
    assert!(old.original && !old.expected);
    assert_eq!(
        old.rows
            .iter()
            .filter(|r| r.state == VerifiedState::Original)
            .count(),
        4
    );
    let mut mixed = expected.clone();
    mixed.tables[0].columns[0].default_expression = Some("7".into());
    mixed.tables[1].columns[0].native_type = "integer".into();
    mixed
        .tables
        .push(table("unplanned", vec![column("id", "integer", None)]));
    let result = pair.migration_verification(&plan, &mixed).unwrap();
    assert!(!result.expected && !result.original);
    let findings = |name: &str, section, state| {
        result
            .rows
            .iter()
            .any(|r| r.object.name == name && r.section == section && r.state == state)
    };
    assert!(findings(
        "quantity",
        VerificationSection::Planned,
        VerifiedState::Different
    ));
    assert!(findings(
        "extras",
        VerificationSection::Omitted,
        VerifiedState::Different
    ));
    assert!(findings(
        "unplanned",
        VerificationSection::Additional,
        VerifiedState::Different
    ));
    mixed.coverage = SnapshotCoverage::Limited;
    assert!(pair.migration_verification(&plan, &mixed).is_none());
}

#[test]
fn a_validation_that_did_not_commit_is_reported_as_a_planned_difference() {
    let (dev, staging) = (seeded(true), seeded(false));
    let pair = Comparison::new("dev".into(), "staging".into(), dev, staging).unwrap();
    let plan = pair.migration_plan().unwrap();
    let mut observed = pair.expected_migration_target(&plan).unwrap();
    let check = observed.tables[1]
        .keys
        .iter_mut()
        .find(|k| k.name == "orders_status_check")
        .unwrap();
    check.definition.as_mut().unwrap().push_str(" NOT VALID");
    let result = pair.migration_verification(&plan, &observed).unwrap();
    assert!(!result.expected && !result.original);
    let differing: Vec<_> = result
        .rows
        .iter()
        .filter(|r| r.state != VerifiedState::Expected)
        .map(|r| (r.object.name.as_str(), r.section))
        .collect();
    // Each step on the constraint shares its object, so all of them report it.
    assert!(
        differing
            .iter()
            .all(|(n, s)| *n == "orders_status_check" && *s == VerificationSection::Planned)
    );
    assert!(
        result
            .rows
            .iter()
            .any(|r| r.object.name == "phone" && r.state == VerifiedState::Expected)
    );
}

#[test]
fn each_transaction_outcome_is_read_from_the_objects_it_changes() {
    use ObservedTransaction::{Committed, NotCommitted, Undetermined};
    let (dev, staging) = (seeded(true), seeded(false));
    let pair = Comparison::new("dev".into(), "staging".into(), dev, staging.clone()).unwrap();
    let plan = pair.migration_plan().unwrap();
    let both = pair.expected_migration_target(&plan).unwrap();
    let observe = |content: &SnapshotContent| pair.observed_transactions(&plan, content).unwrap();
    assert_eq!(observe(&both), [Committed, Committed]);
    assert_eq!(observe(&staging), [NotCommitted, NotCommitted]);
    // The main transaction committed. Validation did not, so the constraint is NOT VALID.
    let mut main_only = both.clone();
    let definition = |content: &SnapshotContent| {
        let orders = content.tables.iter().find(|t| t.name == "orders").unwrap();
        let key = orders.keys.iter().find(|k| k.name == "orders_status_check");
        key.unwrap().definition.clone().unwrap()
    };
    let validated = definition(&both);
    let orders = main_only
        .tables
        .iter_mut()
        .find(|t| t.name == "orders")
        .unwrap();
    let key = orders
        .keys
        .iter_mut()
        .find(|k| k.name == "orders_status_check");
    key.unwrap().definition = Some(format!("{validated} NOT VALID"));
    assert_eq!(observe(&main_only), [Committed, NotCommitted]);
    // An unrelated change elsewhere does not hide either outcome.
    let mut unrelated = main_only.clone();
    unrelated.tables[0].columns[0].default_expression = Some("'x'::text".into());
    assert_eq!(observe(&unrelated), [Committed, NotCommitted]);
    // Another expression in place of the validated constraint establishes nothing about validation.
    let mut replaced = both.clone();
    let orders = replaced
        .tables
        .iter_mut()
        .find(|t| t.name == "orders")
        .unwrap();
    let key = orders
        .keys
        .iter_mut()
        .find(|k| k.name == "orders_status_check");
    key.unwrap().definition = Some("CHECK ((status = ANY (ARRAY['open'::text]))) NOT VALID".into());
    assert_eq!(observe(&replaced), [Undetermined, Undetermined]);
}

#[test]
fn validation_binds_to_the_reviewed_expression_through_the_grammar() {
    let (dev, staging) = (seeded(true), seeded(false));
    let pair = Comparison::new("dev".into(), "staging".into(), dev, staging).unwrap();
    let plan = pair.migration_plan().unwrap();
    let reviewed = "CHECK ((status = ANY (ARRAY['open'::text, 'paid'::text, 'shipped'::text, 'refunded'::text])))";
    for s in &plan.steps {
        let expected = (s.kind == Step::ValidateCheck).then_some(reviewed);
        assert_eq!(s.definition.as_deref(), expected, "{}", s.number);
    }
    let live = format!("{reviewed} NOT VALID");
    assert!(pending_validation_matches(reviewed, &live));
    // Validated already, a different expression, a different column spelling,
    // or text outside the grammar never matches.
    assert!(!pending_validation_matches(reviewed, reviewed));
    assert!(!pending_validation_matches(
        reviewed,
        "CHECK ((status = ANY (ARRAY['open'::text, 'paid'::text]))) NOT VALID"
    ));
    assert!(!pending_validation_matches(
        reviewed,
        &live.replace("(status", "(\"Status\"")
    ));
    assert!(!pending_validation_matches(&live, &live));
    assert!(!pending_validation_matches(
        reviewed,
        "CHECK ((lower(status) = 'open'::text)) NOT VALID"
    ));
    // A validation-only plan carries the reference expression too.
    let mut source = table("entries", vec![column("qty", "integer", None)]);
    source.keys.push(key(
        "qty_positive",
        SnapshotKeyKind::Check,
        "CHECK ((qty > 0))",
    ));
    let mut target = source.clone();
    target.keys[0].definition = Some("CHECK ((qty > 0)) NOT VALID".into());
    let pair = Comparison::new(
        "l".into(),
        "r".into(),
        content(vec![source]),
        content(vec![target]),
    )
    .unwrap();
    let plan = pair.migration_plan().unwrap();
    assert_eq!(
        plan.steps[0].definition.as_deref(),
        Some("CHECK ((qty > 0))")
    );
}
