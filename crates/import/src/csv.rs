use super::*;

pub(super) fn decode(bytes: &[u8], format: ExportFormat) -> Result<Input> {
    let text = std::str::from_utf8(bytes).map_err(|_| Problem::new("CSV must be UTF-8."))?;
    let data = text.strip_prefix('\u{feff}').unwrap_or(text).as_bytes();
    let mut pos = 0;
    let mut output: Option<Input> = None;
    while pos < data.len() {
        let index = output.as_ref().map_or(0, |t| t.row_count() + 1);
        let mut row = Vec::new();
        loop {
            if row.len() == MAX_COLUMNS {
                return Err(Problem::new("The CSV record exceeds 64 fields.").at(index, None));
            }
            let quoted = data.get(pos) == Some(&b'"');
            let mut value = Vec::new();
            if quoted {
                pos += 1;
                loop {
                    let Some(&c) = data.get(pos) else {
                        return Err(
                            Problem::new("An opening quote has no closing quote.").at(index, None)
                        );
                    };
                    pos += 1;
                    if c == b'"' {
                        if data.get(pos) != Some(&b'"') {
                            break;
                        }
                        pos += 1;
                    }
                    if value.len() == MAX_FIELD_BYTES {
                        return Err(Problem::new("A CSV field exceeds 64 KiB.").at(index, None));
                    }
                    value.push(c);
                }
            } else {
                let start = pos;
                while pos < data.len() && !matches!(data[pos], b',' | b'\r' | b'\n') {
                    if data[pos] == b'"' {
                        return Err(Problem::new("Quote a field that contains a double quote.")
                            .at(index, None));
                    }
                    pos += 1;
                }
                if pos - start > MAX_FIELD_BYTES {
                    return Err(Problem::new("A CSV field exceeds 64 KiB.").at(index, None));
                }
                value.extend_from_slice(&data[start..pos]);
            }
            row.push(if !quoted && value.is_empty() {
                Cell::Null
            } else {
                Cell::Text(String::from_utf8(value).expect("validated CSV UTF-8"))
            });
            match data.get(pos) {
                Some(b',') => pos += 1,
                Some(b'\r') => {
                    pos += 1;
                    if data.get(pos) == Some(&b'\n') {
                        pos += 1;
                    }
                    break;
                }
                Some(b'\n') => {
                    pos += 1;
                    break;
                }
                None => break,
                _ => {
                    return Err(Problem::new("Unexpected content after a quoted CSV field.")
                        .at(index, None));
                }
            }
        }
        if let Some(t) = &mut output {
            t.push(row)?;
        } else {
            let fields = row
                .into_iter()
                .map(|v| SourceField {
                    name: match v {
                        Cell::Text(s) => s,
                        _ => String::new(),
                    },
                    native_type: "CSV field".into(),
                })
                .collect();
            output = Some(Input::new(format, fields)?);
        }
    }
    output.ok_or_else(|| Problem::new("CSV requires a header row."))
}
