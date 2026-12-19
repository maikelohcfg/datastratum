use datastratum_core::{Column, ExportFormat, Row, Value};
use datastratum_export::{
    ExportColumn, ExportError, ExportWriter, MAX_PAGE_ROWS, MAX_ROW_BYTES, validate_query_schema,
    validate_schema,
};
use parquet::file::reader::{FileReader, SerializedFileReader};
use std::fs::{self, File, OpenOptions};
use std::path::Path;
use std::process::Command;

fn column(name: &str, oid: u32, nullable: bool) -> ExportColumn {
    ExportColumn {
        name: name.into(),
        type_oid: oid,
        type_modifier: -1,
        nullable,
    }
}

fn numeric(name: &str, precision: i32, scale: i32) -> ExportColumn {
    ExportColumn {
        type_modifier: 4 + (precision << 16) + (scale & 0x7ff),
        ..column(name, 1700, false)
    }
}

fn columns() -> Vec<ExportColumn> {
    vec![
        column("id", 20, false),
        column("customer_id", 20, false),
        column("status", 25, false),
        column("placed_at", 1184, false),
        numeric("total", 18, 2),
        column("row_version", 23, false),
        column("note, \"α\"", 25, true),
        column("binary", 17, true),
        numeric("wide", 38, 18),
    ]
}

fn rows() -> Vec<Row> {
    let common = |id: &str,
                  status: &str,
                  instant: &str,
                  total: &str,
                  version: &str,
                  note: Value,
                  data: Value,
                  wide: &str| {
        vec![
            Value::Int64(id.into()),
            Value::Int64("9007199254740993".into()),
            Value::Text(status.into()),
            Value::Temporal(instant.into()),
            Value::Decimal(total.into()),
            Value::Int64(version.into()),
            note,
            data,
            Value::Decimal(wide.into()),
        ]
    };
    vec![
        common(
            "9223372036854775807",
            "sent",
            "2024-11-03T05:30:00.123456Z",
            "9999999999999999.99",
            "2147483647",
            Value::Null,
            Value::Bytes(vec![0, 255]),
            "99999999999999999999.999999999999999999",
        ),
        common(
            "-9223372036854775808",
            "",
            "1969-12-31T23:59:59.999999Z",
            "-0.10",
            "-2147483648",
            Value::Text(String::new()),
            Value::Null,
            "-12345678901234567890.000000000000000010",
        ),
        common(
            "0",
            "a,\r\n\"b\"",
            "1970-01-01T00:00:00.000000Z",
            "0.00",
            "0",
            Value::Text("🧪\ttext".into()),
            Value::Bytes(vec![]),
            "0.000000000000000000",
        ),
    ]
}

#[test]
fn query_exports_keep_order_exact_values_and_duplicate_csv_headings() {
    let directory = tempfile::tempdir().unwrap();
    let column = |name: &str| Column {
        name: name.into(),
        native_type: "dynamic".into(),
    };
    let columns = [
        column("value"),
        column("value"),
        column(""),
        column("binary"),
    ];
    let rows = vec![
        vec![
            Value::UInt64("18446744073709551615".into()),
            Value::Decimal("123456789.0000000010".into()),
            Value::Text(" =1+1".into()),
            Value::Bytes(vec![0, 0xff]),
        ],
        vec![
            Value::Null,
            Value::Text(String::new()),
            Value::Float("NaN".into()),
            Value::Bool(true),
        ],
    ];
    let path = directory.path().join("result.csv");
    let mut writer =
        ExportWriter::from_query(File::create(&path).unwrap(), ExportFormat::Csv, &columns)
            .unwrap();
    writer.write_page(&rows).unwrap();
    assert_eq!(writer.finish().unwrap().rows, 2);
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "value,value,\"\",binary\r\n18446744073709551615,123456789.0000000010, =1+1,\\x00ff\r\n,\"\",NaN,true\r\n"
    );
    assert_eq!(
        validate_query_schema(ExportFormat::Json, &columns),
        Err(ExportError::DuplicateHeadings)
    );
    assert_eq!(
        validate_query_schema(ExportFormat::Parquet, &columns),
        Err(ExportError::ResultParquet)
    );

    let path = directory.path().join("spreadsheet.csv");
    let mut writer = ExportWriter::from_query(
        File::create(&path).unwrap(),
        ExportFormat::SpreadsheetCsv,
        &columns,
    )
    .unwrap();
    writer.write_page(&rows).unwrap();
    writer.finish().unwrap();
    assert!(fs::read_to_string(path).unwrap().contains("\"' =1+1\""));

    let path = directory.path().join("result.json");
    let distinct = [
        column("integer"),
        column("decimal"),
        column("text"),
        column("binary"),
    ];
    let mut writer =
        ExportWriter::from_query(File::create(&path).unwrap(), ExportFormat::Json, &distinct)
            .unwrap();
    writer.write_page(&rows).unwrap();
    writer.finish().unwrap();
    let json: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        json[0],
        serde_json::json!({"integer":"18446744073709551615","decimal":"123456789.0000000010","text":" =1+1","binary":"\\x00ff"})
    );
    assert_eq!(
        json[1],
        serde_json::json!({"integer":null,"decimal":"","text":"NaN","binary":true})
    );
}

#[test]
fn query_exports_refuse_native_payloads_that_would_read_as_bytea() {
    let directory = tempfile::tempdir().unwrap();
    let columns = [
        Column {
            name: "raw".into(),
            native_type: "bytea".into(),
        },
        Column {
            name: "span".into(),
            native_type: "interval".into(),
        },
    ];
    for format in [
        ExportFormat::Csv,
        ExportFormat::SpreadsheetCsv,
        ExportFormat::Json,
    ] {
        let path = directory.path().join(format!("{format:?}"));
        let mut writer =
            ExportWriter::from_query(File::create(&path).unwrap(), format, &columns).unwrap();
        let header = fs::read(&path).unwrap();
        let error = writer
            .write_page(&[vec![
                Value::Bytes(vec![0xde, 0xad]),
                Value::NativeBinary(vec![0, 0, 0, 1]),
            ]])
            .unwrap_err();
        assert_eq!(
            error,
            ExportError::NoExactText {
                columns: "2 \"span\" (interval)".into()
            }
        );
        assert!(error.to_string().contains("2 \"span\" (interval)"));
        // The refused page never reaches the file.
        assert_eq!(fs::read(&path).unwrap(), header);
    }
}

fn write(path: &Path, format: ExportFormat, columns: Vec<ExportColumn>, pages: &[&[Row]]) {
    let mut writer = ExportWriter::new(File::create(path).unwrap(), format, columns).unwrap();
    let mut previous = writer.progress();
    assert_eq!(previous.bytes, fs::metadata(path).unwrap().len());
    let mut total = 0;
    for page in pages {
        total += page.len() as u64;
        let current = writer.write_page(page).unwrap();
        assert!(current.rows >= previous.rows && current.rows <= total);
        assert!(current.bytes >= previous.bytes);
        assert_eq!(current.bytes, fs::metadata(path).unwrap().len());
        previous = current;
    }
    let complete = writer.finish().unwrap();
    assert_eq!(complete.rows, total);
    assert_eq!(complete.bytes, fs::metadata(path).unwrap().len());
}

#[test]
fn csv_and_json_keep_exact_values_names_and_null_distinctions() {
    let temp = tempfile::tempdir().unwrap();
    let source = rows();
    let csv_path = temp.path().join("records.csv");
    write(
        &csv_path,
        ExportFormat::Csv,
        columns(),
        &[&source[..1], &[], &source[1..]],
    );
    let csv = fs::read_to_string(&csv_path).unwrap();
    assert!(csv.contains("\"note, \"\"α\"\"\""));
    assert!(csv.contains("2147483647,,\\x00ff,"));
    assert!(csv.contains("-2147483648,\"\",,"));
    assert!(csv.ends_with("\r\n"));
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    assert_eq!(&reader.headers().unwrap()[6], "note, \"α\"");
    let records = reader.records().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(&records[0][0], "9223372036854775807");
    assert_eq!(&records[1][4], "-0.10");
    assert_eq!(&records[2][2], "a,\r\n\"b\"");
    assert_eq!(&records[2][6], "🧪\ttext");

    let json_path = temp.path().join("records.json");
    write(
        &json_path,
        ExportFormat::Json,
        columns(),
        &[&source[..1], &source[1..]],
    );
    let json: serde_json::Value = serde_json::from_slice(&fs::read(json_path).unwrap()).unwrap();
    assert_eq!(json[1]["id"], "-9223372036854775808");
    assert_eq!(json[1]["row_version"], -2147483648_i64);
    assert_eq!(json[1]["total"], "-0.10");
    assert_eq!(json[0]["note, \"α\""], serde_json::Value::Null);
    assert_eq!(json[1]["note, \"α\""], "");
    assert_eq!(json[0]["binary"], "\\x00ff");
    assert_eq!(json[1]["placed_at"], "1969-12-31T23:59:59.999999Z");
}

#[test]
fn spreadsheet_csv_protects_headers_and_text_and_preserves_typed_numbers() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("sheet.csv");
    let inputs = [
        ("=label", "'=label"),
        ("  +label", "'  +label"),
        ("-123", "'-123"),
        ("@label,\"part\"", "'@label,\"part\""),
        ("\tlabel", "'\tlabel"),
        ("\r\nlabel", "'\r\nlabel"),
        ("\u{feff}＝label", "'\u{feff}＝label"),
        ("sep=;", "'sep=;"),
        (
            "ordinary, \"text\"\nnext line",
            "ordinary, \"text\"\nnext line",
        ),
    ];
    let rows: Vec<_> = inputs
        .iter()
        .map(|(text, _)| {
            vec![
                Value::Text((*text).into()),
                Value::Int64("-9007199254740993".into()),
                Value::Decimal("-12.3400".into()),
                Value::Null,
                Value::Text(String::new()),
            ]
        })
        .collect();
    let columns = || {
        vec![
            column("=heading,\"quoted\"", 25, false),
            column("integer", 20, false),
            numeric("decimal", 12, 4),
            column("missing", 25, true),
            column("empty", 25, false),
        ]
    };
    for format in [ExportFormat::SpreadsheetCsv, ExportFormat::Csv] {
        write(&path, format, columns(), &[&rows]);
        let safe = format == ExportFormat::SpreadsheetCsv;
        let mut reader = csv::Reader::from_path(&path).unwrap();
        assert_eq!(
            &reader.headers().unwrap()[0],
            if safe {
                "'=heading,\"quoted\""
            } else {
                "=heading,\"quoted\""
            }
        );
        for (row, (original, literal)) in reader.records().zip(inputs) {
            let row = row.unwrap();
            assert_eq!(&row[0], if safe { literal } else { original });
            assert_eq!(&row[1], "-9007199254740993");
            assert_eq!(&row[2], "-12.3400");
        }
        assert!(fs::read_to_string(&path).unwrap().ends_with(",,\"\"\r\n"));
    }
}

#[test]
fn empty_files_have_headers_or_typed_schema_and_zero_rows() {
    let temp = tempfile::tempdir().unwrap();
    for format in ExportFormat::ALL {
        let path = temp.path().join(format.extension());
        write(
            &path,
            format,
            vec![column("a", 20, false), column("b", 25, true)],
            &[&[]],
        );
        match format {
            ExportFormat::Csv => assert_eq!(fs::read(path).unwrap(), b"a,b\r\n"),
            ExportFormat::SpreadsheetCsv => assert_eq!(fs::read(path).unwrap(), b"\"a\",\"b\"\r\n"),
            ExportFormat::Json => assert_eq!(fs::read(path).unwrap(), b"[]"),
            ExportFormat::Parquet => {
                let file = SerializedFileReader::new(File::open(path).unwrap()).unwrap();
                assert_eq!(file.metadata().file_metadata().num_rows(), 0);
                assert_eq!(
                    file.metadata().file_metadata().schema_descr().num_columns(),
                    2
                );
            }
        }
    }
}

#[test]
fn wide_values_flush_separate_bounded_groups_before_the_row_limit() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("wide-groups.parquet");
    // Twenty-one rows of 3 MiB stay under the 64 MiB group budget; the
    // twenty-second starts a new group.
    let large = "x".repeat(3 * 1024 * 1024);
    let source: Vec<Row> = (0..22).map(|_| vec![Value::Text(large.clone())]).collect();
    let pages: Vec<_> = source.chunks(1).collect();
    write(
        &path,
        ExportFormat::Parquet,
        vec![column("wide", 25, false)],
        &pages,
    );
    let reader = SerializedFileReader::new(File::open(path).unwrap()).unwrap();
    let counts: Vec<_> = reader
        .metadata()
        .row_groups()
        .iter()
        .map(|group| group.num_rows())
        .collect();
    assert_eq!(counts, [21, 1]);
}

#[test]
fn parquet_groups_coalesce_short_pages_and_preserve_optional_row_count() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("grouped.parquet");
    let source: Vec<Row> = (0..2099)
        .map(|i| {
            vec![
                Value::Int64(i.to_string()),
                if i % 2 == 0 {
                    Value::Null
                } else {
                    Value::Text(String::new())
                },
            ]
        })
        .collect();
    let pages: Vec<_> = source.chunks(57).collect();
    write(
        &path,
        ExportFormat::Parquet,
        vec![column("id", 20, false), column("optional", 25, true)],
        &pages,
    );
    let file = SerializedFileReader::new(File::open(path).unwrap()).unwrap();
    assert_eq!(file.metadata().file_metadata().num_rows(), 2099);
    assert_eq!(
        file.metadata()
            .row_groups()
            .iter()
            .map(|g| g.num_rows())
            .collect::<Vec<_>>(),
        [2099]
    );
    assert_eq!(
        file.get_row_iter(None)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .len(),
        source.len()
    );
}

#[test]
fn unsupported_lossy_and_oversized_data_cannot_be_finished() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("private");
    for col in [
        column("unbounded", 1700, true),
        numeric("large", 39, 2),
        numeric("negative", 10, -1),
        numeric("scale", 4, 5),
        column("native array", 1007, true),
    ] {
        assert!(matches!(
            validate_schema(ExportFormat::Parquet, &[col]),
            Err(ExportError::Unsupported { column: 1, .. })
        ));
    }
    for format in ExportFormat::ALL {
        let c = column("same", 25, true);
        assert_eq!(
            validate_schema(format, &[c.clone(), c]),
            Err(ExportError::Schema)
        );
        let mut writer = ExportWriter::new(
            File::create(&path).unwrap(),
            format,
            vec![column("n", 23, false)],
        )
        .unwrap();
        assert_eq!(
            writer.write_page(&[vec![Value::Int64("private-marker".into())]]),
            Err(ExportError::Value { column: 1 })
        );
        assert_eq!(writer.finish(), Err(ExportError::Failed));
    }
    fs::write(&path, b"existing").unwrap();
    let existing = OpenOptions::new().write(true).open(&path).unwrap();
    assert!(matches!(
        ExportWriter::new(existing, ExportFormat::Csv, columns()),
        Err(ExportError::Destination)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"existing");
    for data in [
        vec![vec![Value::Null]; MAX_PAGE_ROWS + 1],
        vec![vec![Value::Text("a".repeat(MAX_ROW_BYTES))]],
    ] {
        let mut writer = ExportWriter::new(
            File::create(&path).unwrap(),
            ExportFormat::Json,
            vec![column("s", 25, true)],
        )
        .unwrap();
        assert_eq!(writer.write_page(&data), Err(ExportError::Limit));
        assert_eq!(writer.finish(), Err(ExportError::Failed));
    }
    for (col, value) in [
        (numeric("n", 18, 2), Value::Decimal("1.001".into())),
        (
            numeric("n", 18, 2),
            Value::Decimal("10000000000000000.01".into()),
        ),
        (numeric("n", 18, 2), Value::Decimal("NaN".into())),
        (
            column("utc", 1184, false),
            Value::Temporal("infinity".into()),
        ),
        (
            column("utc", 1184, false),
            Value::Temporal("2024-01-01T00:00:00.0000001Z".into()),
        ),
    ] {
        let mut writer = ExportWriter::new(
            File::create(&path).unwrap(),
            ExportFormat::Parquet,
            vec![col],
        )
        .unwrap();
        writer.write_page(&[vec![value]]).unwrap();
        assert_eq!(writer.finish(), Err(ExportError::Value { column: 1 }));
    }
}

#[test]
fn text_formats_retain_unbounded_decimal_and_postgres_json_lexemes() {
    let temp = tempfile::tempdir().unwrap();
    let number = "12345678901234567890123456789012345678901234567890.00000000000000000000050";
    let raw = r#"{"n":100000000000000000000000000000, "n":null}"#;
    let source = vec![
        vec![Value::Decimal(number.into()), Value::Json(raw.into())],
        vec![
            Value::Decimal("Infinity".into()),
            Value::Json("null".into()),
        ],
        vec![Value::Decimal("NaN".into()), Value::Null],
    ];
    for format in [ExportFormat::Csv, ExportFormat::Json] {
        let path = temp.path().join(format.extension());
        write(
            &path,
            format,
            vec![column("n", 1700, false), column("document", 114, true)],
            &[&source],
        );
        if format == ExportFormat::Json {
            let json: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(json[0]["n"], number);
            assert_eq!(json[0]["document"], raw);
            assert_eq!(json[1]["document"], "null");
            assert!(json[2]["document"].is_null());
        } else {
            let mut csv = csv::Reader::from_path(path).unwrap();
            let first = csv.records().next().unwrap().unwrap();
            assert_eq!(&first[0], number);
            assert_eq!(&first[1], raw);
        }
    }
}

#[test]
#[ignore = "requires Python with independent PyArrow reader"]
fn independent_pyarrow_reads_and_casts_all_three_exports() {
    let temp = tempfile::tempdir().unwrap();
    let source = rows();
    for format in [ExportFormat::Csv, ExportFormat::Json, ExportFormat::Parquet] {
        write(
            &temp.path().join(format!("records.{}", format.extension())),
            format,
            columns(),
            &[&source[..1], &[], &source[1..]],
        );
        write(
            &temp.path().join(format!("empty.{}", format.extension())),
            format,
            columns(),
            &[],
        );
    }
    let python = std::env::var_os("DATASTRATUM_PYARROW_PYTHON").unwrap_or_else(|| "python3".into());
    let status = Command::new(python)
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/read_exports.py"
        ))
        .arg(temp.path())
        .status()
        .unwrap();
    assert!(status.success(), "independent typed round trip");
}

#[test]
fn parquet_has_no_ceiling_near_seven_million_narrow_rows() {
    // The earlier writer kept groups of 1,024 rows and failed after 65,536
    // column chunks: 6,553 groups of ten columns, about 6.7 million rows.
    // Narrow rows now fill groups by memory, so ten columns pass that point.
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("many.parquet");
    let columns: Vec<_> = (0..10)
        .map(|i| column(&format!("c{i}"), 20, false))
        .collect();
    let mut writer =
        ExportWriter::new(File::create(&path).unwrap(), ExportFormat::Parquet, columns).unwrap();
    let page: Vec<Row> = (0..4096)
        .map(|i| {
            (0..10)
                .map(|c| Value::Int64((i * 10 + c).to_string()))
                .collect()
        })
        .collect();
    let pages = 7_000_000 / page.len() + 1;
    for _ in 0..pages {
        writer.write_page(&page).unwrap();
    }
    let progress = writer.finish().unwrap();
    assert_eq!(progress.rows, (pages * page.len()) as u64);
    let file = SerializedFileReader::new(File::open(path).unwrap()).unwrap();
    assert_eq!(
        file.metadata().file_metadata().num_rows() as u64,
        progress.rows
    );
    assert!(file.metadata().num_row_groups() < 100);
}
