use super::schema::{Column, Kind};
use super::{ExportError, ExportProgress};
use datastratum_core::{ExportFormat, Row, Value};
use std::fs::File;
use std::io::{self, BufWriter, Write};

pub struct TextWriter {
    out: BufWriter<File>,
    format: ExportFormat,
    rows: u64,
}

impl TextWriter {
    pub fn new(file: File, format: ExportFormat, columns: &[Column]) -> Result<Self, ExportError> {
        let mut out = BufWriter::with_capacity(64 * 1024, file);
        match format {
            ExportFormat::Csv | ExportFormat::SpreadsheetCsv => {
                for (i, column) in columns.iter().enumerate() {
                    if i > 0 {
                        bytes(&mut out, b",")?;
                    }
                    csv_field(
                        &mut out,
                        &column.name,
                        format == ExportFormat::SpreadsheetCsv,
                    )?;
                }
                bytes(&mut out, b"\r\n")?;
            }
            ExportFormat::Json => bytes(&mut out, b"[")?,
            ExportFormat::Parquet => return Err(ExportError::Schema),
        }
        out.flush().map_err(|_| ExportError::Write)?;
        Ok(Self {
            out,
            format,
            rows: 0,
        })
    }

    pub fn progress(&self) -> Result<ExportProgress, ExportError> {
        Ok(ExportProgress {
            rows: self.rows,
            bytes: self
                .out
                .get_ref()
                .metadata()
                .map_err(|_| ExportError::Write)?
                .len(),
        })
    }

    pub fn write_page(
        &mut self,
        columns: &[Column],
        rows: &[Row],
    ) -> Result<ExportProgress, ExportError> {
        for row in rows {
            if self.format == ExportFormat::Json {
                bytes(&mut self.out, if self.rows == 0 { b"{" } else { b",{" })?;
            }
            for (i, (column, value)) in columns.iter().zip(row).enumerate() {
                if i > 0 {
                    bytes(&mut self.out, b",")?;
                }
                if self.format != ExportFormat::Json {
                    csv_value(
                        &mut self.out,
                        value,
                        self.format == ExportFormat::SpreadsheetCsv,
                    )?;
                } else {
                    json_string(&mut self.out, &column.name)?;
                    bytes(&mut self.out, b":")?;
                    json_value(&mut self.out, column, value)?;
                }
            }
            bytes(
                &mut self.out,
                if self.format != ExportFormat::Json {
                    b"\r\n"
                } else {
                    b"}"
                },
            )?;
            self.rows = self.rows.checked_add(1).ok_or(ExportError::Limit)?;
        }
        self.out.flush().map_err(|_| ExportError::Write)?;
        self.progress()
    }

    pub fn finish(mut self) -> Result<ExportProgress, ExportError> {
        if self.format == ExportFormat::Json {
            bytes(&mut self.out, b"]")?;
        }
        self.out.flush().map_err(|_| ExportError::Write)?;
        self.out
            .get_ref()
            .sync_all()
            .map_err(|_| ExportError::Write)?;
        self.progress()
    }
}

fn bytes(out: &mut impl Write, data: &[u8]) -> Result<(), ExportError> {
    out.write_all(data).map_err(|_| ExportError::Write)
}

fn json_string(out: &mut impl Write, s: &str) -> Result<(), ExportError> {
    serde_json::to_writer(out, s).map_err(|_| ExportError::Write)
}

// Some spreadsheet importers trim leading whitespace, controls or a byte-order
// mark before detecting a formula. Protect the original field before CSV escaping.
fn spreadsheet_prefix(s: &str) -> bool {
    let trimmed =
        s.trim_start_matches(|c: char| c.is_whitespace() || c.is_control() || c == '\u{feff}');
    s.starts_with(['\t', '\r', '\n'])
        || trimmed
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("sep="))
        || trimmed.starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
}

fn csv_field(out: &mut impl Write, s: &str, spreadsheet_text: bool) -> Result<(), ExportError> {
    if !spreadsheet_text
        && !s.is_empty()
        && s != "\\."
        && !s.bytes().any(|b| matches!(b, b',' | b'"' | b'\n' | b'\r'))
    {
        return bytes(out, s.as_bytes());
    }
    bytes(out, b"\"")?;
    if spreadsheet_text && spreadsheet_prefix(s) {
        bytes(out, b"'")?;
    }
    for (i, part) in s.split('"').enumerate() {
        if i > 0 {
            bytes(out, b"\"\"")?;
        }
        bytes(out, part.as_bytes())?;
    }
    bytes(out, b"\"")
}

fn hex(out: &mut impl Write, data: &[u8]) -> io::Result<()> {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut buffer = [0; 512];
    for chunk in data.chunks(256) {
        for (i, &b) in chunk.iter().enumerate() {
            buffer[i * 2] = DIGITS[(b >> 4) as usize];
            buffer[i * 2 + 1] = DIGITS[(b & 15) as usize];
        }
        out.write_all(&buffer[..chunk.len() * 2])?;
    }
    Ok(())
}

fn csv_value(out: &mut impl Write, value: &Value, spreadsheet: bool) -> Result<(), ExportError> {
    match value {
        Value::Null => Ok(()),
        Value::Bool(b) => bytes(out, if *b { b"true" } else { b"false" }),
        Value::Bytes(data) | Value::NativeBinary(data) => {
            bytes(out, b"\\x")?;
            hex(out, data).map_err(|_| ExportError::Write)
        }
        Value::Int64(s) | Value::UInt64(s) | Value::Decimal(s) | Value::Float(s) => {
            csv_field(out, s, false)
        }
        Value::Text(s)
        | Value::Temporal(s)
        | Value::Uuid(s)
        | Value::Json(s)
        | Value::NativeText(s) => csv_field(out, s, spreadsheet),
    }
}

fn json_value(out: &mut impl Write, column: &Column, value: &Value) -> Result<(), ExportError> {
    match value {
        Value::Null => bytes(out, b"null"),
        Value::Bool(b) => bytes(out, if *b { b"true" } else { b"false" }),
        Value::Int64(s) | Value::UInt64(s) | Value::Float(s) if column.kind == Kind::QueryValue => {
            json_string(out, s)
        }
        Value::Int64(s) if column.kind != Kind::Int64 => {
            let integer = s.parse::<i32>().map_err(|_| column.invalid())?;
            serde_json::to_writer(out, &integer).map_err(|_| ExportError::Write)
        }
        Value::UInt64(s) => {
            let oid = s.parse::<u32>().map_err(|_| column.invalid())?;
            serde_json::to_writer(out, &oid).map_err(|_| ExportError::Write)
        }
        Value::Float(s) => {
            let number = s.parse::<f64>().map_err(|_| column.invalid())?;
            if let Some(number) = serde_json::Number::from_f64(number) {
                serde_json::to_writer(out, &number).map_err(|_| ExportError::Write)
            } else {
                json_string(out, s)
            }
        }
        Value::Bytes(data) | Value::NativeBinary(data) => {
            bytes(out, b"\"\\\\x")?;
            hex(out, data).map_err(|_| ExportError::Write)?;
            bytes(out, b"\"")
        }
        // Preserve PostgreSQL JSON text exactly, including duplicate keys, large
        // nested integers and the distinction between SQL NULL and JSON null.
        Value::Int64(s)
        | Value::Decimal(s)
        | Value::Text(s)
        | Value::Temporal(s)
        | Value::Uuid(s)
        | Value::Json(s)
        | Value::NativeText(s) => json_string(out, s),
    }
}
