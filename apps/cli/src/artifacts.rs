use clap::Args;
use datastratum_application::{
    comparison::Comparison,
    connection::{ConnectionMode, LauncherConnection},
};
use datastratum_core::{ExportFormat, TableQuery};
use datastratum_export::{ExportColumn, ExportWriter};
use datastratum_postgres::{
    snapshot::{self, PortableCapture},
    table::Table,
};
use serde::Serialize;
use serde_json::json;
use std::{
    error::Error,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub(super) type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Args)]
pub struct Capture {
    #[arg(long, default_value = "public")]
    schema: String,
    #[arg(long)]
    output: PathBuf,
}

#[derive(Args)]
pub struct Diff {
    /// Reference snapshot, describing the desired schema.
    #[arg(long)]
    reference: PathBuf,
    #[arg(long)]
    target: PathBuf,
    #[arg(long, default_value_t = 0)]
    offset: u32,
}

#[derive(Args)]
pub struct Export {
    #[arg(long, default_value = "public")]
    schema: String,
    #[arg(long)]
    table: String,
    /// New .csv, .json or .parquet output file.
    #[arg(long)]
    output: PathBuf,
    /// Prefix formula-like headers and text with an apostrophe in a .csv file.
    #[arg(long)]
    spreadsheet_safe: bool,
}

pub(super) fn print(data: &impl Serialize) -> Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, data)?;
    out.write_all(b"\n")?;
    Ok(())
}

fn temporary(path: &Path) -> Result<NamedTempFile> {
    if path.symlink_metadata().is_ok() {
        return Err("Choose an unused output filename.".into());
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    #[cfg(unix)]
    let file = NamedTempFile::new_in(parent)?;
    #[cfg(windows)]
    let file = tempfile::Builder::new().make_in(parent, |path| {
        datastratum_workspace::windows_acl::create_private_file(path, false)
    })?;
    Ok(file)
}

fn publish(temp: NamedTempFile, path: &Path) -> Result<()> {
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)?;
    Ok(())
}

pub(super) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut temp = temporary(path)?;
    serde_json::to_writer(&mut temp, value)?;
    temp.write_all(b"\n")?;
    publish(temp, path)
}

pub async fn capture(args: Capture, mode: ConnectionMode) -> Result<()> {
    let mut session = LauncherConnection::from_environment(mode)?
        .connect()
        .await?;
    let schema = snapshot::capture(&mut session, &args.schema).await?;
    session.close().await?;
    let capture = PortableCapture::from(schema);
    write_json(&args.output, &capture)?;
    print(
        &json!({"output":args.output,"fingerprint":capture.fingerprint,"tables":capture.content.tables.len()}),
    )
}

pub(super) fn read_regular(path: &Path, max: usize) -> Result<Vec<u8>> {
    fn validate(metadata: &std::fs::Metadata, max: usize) -> Result<()> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err("Choose a regular file.".into());
            }
        }
        if !metadata.is_file() {
            return Err("Choose a regular file.".into());
        }
        if metadata.len() > max as u64 {
            return Err("File exceeds the byte limit.".into());
        }
        Ok(())
    }
    validate(&path.symlink_metadata()?, max)?;
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NOCTTY | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    validate(&file.metadata()?, max)?;
    let mut bytes = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err("File exceeds the byte limit.".into());
    }
    Ok(bytes)
}

fn load(path: &Path) -> Result<PortableCapture> {
    const LIMIT: usize = 2 * snapshot::BYTE_LIMIT + 1024;
    let bytes = read_regular(path, LIMIT)?;
    let capture: PortableCapture = serde_json::from_slice(&bytes)?;
    capture.verify()?;
    Ok(capture)
}

pub fn diff(args: Diff) -> Result<()> {
    let left = load(&args.reference)?;
    let right = load(&args.target)?;
    let comparison = Comparison::new(
        format!("reference:{}", left.fingerprint),
        format!("target:{}", right.fingerprint),
        left.content,
        right.content,
    )
    .ok_or("Compare two captures of the same schema and format.")?;
    print(&comparison.page(None, args.offset))
}

pub async fn export(args: Export, mode: ConnectionMode) -> Result<()> {
    let format = [ExportFormat::Csv, ExportFormat::Json, ExportFormat::Parquet]
        .into_iter()
        .find(|f| {
            args.output
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case(f.extension()))
        })
        .ok_or("Choose a .csv, .json or .parquet output file.")?;
    let format = match (format, args.spreadsheet_safe) {
        (ExportFormat::Csv, true) => ExportFormat::SpreadsheetCsv,
        (_, true) => return Err("--spreadsheet-safe requires a .csv output file.".into()),
        (format, false) => format,
    };
    let destination = temporary(&args.output)?;
    let source = LauncherConnection::from_environment(mode)?;
    let mut metadata = source.connect().await?;
    let table = Table::describe(&mut metadata, &args.schema, &args.table).await?;
    let columns = table
        .visible_columns()
        .map(|c| ExportColumn {
            name: c.name.clone(),
            type_oid: c.type_oid,
            type_modifier: c.type_modifier(),
            nullable: c.nullable,
        })
        .collect();
    let mut writer = ExportWriter::new(destination.as_file().try_clone()?, format, columns)?;
    let mut read = source.connect().await?;
    let mut write_error = None;
    let result = table
        .stream_export_until(
            &mut read,
            &TableQuery::default(),
            |rows| {
                let accepted = writer.write_page(&rows).map(|_| ()).map_err(|e| {
                    write_error = Some(e);
                });
                std::future::ready(accepted)
            },
            async {
                let _ = tokio::signal::ctrl_c().await;
            },
        )
        .await;
    let closed = read.close().await;
    let origin_closed = metadata.close().await;
    if let Some(error) = write_error {
        return Err(error.into());
    }
    result?;
    closed?;
    origin_closed?;
    let progress = writer.finish()?;
    publish(destination, &args.output)?;
    print(
        &json!({"output":args.output,"rows":progress.rows,"bytes":progress.bytes,"format":format}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn regular_file_limit_includes_every_input_byte() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("saved.sql");
        std::fs::write(&path, b"0123").unwrap();
        assert!(read_regular(&path, 3).is_err());
        assert_eq!(read_regular(&path, 4).unwrap(), b"0123");
        assert!(read_regular(temp.path(), 4).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn symlinks_and_fifos_are_rejected_before_reading() {
        use std::{
            ffi::CString,
            os::unix::{ffi::OsStrExt, fs::symlink},
        };
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let link = temp.path().join("link");
        let fifo = temp.path().join("fifo");
        std::fs::write(&source, b"protected").unwrap();
        symlink(source, &link).unwrap();
        let cpath = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) }, 0);
        assert!(read_regular(&link, 8).is_err());
        assert!(read_regular(&fifo, 8).is_err());
    }
}
