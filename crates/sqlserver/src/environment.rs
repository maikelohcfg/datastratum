use crate::{Connect, Error, Kind};
use std::{env, fs, io::Read, path::Path};

impl Connect {
    /// Read launcher settings in the native process. Passwords and CA contents
    /// do not traverse desktop IPC, appear in a receipt, or enter command-line arguments.
    pub fn from_environment() -> Result<Self, Error> {
        fn required(name: &str) -> Result<String, Error> {
            env::var(name).map_err(|_| Error::new(Kind::Invalid))
        }
        let port = match env::var("MSSQL_PORT") {
            Ok(s) => s.parse().map_err(|_| Error::new(Kind::Invalid))?,
            Err(env::VarError::NotPresent) => 1433,
            Err(_) => return Err(Error::new(Kind::Invalid)),
        };
        let ca_pem = env::var_os("MSSQL_CA_FILE")
            .map(|p| read_ca(Path::new(&p)))
            .transpose()?;
        let config = Self {
            host: required("MSSQL_HOST")?,
            port,
            database: required("MSSQL_DATABASE")?,
            user: required("MSSQL_USER")?,
            password: required("MSSQL_PASSWORD")?,
            ca_pem,
        };
        Ok(config)
    }
}
fn read_ca(path: &Path) -> Result<Vec<u8>, Error> {
    const LIMIT: u64 = 256 * 1024;
    let invalid = || Error::new(Kind::Invalid);
    let validate = |m: fs::Metadata| {
        if m.is_file() && (1..=LIMIT).contains(&m.len()) {
            Ok(())
        } else {
            Err(invalid())
        }
    };
    validate(fs::metadata(path).map_err(|_| invalid())?)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let file = options.open(path).map_err(|_| invalid())?;
    validate(file.metadata().map_err(|_| invalid())?)?;
    let mut pem = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut pem)
        .map_err(|_| invalid())?;
    if pem.is_empty() || pem.len() as u64 > LIMIT {
        return Err(invalid());
    }
    Ok(pem)
}
