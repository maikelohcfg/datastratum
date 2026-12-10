use datastratum_core::{MysqlProfileEngine, ProfileFields, SshSettings};
use std::net::IpAddr;

use crate::Error;

/// Bare canonical IP literal or lowercase DNS name; an absolute DNS name
/// retains its trailing root dot. Use the same value for transport and trust.
pub fn canonical_host(input: &str) -> Option<String> {
    if input.is_empty() || input.len() > 253 || !input.is_ascii() {
        return None;
    }
    if let Some(ip) = input.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return ip
            .parse::<std::net::Ipv6Addr>()
            .ok()
            .map(|ip| ip.to_string());
    }
    if let Ok(ip) = input.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    let dns = input.strip_suffix('.').unwrap_or(input);
    if dns.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return None;
    }
    let valid = dns.split('.').all(|part| {
        let label = part.as_bytes();
        !label.is_empty()
            && label.len() <= 63
            && label[0].is_ascii_alphanumeric()
            && label[label.len() - 1].is_ascii_alphanumeric()
            && label
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    });
    // A trailing root dot bypasses resolver search domains. Preserve the
    // difference between a relative hostname and its absolute spelling.
    valid.then(|| input.to_ascii_lowercase())
}

fn plain(text: &str) -> bool {
    if text.is_empty()
        || text.trim() != text
        || text.chars().any(char::is_control)
        || text.contains("://")
    {
        return false;
    }
    // Catch accidentally pasted libpq keyword/value strings, including gaps
    // around '='. Errors must never echo any value from these inputs.
    let lower = text.to_ascii_lowercase();
    if ["postgres:", "postgresql:", "ssh:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        return false;
    }
    !lower.match_indices('=').any(|(offset, _)| {
        let key = lower[..offset]
            .trim_end()
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next();
        matches!(
            key,
            Some("password" | "passfile" | "sslpassword" | "host" | "hostaddr" | "user" | "dbname")
        )
    })
}

fn ssh_user(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 255
        && !text.starts_with('-')
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'@' | b'\\' | b'$')
        })
}

pub fn logical_database(value: &str) -> Result<u32, Error> {
    let invalid = Error::InvalidField("logical database (use 0 through 2147483647)");
    if value.is_empty()
        || value.len() > 10
        || (value.len() > 1 && value.starts_with('0'))
        || !value.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid);
    }
    value.parse::<i32>().map(|n| n as u32).map_err(|_| invalid)
}

/// Check the engine and transport even while the other form fields are incomplete.
pub fn validate_transport(fields: &ProfileFields) -> Result<(), Error> {
    let engines = [
        fields.key.is_some(),
        fields.mongo.is_some(),
        fields.mysql.is_some(),
        fields.sqlserver.is_some(),
    ];
    if engines.into_iter().filter(|enabled| *enabled).count() > 1 {
        return Err(Error::InvalidField("database engine settings"));
    }
    if !fields.uses_tls() && fields.ca().is_some() {
        return Err(Error::InvalidField("certificate authority without TLS"));
    }
    if fields.sqlserver.is_some() && !fields.uses_password() {
        return Err(Error::InvalidField(
            "SQL Server authentication (use a SQL login password)",
        ));
    }
    // Every saved network engine may route through a pinned bastion. Local
    // file engines (SQLite, DuckDB) are not saved profiles and have no route.
    Ok(())
}

pub fn validate(fields: &ProfileFields) -> Result<(), Error> {
    validate_transport(fields)?;
    if fields.name.len() > 280 || fields.name.chars().count() > 70 || !plain(&fields.name) {
        return Err(Error::InvalidField("profile name"));
    }
    if canonical_host(&fields.host).is_none() {
        return Err(Error::InvalidField("database host"));
    }
    if fields.port == 0 {
        return Err(Error::InvalidField("database port"));
    }
    if fields.ca().is_some_and(|ca| !crate::ca::valid_identity(ca)) {
        return Err(Error::InvalidCa);
    }
    let username_too_long = if fields.key.is_some() {
        logical_database(fields.initial_database())?;
        fields.username.len() > 255
    } else if let Some(mongo) = &fields.mongo {
        for name in std::iter::once(fields.initial_database()).chain(mongo.auth_database.as_deref())
        {
            if name.len() > 63 || !plain(name) || name.contains(['/', '\\', '.', ' ', '"', '$']) {
                return Err(Error::InvalidField("MongoDB database name"));
            }
        }
        if !fields.uses_password() && mongo.auth_database.is_some() {
            return Err(Error::InvalidField(
                "authentication database without credentials",
            ));
        }
        fields.username.len() > 256
    } else if fields.sqlserver.is_some() {
        let database = fields.initial_database();
        if database.encode_utf16().count() > 128 || !plain(database) {
            return Err(Error::InvalidField("SQL Server database name"));
        }
        fields.username.encode_utf16().count() > 128
    } else if let Some(mysql) = &fields.mysql {
        if !fields.database.is_empty()
            && (fields.database.chars().count() > 64 || !plain(&fields.database))
        {
            return Err(Error::InvalidField("database name"));
        }
        let limit = match mysql.engine {
            MysqlProfileEngine::Mysql => 32,
            MysqlProfileEngine::Mariadb => 128,
        };
        fields.username.chars().count() > limit
    } else {
        if fields.database.len() > 63 || !plain(fields.initial_database()) {
            return Err(Error::InvalidField("database name"));
        }
        fields.username.len() > 63
    };
    let anonymous = !fields.uses_password() && (fields.key.is_some() || fields.mongo.is_some());
    let valid_username = if anonymous {
        fields.username.is_empty()
    } else {
        !username_too_long && plain(&fields.username)
    };
    if !valid_username {
        return Err(Error::InvalidField("database user"));
    }
    if let Some(ssh) = &fields.ssh {
        if canonical_host(&ssh.host).is_none() {
            return Err(Error::InvalidField("bastion host"));
        }
        if ssh.port == 0 {
            return Err(Error::InvalidField("bastion port"));
        }
        if !ssh_user(&ssh.username) {
            return Err(Error::InvalidField("SSH user"));
        }
    }
    Ok(())
}

fn same_host(a: &str, b: &str) -> bool {
    canonical_host(a).is_some_and(|a| canonical_host(b).as_ref() == Some(&a))
}

fn same_route(a: Option<&SshSettings>, b: Option<&SshSettings>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.port == b.port && a.username == b.username && same_host(&a.host, &b.host)
        }
        _ => false,
    }
}

/// Passwords belong to the server login and its trust settings. MongoDB's
/// authentication database is part of that login even when its working database changes.
pub fn same_credential_target(a: &ProfileFields, b: &ProfileFields) -> bool {
    validate_transport(a).is_ok()
        && validate_transport(b).is_ok()
        && a.engine() == b.engine()
        && a.uses_password()
        && b.uses_password()
        && a.uses_tls() == b.uses_tls()
        && (a.mongo.is_none() || a.authentication_database() == b.authentication_database())
        && a.ca().map(|ca| &ca.sha256) == b.ca().map(|ca| &ca.sha256)
        && a.port == b.port
        && a.username == b.username
        && a.storage == b.storage
        && same_host(&a.host, &b.host)
        && same_route(a.ssh.as_ref(), b.ssh.as_ref())
}
