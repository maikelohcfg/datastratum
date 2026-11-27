use datastratum_core::{ExportFormat, Value};
use datastratum_export::{ExportColumn, ExportWriter};
use datastratum_import::{Cell, MAX_FIELD_BYTES, decode};
use std::fs;

#[test]
fn reads_real_exports_preserving_exact_values_null_empty_and_multiline_text() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    fs::create_dir(&state).unwrap();
    let integer = "9007199254740993";
    let decimal = "12345678901234567890.123456789012345678";
    let text = "a,\r\nquoted \"🔵\"";
    let values = vec![
        vec![
            Value::Int64(integer.into()),
            Value::Decimal(decimal.into()),
            Value::Null,
            Value::Text(text.into()),
        ],
        vec![
            Value::Int64(i64::MIN.to_string()),
            Value::Null,
            Value::Text(String::new()),
            Value::Null,
        ],
    ];
    for (fmt, ext) in [
        (ExportFormat::Csv, "csv"),
        (ExportFormat::Json, "json"),
        #[cfg(feature = "parquet")]
        (ExportFormat::Parquet, "parquet"),
    ] {
        let columns = [
            ("id", 20, -1),
            ("amount", 1700, 4 + (38 << 16) + 18),
            ("ID", 25, -1),
            ("multi,field", 25, -1),
        ]
        .into_iter()
        .map(|(name, type_oid, type_modifier)| ExportColumn {
            name: name.into(),
            type_oid,
            type_modifier,
            nullable: true,
        })
        .collect();
        let path = root.path().join(format!("export.{ext}"));
        let mut w = ExportWriter::new(fs::File::create_new(&path).unwrap(), fmt, columns).unwrap();
        w.write_page(&values).unwrap();
        w.finish().unwrap();
        let bytes = fs::read(&path).unwrap();
        let table = if fmt == ExportFormat::Parquet {
            #[cfg(feature = "parquet")]
            {
                use datastratum_import::decode_parquet;
                let mut stale = bytes.clone();
                stale[4] ^= 1;
                assert!(decode_parquet(&path, &state, &stale).is_err());
                decode_parquet(&path, &state, &bytes).unwrap()
            }
            #[cfg(not(feature = "parquet"))]
            unreachable!()
        } else {
            decode(fmt, &bytes).unwrap()
        };
        assert_eq!(
            table
                .fields
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["id", "amount", "ID", "multi,field"]
        );
        if fmt == ExportFormat::Parquet {
            assert_eq!(
                table
                    .fields
                    .iter()
                    .map(|c| c.native_type.as_str())
                    .collect::<Vec<_>>(),
                ["BIGINT", "DECIMAL(38,18)", "VARCHAR", "VARCHAR"]
            );
        }
        let cells = table
            .rows()
            .map(|r| {
                r.iter()
                    .map(|v| match v {
                        Cell::Null => None,
                        Cell::Text(s) => Some(s.as_str()),
                        _ => panic!("unmapped value"),
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            cells,
            [
                vec![Some(integer), Some(decimal), None, Some(text)],
                vec![Some("-9223372036854775808"), None, Some(""), None]
            ]
        );
    }
}

#[test]
fn bounds_and_validates_entire_files_even_beyond_the_preview() {
    let mut csv = String::from("id,txt\n");
    for i in 0..23 {
        csv.push_str(&format!("{i},\"good\"\n"));
    }
    csv.push_str("24,\"");
    csv.extend(std::iter::repeat_n('x', MAX_FIELD_BYTES + 1));
    let issue = decode(ExportFormat::Csv, csv.as_bytes()).err().unwrap();
    assert_eq!(issue.row, Some(24));
    for source in [
        b"id,id\n1,2".as_slice(),
        b"id,txt\n1,2,3",
        b"id,txt\n1,\"abc",
        b"id\n\"ok\"x",
    ] {
        assert!(decode(ExportFormat::Csv, source).is_err());
    }
    for source in [
        r#"[{"id":"1","id":"2"}]"#,
        r#"[{"a":"1","b":"2"},{"a":"2"}]"#,
        r#"[{"a":"1"},{"a":"2","b":"3"}]"#,
        r#"[{"a":"1"}] []"#,
    ] {
        assert!(decode(ExportFormat::Json, source.as_bytes()).is_err());
    }
    let data = decode(
        ExportFormat::Json,
        br#"[{"id":"1","val":null},{"val":true,"id":42}]"#,
    )
    .unwrap();
    let last = data.rows().last().unwrap();
    assert!(matches!(last, [Cell::Unsupported, Cell::Unsupported]));
    let max = format!("id\n{}", "a\n".repeat(100_000));
    assert_eq!(
        decode(ExportFormat::Csv, max.as_bytes())
            .unwrap()
            .row_count(),
        100_000
    );
    assert!(decode(ExportFormat::Csv, format!("{max}a\n").as_bytes()).is_err());
}
