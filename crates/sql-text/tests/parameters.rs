use datastratum_sql_text::{Error, Scope, Statement, plan, validate_format};

fn whole(text: &str) -> Vec<Statement> {
    plan(text, 0, 0, Scope::All).unwrap()
}

fn units(text: &str, byte: usize) -> u32 {
    text[..byte].encode_utf16().count() as u32
}

#[test]
fn stable_written_keys_get_independent_dense_slots_in_each_statement() {
    let original = "SELECT :Name::int, $43::text, :Name, $1, :name, :_a2, :select;\r\nVALUES ($1), (:Name), ($43);";
    let statements = whole(original);
    assert_eq!(
        statements[0].parameters(),
        [":Name", "$43", "$1", ":name", ":_a2", ":select"]
    );
    assert_eq!(
        statements[0].sql(),
        "SELECT $1::int, $2::text, $1, $3, $4, $5, $6;"
    );
    assert_eq!(statements[1].parameters(), ["$1", ":Name", "$43"]);
    assert_eq!(statements[1].sql(), "\r\nVALUES ($1), ($2), ($3);");
    assert_eq!(
        statements
            .iter()
            .map(Statement::source_sql)
            .collect::<String>(),
        original
    );
    assert_eq!(whole("SELECT:x::text")[0].sql(), "SELECT $1::text");
}

#[test]
fn native_quotes_identifiers_comments_and_sql_bodies_protect_their_contents() {
    let query = r#"SELECT ':missing $4', E'quote\' :hidden $25', "$9:id", $tag$:x $8; $tag$, col$9, :id /* :z $4 /* :a */ */ -- :late $5
"#;
    let statement = &whole(query)[0];
    assert_eq!(statement.parameters(), [":id"]);
    assert_eq!(statement.sql(), query.replace(", :id ", ", $1 "));
    for utility in [
        "PREPARE ds(int) AS SELECT $1::int",
        "EXECUTE ds($8)",
        "CREATE FUNCTION f(int) RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT $1::int; END",
        "CREATE PROCEDURE p(int) LANGUAGE sql AS $$ SELECT $1, ':x' $$",
        "CREATE RULE r AS ON INSERT TO t DO ALSO (SELECT $3; SELECT 2)",
        "EXPLAIN SELECT $7",
        "DO $p$ BEGIN RAISE NOTICE ':name $7'; END $p$",
    ] {
        let q = &whole(utility)[0];
        assert!(q.parameters().is_empty(), "{utility}");
        assert_eq!(q.sql(), utility);
    }
    for utility in [
        "PREPARE ds(int) AS SELECT :x",
        "CREATE VIEW v AS SELECT :x",
        "EXECUTE ds(:x)",
    ] {
        assert!(plan(utility, 0, 0, Scope::All).is_err(), "{utility}");
    }
}

#[test]
fn native_slices_json_separators_casts_and_named_argument_syntax_remain_in_mixed_queries() {
    let original = "SELECT a[:upper], a[low:high], a[1: :top], a[(:index)], ARRAY[:element], json_object('a':field, 'b' VALUE :json_value), fn(arg := :arg), :tail::integer FROM t";
    let expected = "SELECT a[:upper], a[low:high], a[1: $1], a[($2)], ARRAY[$3], json_object('a':field, 'b' VALUE $4), fn(arg := $5), $6::integer FROM t";
    let q = &whole(original)[0];
    assert_eq!(
        q.parameters(),
        [":top", ":index", ":element", ":json_value", ":arg", ":tail"]
    );
    assert_eq!(q.sql(), expected);
    let native =
        "SELECT a[:upper], a[low:high], json_object('key':field), fn(arg := 5), id::integer FROM t";
    let q = &whole(native)[0];
    assert!(q.parameters().is_empty());
    assert_eq!(q.sql(), native);

    let qualified = "SELECT t.array[:upper], a[t.then:upper], json_object(t.else:field), :x FROM t";
    let q = &whole(qualified)[0];
    assert_eq!(q.parameters(), [":x"]);
    assert_eq!(q.sql(), qualified.replace(", :x FROM", ", $1 FROM"));
}

#[test]
fn selected_original_ranges_and_server_error_offsets_survive_variable_length_rewrites() {
    let original = "SELECT :unused FROM ;\r\n/* 🎵 */ SELECT '💾', :long_parameter::int, $65535, absent_column;\r\nSELECT :unselected";
    let start = original.find("/*").unwrap();
    let end = original.find(";\r\nSELECT :unselected").unwrap() + 1;
    let selection = plan(
        original,
        units(original, start),
        units(original, end),
        Scope::Selection,
    )
    .unwrap();
    let statement = &selection[0];
    assert_eq!(selection.len(), 1);
    assert_eq!(statement.parameters(), [":long_parameter", "$65535"]);
    assert_eq!(statement.source_sql(), &original[start..end]);
    assert_eq!(statement.bytes, start..end);
    assert_eq!(statement.from, units(original, start));
    assert_eq!(statement.to, units(original, end));
    assert_eq!((statement.start_line, statement.end_line), (2, 2));
    for (generated, authored) in [
        ("$1", ":long_parameter"),
        ("$2", "$65535"),
        ("absent_column", "absent_column"),
    ] {
        let byte = statement.sql().find(generated).unwrap();
        let server_position = statement.sql()[..byte].chars().count() as u32 + 1;
        assert_eq!(
            statement.error_offset(server_position),
            Some(units(original, original.find(authored).unwrap()))
        );
    }
    assert_eq!(
        statement.error_offset(statement.sql().chars().count() as u32 + 1),
        Some(statement.to)
    );
    let caret = units(original, original.find(":long_parameter").unwrap() + 3);
    let current = plan(original, caret, caret, Scope::Statement).unwrap();
    assert_eq!(current[0].parameters(), statement.parameters());
    assert_eq!(plan(original, 0, 0, Scope::All).unwrap_err(), Error::Syntax);
    assert!(plan(original, caret, units(original, end), Scope::Selection).is_err());
}

#[test]
fn occurrence_hints_use_the_original_utf16_key_and_never_shorten_a_complex_cast() {
    let original = "SELECT 0;\r\n/* 💾 :skip */ SELECT :Amount::NuMeRiC, $9 /* :skip */ ::int8,
        :Amount::numeric(18,2), $9::pg_catalog.int8, :Amount::\"numeric\", $9::text[],
        :Amount::timestamp without time zone, (:Amount)::int, $9::text::jsonb,
        $tag$${:unbound}$tag$, $9::int ARRAY, :status::text";
    let start = original.find("/*").unwrap();
    let planned = plan(
        original,
        units(original, start),
        units(original, original.len()),
        Scope::Selection,
    )
    .unwrap();
    let statement = &planned[0];
    let expected = [
        (":Amount", Some("NuMeRiC")),
        ("$9", Some("int8")),
        (":Amount", None),
        ("$9", None),
        (":Amount", None),
        ("$9", None),
        (":Amount", None),
        (":Amount", None),
        ("$9", Some("text")),
        ("$9", None),
        (":status", Some("text")),
    ];
    let occurrences = statement.parameter_occurrences();
    assert_eq!(occurrences.len(), expected.len());
    let mut next = start;
    for (occurrence, (key, cast)) in occurrences.iter().zip(expected) {
        let authored = next + original[next..].find(key).unwrap();
        assert_eq!(occurrence.from, units(original, authored));
        next = authored + key.len();
        assert_eq!(occurrence.to, units(original, next));
        assert_eq!(statement.parameters()[occurrence.index], key);
        assert_eq!(occurrence.cast.as_deref(), cast, "{key} at {authored}");
    }
    assert!(
        whole("PREPARE ds(int) AS SELECT $1::int")[0]
            .parameter_occurrences()
            .is_empty()
    );
}

#[test]
fn filters_ctes_modifications_and_positional_get_bound_only_in_selected_statements() {
    let original = "WITH q AS (SELECT :wanted AS id) UPDATE t SET value = $8 FROM q WHERE t.id = q.id; INSERT INTO t VALUES (:wanted); DELETE FROM t WHERE id = $20; MERGE INTO a USING b ON a.id = b.id WHEN MATCHED THEN UPDATE SET value = :price";
    let statements = whole(original);
    assert_eq!(statements[0].parameters(), [":wanted", "$8"]);
    assert_eq!(statements[1].parameters(), [":wanted"]);
    assert_eq!(statements[2].parameters(), ["$20"]);
    assert_eq!(statements[3].parameters(), [":price"]);
}

#[test]
fn scopes_bound_keys_preserve_native_utilities_and_formatting_preserves_each_authored_key() {
    let first = (1..=128)
        .map(|n| format!("${n}"))
        .collect::<Vec<_>>()
        .join(", ");
    let original = format!("SELECT {first}; SELECT $128, :extra");
    assert_eq!(
        plan(&original, 0, 0, Scope::All).unwrap_err(),
        Error::TooManyParameters
    );
    assert_eq!(
        plan(&original, 0, 0, Scope::Statement).unwrap()[0]
            .parameters()
            .len(),
        128
    );
    assert_eq!(
        whole(&format!("SELECT {first}; SELECT $128"))[1].parameters(),
        ["$128"]
    );
    for invalid in ["$0", "$01", "$65536", "$99999999999999999999999"] {
        let text = format!("SELECT {invalid}");
        assert_eq!(
            plan(&text, 0, 0, Scope::All).unwrap_err(),
            Error::ParameterKey,
            "{invalid}"
        );
    }
    assert!(plan(&format!("SELECT :{}", "a".repeat(63)), 0, 0, Scope::All).is_ok());
    assert_eq!(
        plan(&format!("SELECT :{}", "a".repeat(64)), 0, 0, Scope::All).unwrap_err(),
        Error::ParameterKey
    );
    assert!(plan("SELECT :café", 0, 0, Scope::All).is_err());
    let original = "select :select::int, $14, :Mixed from t where a=:select";
    let formatted = "SELECT\n  :select::int,\n  $14,\n  :Mixed\nFROM t\nWHERE a = :select";
    validate_format(original, 0, 0, formatted).unwrap();
    assert!(validate_format(original, 0, 0, &formatted.replace(":select", ":SELECT")).is_err());
    assert!(validate_format(original, 0, 0, &formatted.replace("$14", "$1")).is_err());
    assert!(validate_format(original, 0, 0, &formatted.replace(":Mixed", ": Mixed")).is_err());
}
