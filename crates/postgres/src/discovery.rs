use super::{Error, Event, PageLimits, Session};
use datastratum_core::Value;
use std::future::ready;

const DATABASES: &str = r#"
SELECT d.datname::pg_catalog.text
FROM pg_catalog.pg_database d
WHERE d.datallowconn AND pg_catalog.has_database_privilege(d.oid, 'CONNECT')
  AND ($1::pg_catalog.text IS NULL OR d.datname::pg_catalog.text COLLATE pg_catalog."C" OPERATOR(pg_catalog.>) $1)
ORDER BY d.datname::pg_catalog.text COLLATE pg_catalog."C" LIMIT 41"#;

impl Session {
    /// Read 40 connectable names plus one lookahead, using this session's role.
    pub async fn discover_databases(&mut self, after: Option<&str>) -> Result<Vec<String>, Error> {
        if after.is_some_and(|name| name.is_empty() || name.len() > 63 || name.contains('\0')) {
            return Err(Error::InvalidValue("database cursor".into()));
        }
        let mut names = Vec::new();
        self.operation()?
            .run(DATABASES, &[&after], PageLimits::default(), |event| {
                if let Event::Page(page) = event {
                    for row in page.rows {
                        let [Value::Text(name)] = row.as_slice() else {
                            return ready(Err(Error::InvalidValue("database list".into())));
                        };
                        names.push(name.clone());
                    }
                }
                ready(Ok(()))
            })
            .await?;
        Ok(names)
    }
}
