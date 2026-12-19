//! Limits shared by every SQL editor: the per-connection statement time limit,
//! and the conservative test for a statement that may be stopped once its
//! result reaches the display cap.

use std::time::Duration;

/// The default time limit for a connection classified Production. Other
/// connections have no default limit.
pub const PRODUCTION_EDITOR_TIME_LIMIT_SECONDS: u32 = 120;
/// The longest limit an editor accepts: seven days.
pub const MAX_EDITOR_TIME_LIMIT_SECONDS: u32 = 7 * 24 * 60 * 60;

/// The longest a row of a query export waits in a partly filled page. Once the
/// oldest row of a page has waited this long, the next row that arrives sends
/// the page, so the export's progress shows rows that trickle in. A row is
/// therefore counted at most this long after the last counted row, plus the
/// wait for the next row.
pub const EXPORT_PAGE_WAIT: Duration = Duration::from_secs(2);

/// Resolve the time limit for one run.
///
/// `requested` is the operator's setting for this connection: `None` when the
/// operator has not chosen one, `Some(0)` for no limit, `Some(seconds)` for a
/// limit. Without a choice, a Production connection gets
/// [`PRODUCTION_EDITOR_TIME_LIMIT_SECONDS`] and every other connection gets none.
pub fn editor_time_limit(
    requested: Option<u32>,
    production: bool,
) -> Result<Option<Duration>, EditorTimeLimitError> {
    match requested {
        None if production => Ok(Some(Duration::from_secs(u64::from(
            PRODUCTION_EDITOR_TIME_LIMIT_SECONDS,
        )))),
        None | Some(0) => Ok(None),
        Some(seconds) if seconds > MAX_EDITOR_TIME_LIMIT_SECONDS => Err(EditorTimeLimitError),
        Some(seconds) => Ok(Some(Duration::from_secs(u64::from(seconds)))),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("The statement time limit must be between 1 second and 7 days, or no limit.")]
pub struct EditorTimeLimitError;

/// Whether a statement is plainly a read that may be stopped on the server
/// once its result reaches the display cap.
///
/// The test is deliberately conservative and is not a security boundary. It
/// accepts only text whose first keyword is `SELECT`, `WITH`, `TABLE`,
/// `VALUES` or `SHOW`, and that contains none of the words that can write,
/// lock for writing, call a routine, or start a new statement, anywhere in the
/// text, including comments and quoted text. Anything it refuses keeps the
/// older behavior: the result is read to its end and the rows past the cap
/// are discarded. A function called from a `SELECT` can still write; stopping
/// such a statement rolls back what it wrote, as a cancel would.
pub fn stoppable_read(sql: &str) -> bool {
    const FIRST: [&str; 5] = ["select", "with", "table", "values", "show"];
    const REFUSED: [&str; 24] = [
        "insert", "update", "delete", "merge", "replace", "upsert", "into", "copy", "call", "do",
        "exec", "execute", "create", "alter", "drop", "truncate", "grant", "revoke", "lock", "set",
        "load", "handler", "prepare", "begin",
    ];
    let bytes = sql.as_bytes();
    let mut i = 0;
    // Skip leading whitespace, line comments and plain block comments. A MySQL
    // executable comment (`/*!` or `/*+`) is refused.
    loop {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'(') {
            i += 1;
        }
        if bytes[i..].starts_with(b"--") || bytes[i..].starts_with(b"#") {
            match bytes[i..].iter().position(|&b| b == b'\n') {
                Some(end) => i += end + 1,
                None => return false,
            }
        } else if bytes[i..].starts_with(b"/*") {
            if matches!(bytes.get(i + 2), Some(b'!' | b'+')) {
                return false;
            }
            match sql[i + 2..].find("*/") {
                Some(end) => i += end + 4,
                None => return false,
            }
        } else {
            break;
        }
    }
    let words = || {
        sql.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|word| !word.is_empty())
    };
    let Some(first) = sql[i..]
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .find(|word| !word.is_empty())
    else {
        return false;
    };
    if !FIRST
        .iter()
        .any(|keyword| first.eq_ignore_ascii_case(keyword))
    {
        return false;
    }
    // Several statements in one text are never stopped.
    let trimmed = sql.trim_end_matches(|c: char| c.is_whitespace() || c == ';');
    if trimmed.contains(';') {
        return false;
    }
    !words().any(|word| {
        REFUSED
            .iter()
            .any(|refused| word.eq_ignore_ascii_case(refused))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_defaults_to_two_minutes_and_others_to_none() {
        assert_eq!(
            editor_time_limit(None, true),
            Ok(Some(Duration::from_secs(120)))
        );
        assert_eq!(editor_time_limit(None, false), Ok(None));
        assert_eq!(editor_time_limit(Some(0), true), Ok(None));
        assert_eq!(
            editor_time_limit(Some(30), false),
            Ok(Some(Duration::from_secs(30)))
        );
        assert_eq!(
            editor_time_limit(Some(MAX_EDITOR_TIME_LIMIT_SECONDS + 1), false),
            Err(EditorTimeLimitError)
        );
    }

    #[test]
    fn only_plain_reads_may_be_stopped() {
        for sql in [
            "SELECT * FROM big",
            "  -- comment\n select id from big order by id;",
            "/* plain */ (SELECT 1) UNION ALL (SELECT 2)",
            "WITH t AS (SELECT 1) SELECT * FROM t",
            "TABLE big",
            "VALUES (1), (2)",
            "show processlist",
        ] {
            assert!(stoppable_read(sql), "{sql}");
        }
        for sql in [
            "",
            "-- only a comment",
            "INSERT INTO t SELECT 1",
            "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
            "SELECT * FROM t FOR UPDATE",
            "SELECT * INTO new_table FROM t",
            "/*!50000 DELETE FROM t */ SELECT 1",
            "SELECT 1; SELECT 2",
            "CALL p()",
            "UPDATE t SET a = 1 RETURNING *",
            "EXPLAIN ANALYZE DELETE FROM t",
            "SELECT 'insert'",
        ] {
            assert!(!stoppable_read(sql), "{sql}");
        }
    }
}
