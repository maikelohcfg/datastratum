use super::{CatalogKeyspace, Error, Header, IO_DEADLINE, KeyConnection, Wire, timeout};
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;

const LOOKAHEAD: usize = 41;
const KEYSPACE_BYTES: u64 = 64 * 1024;

pub struct DatabaseIndexes {
    pub indexes: Vec<u32>,
    pub limitation: Option<String>,
}

impl CatalogKeyspace {
    /// Discover the configured logical database range. INFO keyspace only
    /// reports occupied indexes, so it cannot authorize an all-databases scope.
    pub async fn database_count(&self) -> Result<Option<u32>, Error> {
        if self.session.0.load(Ordering::Acquire) {
            return Err(Error::SessionEnded);
        }
        let (mut wire, identity) = self.endpoint.open().await?;
        if identity != self.identity {
            return Err(Error::IdentityChanged);
        }
        let count = timeout(IO_DEADLINE, configured_databases(&mut wire))
            .await
            .map_err(|_| Error::TimedOut)??;
        if self.session.0.load(Ordering::Acquire) {
            return Err(Error::SessionEnded);
        }
        Ok(count.filter(|count| *count > self.endpoint.database))
    }
}

impl KeyConnection {
    /// Standalone logical database numbers on the authenticated socket. The
    /// configured range includes empty databases and never switches the socket.
    pub async fn discover_databases(&self, after: Option<u32>) -> Result<DatabaseIndexes, Error> {
        let flight = self.session.start()?;
        let result = timeout(IO_DEADLINE, async {
            let mut socket = self.inspector.lock().await;
            let mut wire = socket.take().ok_or(Error::SessionEnded)?;
            let result = self.read_databases(&mut wire, after).await;
            if result.is_ok() {
                *socket = Some(wire);
            }
            result
        })
        .await
        .unwrap_or(Err(Error::TimedOut));
        flight.finish(result)
    }

    async fn read_databases(
        &self,
        wire: &mut Wire,
        after: Option<u32>,
    ) -> Result<DatabaseIndexes, Error> {
        let current = self.database();
        if self.identity.standalone == Some(false) {
            return Ok(DatabaseIndexes {
                indexes: current_only(current, after).collect(),
                limitation: Some("Logical database discovery requires a standalone server.".into()),
            });
        }

        let configured = if self.identity.standalone == Some(true) || current != 0 {
            match configured_databases(wire).await {
                Ok(Some(count)) if count > current => {
                    let start = after.map_or(0, |index| index.saturating_add(1));
                    return Ok(DatabaseIndexes {
                        indexes: (start..count).take(LOOKAHEAD).collect(),
                        limitation: None,
                    });
                }
                Ok(Some(_)) => return Err(Error::Protocol),
                Ok(None) => "The server did not report the configured database count.".into(),
                Err(cause @ Error::Server { .. }) if !cause.session_lost() => cause.to_string(),
                Err(cause) => return Err(cause),
            }
        } else {
            "The server did not report whether it is standalone.".into()
        };

        let observed = match wire.reply("INFO keyspace", &[b"INFO", b"keyspace"]).await {
            Ok(Header::Bulk(length)) if length <= KEYSPACE_BYTES => {
                let body = wire.body(length, KEYSPACE_BYTES as usize).await?;
                observed_databases(&body, current, after)
            }
            Ok(Header::Bulk(length)) if length <= 1024 * 1024 => {
                wire.discard_body(length as usize).await?;
                return Ok(DatabaseIndexes {
                    indexes: current_only(current, after).collect(),
                    limitation: Some(format!(
                        "{configured} The reported keyspace exceeded the discovery limit."
                    )),
                });
            }
            Err(cause @ Error::Server { .. }) if !cause.session_lost() => {
                return Ok(DatabaseIndexes {
                    indexes: current_only(current, after).collect(),
                    limitation: Some(format!("{configured} {cause}")),
                });
            }
            Err(cause) => return Err(cause),
            _ => return Err(Error::Protocol),
        };
        Ok(DatabaseIndexes {
            indexes: observed,
            limitation: Some(configured),
        })
    }
}

async fn configured_databases(wire: &mut Wire) -> Result<Option<u32>, Error> {
    match wire
        .reply("CONFIG GET databases", &[b"CONFIG", b"GET", b"databases"])
        .await?
    {
        Header::Array(0) => Ok(None),
        Header::Array(2) => {
            let Header::Bulk(key_len) = wire.header().await? else {
                return Err(Error::Protocol);
            };
            if wire.body(key_len, 16).await? != b"databases" {
                return Err(Error::Protocol);
            }
            let Header::Bulk(value_len) = wire.header().await? else {
                return Err(Error::Protocol);
            };
            let value = wire.body(value_len, 10).await?;
            let count = parse_index(&value)
                .filter(|count| *count > 0)
                .ok_or(Error::Protocol)?;
            Ok(Some(count))
        }
        _ => Err(Error::Protocol),
    }
}

fn parse_index(value: &[u8]) -> Option<u32> {
    let value = std::str::from_utf8(value).ok()?;
    let index = u32::try_from(value.parse::<i32>().ok()?).ok()?;
    (index.to_string() == value).then_some(index)
}

fn current_only(current: u32, after: Option<u32>) -> impl Iterator<Item = u32> {
    Some(current)
        .filter(|current| after.is_none_or(|after| *current > after))
        .into_iter()
}

fn observed_databases(info: &[u8], current: u32, after: Option<u32>) -> Vec<u32> {
    let mut ids: BTreeSet<_> = current_only(current, after).collect();
    for line in info.split(|byte| *byte == b'\n') {
        let Some(delimiter) = line.iter().position(|byte| *byte == b':') else {
            continue;
        };
        let name = &line[..delimiter];
        if let Some(index) = name.strip_prefix(b"db").and_then(parse_index)
            && after.is_none_or(|after| index > after)
        {
            ids.insert(index);
            if ids.len() > LOOKAHEAD {
                ids.pop_last();
            }
        }
    }
    ids.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KeyEngine;

    #[test]
    fn keyspace_fallback_pages_numeric_indexes_and_includes_current() {
        let info = b"# Keyspace\r\ndb12:keys=3\r\ndb2:keys=1\r\ndb3:keys=10\r\ndb02:keys=9\r\n";
        assert_eq!(observed_databases(info, 5, None), [2, 3, 5, 12]);
        assert_eq!(observed_databases(info, 5, Some(3)), [5, 12]);
        assert_eq!(observed_databases(info, 5, Some(12)), Vec::<u32>::new());
    }

    #[tokio::test]
    #[ignore = "requires a disposable standalone Redis or Valkey fixture with 64 databases"]
    async fn standalone_discovery_pages_empty_indexes_and_degrades_on_denial() {
        let host = "127.0.0.1".to_owned();
        let port = std::env::var("DS_DISCOVERY_KEY_PORT")
            .unwrap()
            .parse()
            .unwrap();
        let engine = match std::env::var("DS_DISCOVERY_KEY_ENGINE").unwrap().as_str() {
            "redis" => KeyEngine::Redis,
            "valkey" => KeyEngine::Valkey,
            _ => panic!("expected a standalone Redis or Valkey fixture"),
        };
        let owner =
            KeyConnection::connect_saved(engine, host.clone(), port, None, 0, false, None, None)
                .await
                .unwrap();
        let first = owner.discover_databases(None).await.unwrap();
        assert_eq!(first.indexes, (0..41).collect::<Vec<_>>());
        assert!(first.limitation.is_none());
        let second = owner.discover_databases(Some(39)).await.unwrap();
        assert_eq!(second.indexes, (40..64).collect::<Vec<_>>());
        assert!(second.limitation.is_none());

        let secret = std::env::var("DS_DISCOVERY_KEY_PASSWORD").unwrap();
        let restricted = KeyConnection::connect_saved(
            engine,
            host,
            port,
            Some(("explorer".into(), secret.as_bytes())),
            0,
            false,
            None,
            None,
        )
        .await
        .unwrap();
        let visible = restricted.discover_databases(None).await.unwrap();
        assert_eq!(visible.indexes, [0, 46]);
        assert_eq!(
            visible.limitation.as_deref(),
            Some("CONFIG GET databases returned NOPERM.")
        );
        assert!(!restricted.is_ended());
    }
}
