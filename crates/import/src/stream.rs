//! Row-at-a-time reading of a CSV or JSON source of any size. Only the current
//! row is held in memory; each row is bounded by its decoded bytes.
use super::*;
use serde::de::{self, Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::collections::HashMap;
use std::io::{self, Read};

/// The most fields a streamed source may have. PostgreSQL tables have at most 1,600 columns.
pub const MAX_FIELDS: usize = 1600;
/// The decoded bytes of all values in one streamed row.
pub const MAX_ROW_BYTES: usize = 1024 * 1024;

fn unreadable() -> Problem {
    Problem::new("The import source could not be read.")
}

fn check_fields(fields: &[SourceField]) -> Result<()> {
    if fields.is_empty() || fields.len() > MAX_FIELDS {
        return Err(Problem::new("Choose a source with 1 to 1,600 fields."));
    }
    let mut seen = HashSet::with_capacity(fields.len());
    for field in fields {
        if field.name.is_empty()
            || field.name.len() > 1024
            || field.name.contains('\0')
            || !seen.insert(field.name.as_str())
        {
            return Err(Problem::new(
                "Source field names must be unique, nonempty and at most 1,024 bytes.",
            ));
        }
    }
    Ok(())
}

/// Read every row of a CSV or JSON source. `header` receives the source fields
/// once; `row` receives each data row with its one-based number. The first error
/// from the source or from either callback ends the read. Returns the number of
/// data rows.
pub fn read_rows<R: Read>(
    format: ExportFormat,
    source: R,
    header: impl FnMut(&[SourceField]) -> Result<()>,
    row: impl FnMut(usize, Vec<Cell>) -> Result<()>,
) -> Result<usize> {
    match format {
        ExportFormat::Csv | ExportFormat::SpreadsheetCsv => csv_rows(source, header, row),
        ExportFormat::Json => json_rows(source, header, row),
        ExportFormat::Parquet => Err(Problem::new(
            "A Parquet source is read whole, within its own limits.",
        )),
    }
}

struct Bytes<R> {
    inner: R,
    buf: Box<[u8]>,
    pos: usize,
    len: usize,
}
impl<R: Read> Bytes<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            buf: vec![0; 256 * 1024].into_boxed_slice(),
            pos: 0,
            len: 0,
        }
    }
    #[inline]
    fn peek(&mut self) -> Result<Option<u8>> {
        if self.pos == self.len {
            self.pos = 0;
            self.len = loop {
                match self.inner.read(&mut self.buf) {
                    Ok(n) => break n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return Err(unreadable()),
                }
            };
            if self.len == 0 {
                return Ok(None);
            }
        }
        Ok(Some(self.buf[self.pos]))
    }
    #[inline]
    fn next(&mut self) -> Result<Option<u8>> {
        let byte = self.peek()?;
        if byte.is_some() {
            self.pos += 1;
        }
        Ok(byte)
    }
    /// Append unquoted field bytes up to the next delimiter or line end.
    fn plain(&mut self, value: &mut Vec<u8>, index: usize) -> Result<()> {
        loop {
            if self.peek()?.is_none() {
                return Ok(());
            }
            let rest = &self.buf[self.pos..self.len];
            let end = rest
                .iter()
                .position(|b| matches!(b, b',' | b'\r' | b'\n' | b'"'))
                .unwrap_or(rest.len());
            if value.len() + end > MAX_FIELD_BYTES {
                return Err(Problem::new("A CSV field exceeds 64 KiB.").at(index, None));
            }
            value.extend_from_slice(&rest[..end]);
            self.pos += end;
            match rest.get(end) {
                Some(b'"') => {
                    return Err(
                        Problem::new("Quote a field that contains a double quote.").at(index, None)
                    );
                }
                Some(_) => return Ok(()),
                None => (),
            }
        }
    }
}

fn csv_rows<R: Read>(
    source: R,
    mut header: impl FnMut(&[SourceField]) -> Result<()>,
    mut row: impl FnMut(usize, Vec<Cell>) -> Result<()>,
) -> Result<usize> {
    let mut data = Bytes::new(source);
    // A UTF-8 byte order mark before the header is not part of the first name.
    if data.peek()? == Some(0xef) {
        let mut bom = [0u8; 3];
        for byte in &mut bom {
            *byte = data.next()?.unwrap_or(0);
        }
        if bom != [0xef, 0xbb, 0xbf] {
            return Err(Problem::new("CSV must be UTF-8."));
        }
    }
    let mut fields: Option<Vec<SourceField>> = None;
    let mut count = 0;
    let mut value = Vec::new();
    while data.peek()?.is_some() {
        let index = fields.as_ref().map_or(0, |_| count + 1);
        let width = fields.as_ref().map_or(MAX_FIELDS, Vec::len);
        let mut cells = Vec::with_capacity(width);
        let mut bytes = 0;
        loop {
            if cells.len() == MAX_FIELDS {
                return Err(Problem::new("The CSV record exceeds 1,600 fields.").at(index, None));
            }
            value.clear();
            let quoted = data.peek()? == Some(b'"');
            if quoted {
                data.next()?;
                loop {
                    let Some(c) = data.next()? else {
                        return Err(
                            Problem::new("An opening quote has no closing quote.").at(index, None)
                        );
                    };
                    if c == b'"' {
                        if data.peek()? != Some(b'"') {
                            break;
                        }
                        data.next()?;
                    }
                    if value.len() == MAX_FIELD_BYTES {
                        return Err(Problem::new("A CSV field exceeds 64 KiB.").at(index, None));
                    }
                    value.push(c);
                }
            } else {
                data.plain(&mut value, index)?;
            }
            bytes += value.len();
            if bytes > MAX_ROW_BYTES {
                return Err(Problem::new("A CSV record exceeds 1 MiB.").at(index, None));
            }
            cells.push(if !quoted && value.is_empty() {
                Cell::Null
            } else {
                Cell::Text(
                    std::str::from_utf8(&value)
                        .map_err(|_| Problem::new("CSV must be UTF-8.").at(index, None))?
                        .to_owned(),
                )
            });
            match data.peek()? {
                Some(b',') => {
                    data.next()?;
                }
                Some(b'\r') => {
                    data.next()?;
                    if data.peek()? == Some(b'\n') {
                        data.next()?;
                    }
                    break;
                }
                Some(b'\n') => {
                    data.next()?;
                    break;
                }
                None => break,
                _ => {
                    return Err(Problem::new("Unexpected content after a quoted CSV field.")
                        .at(index, None));
                }
            }
        }
        match &fields {
            None => {
                let names: Vec<_> = cells
                    .into_iter()
                    .map(|v| SourceField {
                        name: match v {
                            Cell::Text(s) => s,
                            _ => String::new(),
                        },
                        native_type: "CSV field".into(),
                    })
                    .collect();
                check_fields(&names)?;
                header(&names)?;
                fields = Some(names);
            }
            Some(names) => {
                if cells.len() != names.len() {
                    return Err(
                        Problem::new("The source row has a different number of fields.")
                            .at(index, None),
                    );
                }
                count += 1;
                row(index, cells)?;
            }
        }
    }
    if fields.is_none() {
        return Err(Problem::new("CSV requires a header row."));
    }
    Ok(count)
}

/// Refuses any JSON string longer than its escaped bound before serde
/// allocates scratch space for it. Each UTF-8 byte can take six escape bytes.
struct BoundedStrings<R> {
    inner: R,
    in_string: bool,
    escape: bool,
    run: usize,
}
const STRING_LIMIT: &str = "datastratum-json-string-limit";
impl<R: Read> Read for BoundedStrings<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        for &b in &buf[..n] {
            if self.in_string {
                if self.escape {
                    self.escape = false;
                } else if b == b'\\' {
                    self.escape = true;
                } else if b == b'"' {
                    self.in_string = false;
                    continue;
                }
                self.run += 1;
                if self.run > 6 * MAX_FIELD_BYTES {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, STRING_LIMIT));
                }
            } else if b == b'"' {
                self.in_string = true;
                self.run = 0;
            }
        }
        Ok(n)
    }
}

struct CellValue(Cell);
impl<'de> Deserialize<'de> for CellValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = CellValue;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a JSON value")
            }
            fn visit_unit<E>(self) -> std::result::Result<CellValue, E> {
                Ok(CellValue(Cell::Null))
            }
            fn visit_none<E>(self) -> std::result::Result<CellValue, E> {
                Ok(CellValue(Cell::Null))
            }
            fn visit_str<E: de::Error>(self, s: &str) -> std::result::Result<CellValue, E> {
                self.visit_string(s.to_owned())
            }
            fn visit_string<E: de::Error>(self, s: String) -> std::result::Result<CellValue, E> {
                if s.len() > MAX_FIELD_BYTES {
                    return Err(E::custom("JSON field exceeds 64 KiB."));
                }
                Ok(CellValue(Cell::Text(s)))
            }
            fn visit_bool<E>(self, _: bool) -> std::result::Result<CellValue, E> {
                Ok(CellValue(Cell::Unsupported))
            }
            fn visit_i64<E>(self, _: i64) -> std::result::Result<CellValue, E> {
                Ok(CellValue(Cell::Unsupported))
            }
            fn visit_u64<E>(self, _: u64) -> std::result::Result<CellValue, E> {
                Ok(CellValue(Cell::Unsupported))
            }
            fn visit_f64<E>(self, _: f64) -> std::result::Result<CellValue, E> {
                Ok(CellValue(Cell::Unsupported))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<CellValue, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(CellValue(Cell::Unsupported))
            }
            fn visit_map<M: MapAccess<'de>>(
                self,
                mut map: M,
            ) -> std::result::Result<CellValue, M::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(CellValue(Cell::Unsupported))
            }
        }
        d.deserialize_any(V)
    }
}

struct Object(Vec<(String, Cell)>);
impl<'de> Deserialize<'de> for Object {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = Object;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a flat row object")
            }
            fn visit_map<M: MapAccess<'de>>(
                self,
                mut map: M,
            ) -> std::result::Result<Object, M::Error> {
                let mut fields = Vec::new();
                let mut bytes = 0;
                while let Some(key) = map.next_key::<String>()? {
                    if fields.len() >= MAX_FIELDS || key.len() > 1024 || key.is_empty() {
                        return Err(de::Error::custom("Invalid or duplicate JSON field name."));
                    }
                    let CellValue(cell) = map.next_value()?;
                    if let Cell::Text(s) = &cell {
                        bytes += s.len();
                        if bytes > MAX_ROW_BYTES {
                            return Err(de::Error::custom("JSON row exceeds 1 MiB."));
                        }
                    }
                    fields.push((key, cell));
                }
                Ok(Object(fields))
            }
        }
        d.deserialize_map(Fields)
    }
}

struct Rows<'a, H, F> {
    problem: &'a mut Option<Problem>,
    header: H,
    row: F,
}
impl<H, F> Rows<'_, H, F> {
    fn fail<E: de::Error>(&mut self, p: Problem) -> E {
        *self.problem = Some(p);
        E::custom("Invalid import row.")
    }
}
impl<'de, H, F> Visitor<'de> for Rows<'_, H, F>
where
    H: FnMut(&[SourceField]) -> Result<()>,
    F: FnMut(usize, Vec<Cell>) -> Result<()>,
{
    type Value = usize;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an array of row objects")
    }
    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> std::result::Result<usize, A::Error> {
        let mut names: Option<Vec<String>> = None;
        let mut count = 0;
        loop {
            let index = count + 1;
            let next = seq.next_element::<Object>().map_err(|e| {
                // serde can include source fragments in type diagnostics. Only
                // our known parser messages may cross the native boundary.
                let cause = e.to_string();
                let message = [
                    "Invalid or duplicate JSON field name.",
                    "JSON field exceeds 64 KiB.",
                    "JSON row exceeds 1 MiB.",
                ]
                .into_iter()
                .find(|m| cause.starts_with(m))
                .unwrap_or(if cause.contains(STRING_LIMIT) {
                    "A JSON field exceeds the byte limit."
                } else {
                    "Expected a valid JSON row object."
                });
                self.fail(Problem::new(message).at(index, None))
            })?;
            let Some(Object(fields)) = next else {
                break;
            };
            if names.is_none() {
                {
                    let header: Vec<_> = fields
                        .iter()
                        .map(|(n, _)| SourceField {
                            name: n.clone(),
                            native_type: "JSON value".into(),
                        })
                        .collect();
                    check_fields(&header).map_err(|p| {
                        let p = if p.message.starts_with("Source field names") {
                            Problem::new("Invalid or duplicate JSON field name.")
                        } else {
                            p
                        };
                        self.fail(p.at(index, None))
                    })?;
                    (self.header)(&header).map_err(|p| self.fail(p))?;
                    names = Some(header.into_iter().map(|f| f.name).collect());
                }
            }
            let names = names.as_ref().expect("the first row set the fields");
            let in_order = fields.len() == names.len()
                && fields.iter().zip(names.iter()).all(|((k, _), n)| k == n);
            let values = if in_order {
                fields.into_iter().map(|(_, c)| c).collect()
            } else {
                let mut object = HashMap::with_capacity(fields.len());
                for (k, c) in fields {
                    if object.insert(k, c).is_some() {
                        return Err(self.fail(
                            Problem::new("Invalid or duplicate JSON field name.").at(index, None),
                        ));
                    }
                }
                let mut values = Vec::with_capacity(names.len());
                for name in names {
                    values.push(object.remove(name).ok_or_else(|| {
                        self.fail(
                            Problem::new("Every JSON row must supply the same fields.")
                                .at(index, Some(name)),
                        )
                    })?);
                }
                if !object.is_empty() {
                    return Err(self.fail(
                        Problem::new("This JSON row contains extra fields.").at(index, None),
                    ));
                }
                values
            };
            count += 1;
            (self.row)(index, values).map_err(|p| self.fail(p))?;
        }
        if names.is_none() {
            return Err(self.fail(Problem::new("JSON has no row objects.")));
        }
        Ok(count)
    }
}

fn json_rows<R: Read>(
    source: R,
    header: impl FnMut(&[SourceField]) -> Result<()>,
    row: impl FnMut(usize, Vec<Cell>) -> Result<()>,
) -> Result<usize> {
    let reader = io::BufReader::with_capacity(
        256 * 1024,
        BoundedStrings {
            inner: source,
            in_string: false,
            escape: false,
            run: 0,
        },
    );
    let mut decoder = serde_json::Deserializer::from_reader(reader);
    let report = |e: serde_json::Error| {
        if e.to_string().contains(STRING_LIMIT) {
            Problem::new("A JSON field exceeds the byte limit.")
        } else if e.is_io() {
            unreadable()
        } else {
            Problem::new(&format!(
                "Invalid JSON row data at line {}, column {}.",
                e.line(),
                e.column()
            ))
        }
    };
    let mut problem = None;
    let count = (&mut decoder)
        .deserialize_seq(Rows {
            problem: &mut problem,
            header,
            row,
        })
        .map_err(|e| problem.take().unwrap_or_else(|| report(e)))?;
    decoder.end().map_err(report)?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Collected = (Vec<String>, Vec<Vec<Option<String>>>);

    fn collect(format: ExportFormat, text: &str) -> Result<Collected> {
        let mut names = vec![];
        let mut rows = vec![];
        read_rows(
            format,
            text.as_bytes(),
            |f| {
                names = f.iter().map(|f| f.name.clone()).collect();
                Ok(())
            },
            |_, cells| {
                rows.push(
                    cells
                        .into_iter()
                        .map(|c| match c {
                            Cell::Null => None,
                            Cell::Text(s) => Some(s),
                            Cell::Unsupported => Some("?".into()),
                        })
                        .collect(),
                );
                Ok(())
            },
        )?;
        Ok((names, rows))
    }

    #[test]
    fn csv_streams_quotes_nulls_and_line_ends_like_the_whole_file_reader() {
        let text = "\u{feff}id,name\r\n1,\"a,\"\"b\"\"\r\nc\"\n2,\n3,\"\"";
        let (names, rows) = collect(ExportFormat::Csv, text).unwrap();
        assert_eq!(names, ["id", "name"]);
        assert_eq!(
            rows,
            [
                vec![Some("1".into()), Some("a,\"b\"\r\nc".into())],
                vec![Some("2".into()), None],
                vec![Some("3".into()), Some(String::new())],
            ]
        );
        let whole = decode(ExportFormat::Csv, text.as_bytes()).unwrap();
        assert_eq!(whole.row_count(), rows.len());
    }

    #[test]
    fn csv_rows_are_bounded_by_bytes_not_by_a_column_count() {
        let wide: Vec<_> = (0..200).map(|i| format!("c{i}")).collect();
        let text = format!("{}\n{}\n", wide.join(","), vec!["1"; 200].join(","));
        let (names, rows) = collect(ExportFormat::Csv, &text).unwrap();
        assert_eq!((names.len(), rows.len()), (200, 1));
        let big = "x".repeat(MAX_FIELD_BYTES);
        let row = vec![big.as_str(); 17].join(",");
        let header: Vec<_> = (0..17).map(|i| format!("c{i}")).collect();
        let issue =
            collect(ExportFormat::Csv, &format!("{}\n{row}\n", header.join(","))).unwrap_err();
        assert_eq!(issue.message, "A CSV record exceeds 1 MiB.");
        assert_eq!(issue.row, Some(1));
        let issue = collect(ExportFormat::Csv, "a\n\"x\"y\n").unwrap_err();
        assert_eq!(
            issue.message,
            "Unexpected content after a quoted CSV field."
        );
        let issue = collect(ExportFormat::Csv, "a,b\n1\n").unwrap_err();
        assert_eq!(issue.row, Some(1));
        assert!(collect(ExportFormat::Csv, "a\n\"open\n").is_err());
        assert!(collect(ExportFormat::Csv, "a,a\n1,2\n").is_err());
        assert!(collect(ExportFormat::Csv, "").is_err());
    }

    #[test]
    fn json_streams_rows_in_any_field_order_and_refuses_unbounded_strings() {
        let text = r#"[{"id":"1","n":null},{"n":"x","id":"2"},{"id":3,"n":[1,{"a":2}]}]"#;
        let (names, rows) = collect(ExportFormat::Json, text).unwrap();
        assert_eq!(names, ["id", "n"]);
        assert_eq!(
            rows,
            [
                vec![Some("1".into()), None],
                vec![Some("2".into()), Some("x".into())],
                vec![Some("?".into()), Some("?".into())],
            ]
        );
        let issue = collect(ExportFormat::Json, r#"[{"a":"1"},{"a":"1","b":"2"}]"#).unwrap_err();
        assert_eq!(issue.row, Some(2));
        let issue = collect(ExportFormat::Json, r#"[{"a":"1"},{"b":"1"}]"#).unwrap_err();
        assert_eq!(issue.message, "Every JSON row must supply the same fields.");
        let issue = collect(ExportFormat::Json, r#"[{"a":"1","a":"2"}]"#).unwrap_err();
        assert_eq!(issue.message, "Invalid or duplicate JSON field name.");
        let long = format!(r#"[{{"a":"{}"}}]"#, "\\u0041".repeat(MAX_FIELD_BYTES + 1));
        let issue = collect(ExportFormat::Json, &long).unwrap_err();
        assert_eq!(issue.message, "A JSON field exceeds the byte limit.");
        assert!(collect(ExportFormat::Json, "[]").is_err());
        assert!(collect(ExportFormat::Json, r#"[{"a":"1"}] x"#).is_err());
        assert!(collect(ExportFormat::Json, r#"{"a":"1"}"#).is_err());
    }

    #[test]
    fn a_callback_error_stops_the_read() {
        let mut seen = 0;
        let issue = read_rows(
            ExportFormat::Csv,
            "a\n1\n2\n3\n".as_bytes(),
            |_| Ok(()),
            |index, _| {
                seen += 1;
                if index == 2 {
                    Err(Problem::new("stop").at(index, None))
                } else {
                    Ok(())
                }
            },
        )
        .unwrap_err();
        assert_eq!((seen, issue.row), (2, Some(2)));
    }
}
