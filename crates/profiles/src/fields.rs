use datastratum_core::{ProfileFields, SshSettings};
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

pub fn validate(fields: &ProfileFields) -> Result<(), Error> {
    if fields.name.len() > 280 || fields.name.chars().count() > 70 || !plain(&fields.name) {
        return Err(Error::InvalidField("profile name"));
    }
    if canonical_host(&fields.host).is_none() {
        return Err(Error::InvalidField("database host"));
    }
    if fields.port == 0 {
        return Err(Error::InvalidField("database port"));
    }
    let username_max = if let Some(mongo) = &fields.mongo {
        if fields.ssh.is_some() {
            return Err(Error::InvalidField("MongoDB transport"));
        }
        for name in std::iter::once(&fields.database).chain(mongo.auth_database.as_ref()) {
            if name.len() > 63 || !plain(name) || name.contains(['/', '\\', '.', ' ', '"', '$']) {
                return Err(Error::InvalidField("MongoDB database name"));
            }
        }
        if mongo
            .ca
            .as_ref()
            .is_some_and(|ca| !crate::ca::valid_identity(ca))
        {
            return Err(Error::InvalidCa);
        }
        256
    } else {
        if fields.database.len() > 63 || !plain(&fields.database) {
            return Err(Error::InvalidField("database name"));
        }
        63
    };
    if fields.username.len() > username_max || !plain(&fields.username) {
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

/// The environment and display name are labels. Database destination, login,
/// route and storage mode determine whether a credential can be carried over.
pub fn same_credential_target(a: &ProfileFields, b: &ProfileFields) -> bool {
    let same_engine_target = match (&a.mongo, &b.mongo) {
        (None, None) => true,
        (Some(left), Some(right)) => {
            a.authentication_database() == b.authentication_database()
                && left.ca.as_ref().map(|ca| &ca.sha256) == right.ca.as_ref().map(|ca| &ca.sha256)
        }
        _ => false,
    };
    same_engine_target
        && a.port == b.port
        && a.database == b.database
        && a.username == b.username
        && a.storage == b.storage
        && same_host(&a.host, &b.host)
        && same_route(a.ssh.as_ref(), b.ssh.as_ref())
}
