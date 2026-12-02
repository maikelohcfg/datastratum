use datastratum_sql_text::{
    Error, MAX_SQL_BYTES, MAX_STATEMENTS, Scope, plan, validate_dialect, validate_format,
};

fn offset(s: &str, byte: usize) -> u32 {
    s[..byte].encode_utf16().count() as u32
}
fn all(s: &str) -> Result<Vec<String>, Error> {
    Ok(plan(s, 0, 0, Scope::All)?
        .into_iter()
        .map(|q| q.sql().to_owned())
        .collect())
}
fn selected(s: &str, a: usize, b: usize) -> Result<Vec<String>, Error> {
    Ok(plan(s, offset(s, a), offset(s, b), Scope::Selection)?
        .iter()
        .map(|q| q.sql().to_owned())
        .collect())
}
fn current(s: &str, byte: usize) -> Result<String, Error> {
    Ok(
        plan(s, offset(s, byte), offset(s, byte), Scope::Statement)?[0]
            .sql()
            .to_owned(),
    )
}

#[test]
fn complete_selection_keeps_original_bytes_across_bad_neighbors() {
    let sql = "SELECT FROM WHERE;\r\n/* note 💾 */ SELECT 3; -- two\r\nUPDATE t SET x=2 WHERE id=1; SELECT (";
    let a = sql.find("/*").unwrap();
    let b = sql.find("; SELECT (").unwrap() + 1;
    let q = selected(sql, a, b).unwrap();
    assert_eq!(
        q,
        [
            "/* note 💾 */ SELECT 3;",
            " -- two\r\nUPDATE t SET x=2 WHERE id=1;"
        ]
    );
    assert_eq!(q.concat(), sql[a..b]);
    assert_eq!(selected(sql, a, b - 1).unwrap().concat(), sql[a..b - 1]);
    assert_eq!(
        selected(sql, a, sql.find(" WHERE id").unwrap()),
        Err(Error::IncompleteSelection)
    );
    assert!(all(sql).is_err());
    let commands = plan(sql, offset(sql, a), offset(sql, b), Scope::Selection).unwrap();
    assert_eq!((commands[0].start_line, commands[0].end_line), (2, 2));
    assert_eq!((commands[1].start_line, commands[1].end_line), (3, 3));
    assert_eq!(commands[1].from, commands[0].to);
    assert_eq!(commands[1].to, offset(sql, b));
}

#[test]
fn independent_fragment_and_invalid_middle_never_execute() {
    let sql = "WITH seed AS (SELECT 1) SELECT 2; SELECT 3";
    let suffix = sql.find("SELECT 2").unwrap();
    assert!(all(&sql[suffix..]).is_ok());
    assert_eq!(
        selected(sql, suffix, sql.len()),
        Err(Error::IncompleteSelection)
    );
    let sql = "SELECT 1; SELECT FROM WHERE; SELECT 3";
    assert_eq!(selected(sql, 0, sql.len()), Err(Error::IncompleteSelection));
    assert!(current(sql, sql.find("WHERE").unwrap()).is_err());
    let sql = "-- SELECT 1;\nSELECT 2";
    assert!(selected(sql, sql.find("SELECT 1").unwrap(), sql.len()).is_err());
    let sql = "SELECT $q$SELECT 1;$q$";
    assert!(selected(sql, sql.find("SELECT 1").unwrap(), sql.len() - 3).is_err());
}

#[test]
fn cursor_semicolon_gap_eof_and_unclosed_drafts() {
    let sql = "SELECT 1;   SELECT 2;  ";
    assert_eq!(current(sql, 8).unwrap(), "SELECT 1;");
    assert_eq!(current(sql, 9).unwrap(), "   SELECT 2;  ");
    assert_eq!(current(sql, 12).unwrap(), "   SELECT 2;  ");
    assert_eq!(current(sql, sql.len()).unwrap(), "   SELECT 2;  ");
    for suffix in [
        "SELECT FROM WHERE;",
        "SELECT (",
        "SELECT 'open; SELECT 3;",
        "SELECT $tag$open; SELECT 3;",
        "/* open; SELECT 3;",
    ] {
        let sql = format!("SELECT 1; {suffix}");
        assert_eq!(current(&sql, 0).unwrap(), "SELECT 1;");
        assert!(current(&sql, sql.len()).is_err());
    }
    assert_eq!(all("; /* hi */ ;"), Err(Error::Empty));
    assert_eq!(
        all("SELECT 1;; -- hi\n SELECT 2;;").unwrap().concat(),
        "SELECT 1;; -- hi\n SELECT 2;;"
    );
    assert_eq!(current(";;", 0), Err(Error::Empty));
    let sql = "SELECT FROM WHERE; SELECT 2;";
    assert_eq!(current(sql, sql.len()).unwrap(), " SELECT 2;");
    let all_ranges = plan("SELECT 1;SELECT 2", 2, 4, Scope::All).unwrap();
    assert_eq!(all_ranges.len(), 2);
}

#[test]
fn postgres_routine_rule_strings_and_transaction_grammar() {
    let cases = [
        (
            "/* a; /* nested; */ */ SELECT E'a\\\';b', $$;$$, \"a;b\"; SELECT 2",
            2,
        ),
        (
            "DO $out$ BEGIN PERFORM $in$; SELECT 3;$in$; END $out$; SELECT 1",
            2,
        ),
        (
            "CREATE FUNCTION f() RETURNS int LANGUAGE SQL BEGIN ATOMIC SELECT CASE WHEN true THEN 2 ELSE 0 END; SELECT 1; END; SELECT 3",
            2,
        ),
        (
            "CREATE RULE r AS ON INSERT TO t DO ALSO (INSERT INTO q VALUES (1); INSERT INTO q VALUES (2)); SELECT 2",
            2,
        ),
        (
            "BEGIN; SAVEPOINT here; ROLLBACK TO here; RELEASE here; COMMIT;",
            5,
        ),
        (
            "SET LOCAL statement_timeout = '4s'; SELECT 1; RESET statement_timeout",
            3,
        ),
    ];
    for (s, expected) in cases {
        let plan = all(s).unwrap();
        assert_eq!(plan.len(), expected);
        assert_eq!(plan.concat(), s);
    }
    let body = "CREATE FUNCTION f() RETURNS int LANGUAGE SQL BEGIN ATOMIC SELECT 2; SELECT 3;";
    assert!(current(body, body.find("SELECT 3").unwrap()).is_err());
}

#[test]
fn server_offsets_line_endings_and_snapshot_identity() {
    let source = String::from("SELECT 0;\r\n -- 🙂\r SELECT '💾é', wrong");
    let items = plan(&source, 0, 0, Scope::All).unwrap();
    let q = &items[1];
    assert_eq!((q.start_line, q.end_line), (3, 3));
    let position = q.sql()[..q.sql().find("wrong").unwrap()].chars().count() as u32 + 1;
    assert_eq!(
        q.error_offset(position),
        Some(offset(&source, source.find("wrong").unwrap()))
    );
    assert_eq!(
        q.error_offset(q.sql().chars().count() as u32 + 1),
        Some(q.to)
    );
    assert_eq!(q.error_offset(u32::MAX), None);
    assert_eq!(q.error_offset(0), None);
    let middle = offset(&source, source.find('🙂').unwrap()) + 1;
    assert!(matches!(
        plan(&source, middle, middle, Scope::Statement),
        Err(Error::InvalidRange)
    ));
    assert!(matches!(
        plan(&source, 0, u32::MAX, Scope::Selection),
        Err(Error::InvalidRange)
    ));
    assert!(matches!(
        plan(&source, 2, 1, Scope::Selection),
        Err(Error::InvalidRange)
    ));
    let mut modified = items[1].clone();
    modified.bytes = 0..3;
    drop(source);
    assert_eq!(modified.sql(), "\r\n -- 🙂\r SELECT '💾é', wrong");
    assert!(!format!("{q:?}").contains("wrong"));
}

#[test]
fn copy_and_client_controls_cannot_expose_payload_lines() {
    for sql in [
        "COPY t FROM STDIN;\nSELECT 42;\n\\.\n",
        "COPY t FROM STDIN;\nSELECT 42;",
        "COPY broken ???; SELECT 42;",
        "SELECT 1;\n\\if false\nSELECT 42;\n\\endif",
        "\\copy t FROM STDIN; SELECT 42;",
        "COPY (SELECT 1) TO STDOUT; SELECT 42;",
    ] {
        assert!(all(sql).is_err());
        assert!(current(sql, sql.find("42").unwrap()).is_err());
    }
    assert!(all("SELECT $$COPY t FROM STDIN; \\copy t $$; -- \\copy t\nSELECT 'STDIN'").is_ok());
    assert!(all("COPY (SELECT * FROM stdin) TO '/server/file'").is_ok());
}

#[test]
fn dialect_guards_are_checked_for_every_plan_scope() {
    let script = "SELECT :'var'; SELECT 42";
    assert_eq!(
        current(script, script.find("42").unwrap()),
        Err(Error::ClientScript)
    );
    assert!(all("SELECT (ARRAY[1, 2, 3])[1:2]").is_ok());
    assert!(validate_dialect(16, true, "UTF8").is_ok());
    for major in 15..=18 {
        assert!(validate_dialect(major, true, "UTF8").is_ok());
    }
    for major in [14, 19] {
        assert!(validate_dialect(major, true, "UTF8").is_err());
    }
    let numeric_separator = datastratum_sql_text::plan("SELECT 1_000", 0, 0, Scope::All).unwrap();
    assert!(datastratum_sql_text::validate_server_syntax(&numeric_separator, 15).is_err());
    assert!(datastratum_sql_text::validate_server_syntax(&numeric_separator, 16).is_ok());
    assert!(validate_dialect(16, false, "UTF8").is_err());
    assert!(validate_dialect(16, true, "LATIN1").is_err());
    for prefix in [
        "SET LOCAL standard_conforming_strings=off",
        "SET SESSION \"standard_conforming_strings\" TO 'off'",
        "RESET standard_conforming_strings",
        "SET NAMES 'Latin1'",
        "RESET ALL",
        "DISCARD ALL",
        "SET backslash_quote=off",
    ] {
        let sql = format!("SELECT 1;{prefix}; SELECT 42");
        assert_eq!(current(&sql, 0).unwrap(), "SELECT 1;");
        assert_eq!(all(&sql), Err(Error::LexicalSetting));
        assert_eq!(
            current(&sql, sql.find("42").unwrap()),
            Err(Error::LexicalSetting)
        );
    }
    assert!(
        all("SET standard_conforming_strings=on; SET client_encoding TO 'UTF8'; SELECT 1").is_ok()
    );
    assert!(all("SELECT 'SET standard_conforming_strings TO off'").is_ok());
}

#[test]
fn drafts_and_format_replacements_are_bounded() {
    assert_eq!(all(&"x".repeat(MAX_SQL_BYTES + 1)), Err(Error::TooLarge));
    assert_eq!(
        all(&"SELECT 1;".repeat(MAX_STATEMENTS + 1)),
        Err(Error::TooManyStatements)
    );
    assert!(all(&"SELECT 1;".repeat(MAX_STATEMENTS)).is_ok());
    assert_eq!(
        all(&format!("SELECT {}1{}", "(".repeat(65), ")".repeat(65))),
        Err(Error::TooComplex)
    );
    assert_eq!(all("SELECT 'a\0b'"), Err(Error::Syntax));
    assert_eq!(
        validate_format("SELECT 1", 0, 0, &"x".repeat(MAX_SQL_BYTES + 1)),
        Err(Error::TooLarge)
    );
}

#[test]
fn formatting_preserves_quoted_values_identifiers_comments_and_order() {
    let sql = "with t as (select id, 'two  spaces;👋' as \"Case ID\" /* nested /* test */ keep */ from q) select id from t -- tail";
    let candidate = "WITH t AS (\n  SELECT id, 'two  spaces;👋' AS \"Case ID\" /* nested /* test */ keep */\n  FROM q\n)\nSELECT id\nFROM t -- tail";
    assert_eq!(validate_format(sql, 0, 0, candidate), Ok(()));
    for bad in [
        candidate.replace("two  spaces", "two spaces"),
        candidate.replace("Case ID", "CASE ID"),
        candidate.replace("nested /* test */ keep", "keep"),
        candidate.replace(" -- tail", ""),
        candidate.replace("SELECT id\nFROM t", "SELECT t\nFROM id"),
        candidate.replace("SELECT id\nFROM t", "SELECT ID\nFROM t"),
    ] {
        assert!(validate_format(sql, 0, 0, &bad).is_err());
    }
    assert!(validate_format("SELECT 1 /*x*/ + 2", 0, 0, "SELECT 1 + /*x*/ 2").is_err());
    assert!(validate_format("SELECT 1 --x\n +2", 0, 0, "SELECT 1 --x +2").is_err());
    assert!(validate_format("SELECT 'ab'\n'cd'", 0, 0, "SELECT 'ab' 'cd'").is_err());
    assert!(
        validate_format(
            "SELECT $f$ select  1; $f$",
            0,
            0,
            "SELECT $f$ SELECT 1; $f$"
        )
        .is_err()
    );
    assert!(validate_format("SELECT 1, - -2", 0, 0, "SELECT 1, --2").is_err());
    assert!(validate_format("SELECT 1; SELECT 2", 0, 0, "SELECT 1").is_err());
}

#[test]
fn formatting_a_selection_checks_both_neighbors_and_protected_text() {
    let sql = "SELECT 1; select x from t; SELECT 3";
    let a = sql.find("select").unwrap();
    let b = sql[a..].find(';').unwrap() + a;
    assert!(validate_format(sql, a as u32, b as u32, "SELECT x\nFROM t").is_ok());
    let sql = "select a+b as c from t";
    assert!(validate_format(sql, 7, 10, "a + b").is_ok());
    let sql = "SELECT $$select 1$$";
    assert!(validate_format(sql, 9, 17, "SELECT 1").is_err());
    let sql = "SELECT 1; -- heading -- x\nselect 2";
    assert!(
        validate_format(
            sql,
            sql.find("-- x").unwrap() as u32,
            sql.len() as u32,
            "-- x\nSELECT 2"
        )
        .is_err()
    );
    let sql = "select 1; SELECT (";
    assert!(validate_format(sql, 0, 9, "SELECT\n1;").is_ok());
    assert!(validate_format(sql, 0, 0, "SELECT 1; SELECT (").is_err());
    assert!(validate_format("SELECT x FROM t", 7, 9, "x").is_err());
}
