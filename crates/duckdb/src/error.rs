use std::{fmt, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Missing,
    Changed,
    Protected,
    Locked,
    Invalid,
    Permission,
    Limit,
    Unavailable,
    Stale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: Kind,
    pub native_type: Option<String>,
}
impl From<Kind> for Error {
    fn from(kind: Kind) -> Self {
        Self {
            kind,
            native_type: None,
        }
    }
}
impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Kind::Missing,
            io::ErrorKind::PermissionDenied => Kind::Permission,
            _ => Kind::Unavailable,
        }
        .into()
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.kind {
            Kind::Missing => "The selected source is missing. Choose the file again.",
            Kind::Changed => "The selected source changed. Choose the file again.",
            Kind::Protected => "This file is protected or cannot be safely opened as a local source.",
            Kind::Locked => "The database is locked or has an outstanding write-ahead log. Close the writer and try again.",
            Kind::Invalid => "The selected file could not be read as the requested source type.",
            Kind::Permission => "Read access to the selected source was denied.",
            Kind::Limit => "The source exceeds this preview’s supported size, type or execution limits.",
            Kind::Unavailable => "DuckDB could not complete the local source operation.",
            Kind::Stale => "The selected table no longer matches this session’s catalog.",
        })
    }
}
impl std::error::Error for Error {}
pub(crate) type Result<T> = std::result::Result<T, Error>;
