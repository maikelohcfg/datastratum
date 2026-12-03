//! Take one SELECT statement out of a completed draft turn's reply.
//!
//! The reply is untrusted model text. This module decides whether the desktop may offer it to an
//! SQL editor as unsent text. It never connects to a database and never runs anything. Parsing is
//! not a security boundary: a SELECT can still call a function that changes data, so the operator
//! reviews the statement and runs it with the editor's ordinary actions and protections.
use datastratum_core::{HistoryStatementKind, MAX_AI_SQL_DRAFT_BYTES};
use datastratum_sql_text::{Scope, history_template, plan};

/// Keywords that make a parsed query write, lock rows or create something. The match is on whole
/// words anywhere in the text, so a literal or comment containing one also withholds the draft.
const WRITES: [&str; 6] = ["insert", "update", "delete", "merge", "into", "share"];

fn fenced(reply: &str) -> Option<Vec<String>> {
    let mut blocks = Vec::new();
    let mut open: Option<(bool, String)> = None;
    for line in reply.lines() {
        let Some(info) = line.trim().strip_prefix("```") else {
            if let Some((_, body)) = open.as_mut() {
                body.push_str(line);
                body.push('\n');
            }
            continue;
        };
        match open.take() {
            Some((sql, body)) => {
                if !info.is_empty() {
                    return None;
                }
                if sql {
                    blocks.push(body);
                }
            }
            None => {
                let sql = ["", "sql", "postgresql", "postgres", "pgsql"]
                    .contains(&info.trim().to_ascii_lowercase().as_str());
                open = Some((sql, String::new()));
            }
        }
    }
    // An unterminated fence has no reliable end.
    open.is_none().then_some(blocks)
}

/// Characters the panel shows as an escape, so the text shown is the text opened: C0 and C1
/// controls other than newline and tab, and the format (Cf), line separator (Zl) and paragraph
/// separator (Zp) categories of Unicode 16.0, with their blocks' unassigned neighbours.
fn hidden(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(c, '\u{00AD}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}'
            | '\u{0890}'..='\u{0891}' | '\u{08E2}' | '\u{180E}' | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}' | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E007F}')
}

fn writes(sql: &str) -> bool {
    sql.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|word| WRITES.iter().any(|w| word.eq_ignore_ascii_case(w)))
}

/// The statement an SQL editor may receive, or `None` when the reply is not exactly one SELECT.
pub(super) fn extract(reply: &str) -> Option<String> {
    let reply = reply.replace("\r\n", "\n");
    let blocks = fenced(&reply)?;
    let candidate = match blocks.as_slice() {
        // A model that ignores the format may answer with the bare statement.
        [] if !reply.contains("```") => reply.as_str(),
        [one] => one.as_str(),
        _ => return None,
    };
    let sql = candidate.trim();
    if sql.is_empty()
        || sql.len() > MAX_AI_SQL_DRAFT_BYTES
        || sql.chars().any(hidden)
        || writes(sql)
    {
        return None;
    }
    let units = sql.encode_utf16().count() as u32;
    let statements = plan(sql, 0, units, Scope::All).ok()?;
    let [statement] = statements.as_slice() else {
        return None;
    };
    (history_template(statement).0 == HistoryStatementKind::Select).then(|| sql.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUERY: &str = "SELECT \"id\", \"placed_at\"\nFROM public.orders\nWHERE \"customer_id\" = $1\nORDER BY \"placed_at\" DESC\nLIMIT 20;";

    #[test]
    fn one_fenced_select_becomes_a_draft() {
        for reply in [
            format!("```sql\n{QUERY}\n```\nIt lists a customer's latest orders."),
            format!(
                "Here is the query:\r\n\r\n```SQL\r\n{}\r\n```",
                QUERY.replace('\n', "\r\n")
            ),
            format!("```\n{QUERY}\n```"),
            format!("  ```postgresql\n\n{QUERY}\n\n  ```  "),
            format!("```python\nprint(1)\n```\n```sql\n{QUERY}\n```"),
            QUERY.to_owned(),
        ] {
            assert_eq!(extract(&reply).as_deref(), Some(QUERY), "{reply}");
        }
        // Visible text outside ASCII is not refused, nor is a tab.
        let visible = "SELECT\t'Zoë · 北京 · \u{1F600}' AS \"名\"";
        assert_eq!(extract(visible).as_deref(), Some(visible));
        let cte = "WITH recent AS (SELECT id FROM public.orders) SELECT id FROM recent";
        assert_eq!(
            extract(&format!("```sql\n{cte}\n```")).as_deref(),
            Some(cte)
        );
    }

    #[test]
    fn anything_else_is_withheld() {
        let long = format!("SELECT '{}'", "x".repeat(MAX_AI_SQL_DRAFT_BYTES));
        for sql in [
            "UPDATE public.orders SET customer_id = 1",
            "DELETE FROM public.orders",
            "DROP TABLE public.orders",
            "TRUNCATE public.orders",
            "INSERT INTO public.orders (id) VALUES (1)",
            "SELECT 1; DROP TABLE public.orders",
            "SELECT 1; SELECT 2",
            "SELECT id INTO scratch FROM public.orders",
            "SELECT id FROM public.orders FOR UPDATE",
            "SELECT id FROM public.orders FOR NO KEY UPDATE",
            "SELECT id FROM public.orders FOR KEY SHARE",
            "WITH gone AS (DELETE FROM public.orders RETURNING id) SELECT id FROM gone",
            "CALL archive_orders()",
            "DO $$ BEGIN DELETE FROM public.orders; END $$",
            "COPY public.orders TO STDOUT",
            "EXPLAIN ANALYZE SELECT 1",
            "VALUES (1)",
            "SET search_path = other",
            "SELECT 'delete'",
            "SELECT id FROM",
            "\\copy public.orders to 'out.csv'",
            "SELECT 1 -- \u{202E}",
            "SELECT 1 \u{0007}",
            // Invisible in an editor: soft hyphen, tag characters and the Mongolian vowel separator.
            "SELECT 'a\u{00AD}b'",
            "SELECT 1 -- \u{E0020}\u{E0064}\u{E007F}",
            "SELECT 1 /* \u{E0001} */",
            "SELECT 'a\u{180E}b'",
            "SELECT '\u{0600}'",
            "SELECT '\u{1D173}'",
            "SELECT 1 -- \u{2028}x",
            "SELECT 1 -- \u{0085}x",
            "SELECT 1\r-- x",
            long.as_str(),
            "",
        ] {
            assert_eq!(extract(&format!("```sql\n{sql}\n```")), None, "{sql}");
            assert_eq!(extract(sql), None, "{sql}");
        }
        // More than one statement block, an unterminated block or prose around a bare statement.
        assert_eq!(
            extract(&format!("```sql\n{QUERY}\n```\n```sql\n{QUERY}\n```")),
            None
        );
        assert_eq!(extract(&format!("```sql\n{QUERY}")), None);
        assert_eq!(extract(&format!("```python\n{QUERY}\n```")), None);
        assert_eq!(extract(&format!("Run this: {QUERY}")), None);
        assert_eq!(extract("The selected columns cannot answer that."), None);
    }
}
