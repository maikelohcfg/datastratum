use crate::{Column, Engine, Kind, Result, Selection, SourceKind, Value, literal, preview};
use std::{path::Path, time::Duration};

/// Decode a single user-granted Parquet file through the pinned, restricted reader.
/// The caller supplies the already reviewed source snapshot. Unsupported physical
/// types expose their names for mapping and their contents never enter the preview.
pub fn read_import_parquet<E>(
    path: &Path,
    state: &Path,
    expected: &[u8],
    mut accept: impl FnMut(&[Column], Option<Vec<Value>>) -> std::result::Result<(), E>,
) -> Result<std::result::Result<(), E>> {
    if expected.len() > 32 * 1024 * 1024 {
        return Err(Kind::Limit.into());
    }
    let selection = Selection::capture(path, state, SourceKind::Parquet)?;
    #[cfg(windows)]
    let (native_path, locked_file) = selection.file.lock_parquet_for_import()?;
    if !selection.matches_bytes(expected)? {
        return Err(Kind::Changed.into());
    }
    #[cfg(unix)]
    let (fields, data) = decode_snapshot(expected)?;
    #[cfg(windows)]
    let (fields, data) = decode(&locked_file, &native_path.path)?;
    if !selection.matches_bytes(expected)? {
        return Err(Kind::Changed.into());
    }
    if let Err(e) = accept(&fields, None) {
        return Ok(Err(e));
    }
    for row in data.rows {
        if let Err(e) = accept(&fields, Some(row)) {
            return Ok(Err(e));
        }
    }
    Ok(Ok(()))
}

#[cfg(unix)]
pub(super) fn decode_snapshot(bytes: &[u8]) -> Result<(Vec<Column>, crate::Preview)> {
    use std::{
        io::Write,
        os::unix::fs::{MetadataExt, PermissionsExt},
    };
    let mut file = tempfile::tempfile()?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    if file.metadata()?.nlink() != 0 {
        return Err(Kind::Protected.into());
    }
    datastratum_workspace::unix_permissions::check_private(&file).map_err(|_| Kind::Protected)?;
    file.write_all(bytes)?;
    decode(&file, &crate::source::descriptor_path(&file))
}

fn decode(file: &std::fs::File, path: &Path) -> Result<(Vec<Column>, crate::Preview)> {
    crate::source::check_parquet(file)?;
    let path = path.to_str().ok_or(Kind::Invalid)?;
    let engine = Engine::open(None)?;
    engine.timed(|| {
        engine.restrict_to_parquet(path)?;
        engine.execute("SET lock_configuration=true")
    })?;
    engine.read_for(Duration::from_secs(30), || {
        let (mut fields, limited) = preview::parquet_columns(&engine, path)?;
        if limited {
            return Err(Kind::Limit.into());
        }
        let names = physical_names(&engine, path)?;
        if names.len() != fields.len() {
            return Err(Kind::Invalid.into());
        }
        let mut projection = Vec::with_capacity(fields.len());
        let mut selected = Vec::with_capacity(fields.len());
        let mut aliases = Vec::with_capacity(fields.len());
        for (i, (col, name)) in fields.iter_mut().zip(names).enumerate() {
            // SQL identifiers in DuckDB fold ASCII case. Positional aliases
            // preserve e.g. "code" and "CODE" from PostgreSQL exports.
            col.name = name;
            aliases.push(format!("f{i}"));
            if matches!(col.native_type.as_str(), "BIGINT" | "VARCHAR")
                || col.native_type.starts_with("DECIMAL(")
            {
                projection.push(format!("src.f{i}"));
                selected.push(col.clone());
            } else {
                projection.push(format!("NULL::VARCHAR AS f{i}"));
                selected.push(Column {
                    name: col.name.clone(),
                    native_type: "VARCHAR".into(),
                });
            }
        }
        let sql = format!(
            "SELECT {} FROM {} AS src({})",
            projection.join(", "),
            preview::parquet(path),
            aliases.join(", ")
        );
        let decoded_limit = 64 * 1024 * 1024;
        let row_overhead =
            std::mem::size_of::<Vec<Value>>() + selected.len() * std::mem::size_of::<Value>();
        let row_limit = (decoded_limit / row_overhead).min(100_000);
        let data = preview::bounded_projection(&engine, &sql, selected, row_limit, decoded_limit)?;
        if data.limited {
            return Err(Kind::Limit.into());
        }
        Ok((fields, data))
    })
}

// parquet_schema lists the root and all descendants in pre-order. The engine's
// projected names may already have acquired deduplication suffixes.
fn physical_names(engine: &Engine, path: &str) -> Result<Vec<String>> {
    let sql = format!(
        "SELECT name, coalesce(num_children,0)::VARCHAR FROM system.main.parquet_schema({}) LIMIT 1026",
        literal(path)
    );
    let (rows, clipped) = engine.strings(&sql, 2, 1025, 64 * 1024)?;
    if clipped {
        return Err(Kind::Limit.into());
    }
    let mut rows = rows.into_iter().map(|row| {
        let mut cells = row.into_iter();
        let name = cells.next().flatten().ok_or(Kind::Invalid)?;
        let children: usize = cells
            .next()
            .flatten()
            .and_then(|v| v.parse().ok())
            .ok_or(Kind::Invalid)?;
        if children > 1024 {
            return Err(Kind::Limit);
        }
        Ok((name, children))
    });
    let (_, count) = rows.next().ok_or(Kind::Invalid)??;
    if count == 0 || count > 64 {
        return Err(Kind::Limit.into());
    }
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        let (name, mut descendants) = rows.next().ok_or(Kind::Invalid)??;
        names.push(name);
        while descendants > 0 {
            let (_, children) = rows.next().ok_or(Kind::Invalid)??;
            descendants = descendants - 1 + children;
        }
    }
    if rows.next().is_some() {
        return Err(Kind::Invalid.into());
    }
    Ok(names)
}
