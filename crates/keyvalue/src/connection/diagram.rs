use super::{Error, KeyConnection, grid::key_type, timeout};
use crate::KeyEngine;
use datastratum_core::{
    DiagramEngine, DiagramFact, DiagramObject, DiagramObjectKind, KeyScanEnd, LiveDiagram,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    time::Duration,
};

const BATCHES: usize = 6;
const KEYS: usize = 120;
const EXAMPLES: usize = 4;

fn escaped(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "Empty bytes".into();
    }
    let mut value = String::new();
    for byte in bytes {
        match *byte {
            b'\\' => value.push_str("\\\\"),
            b' '..=b'~' => value.push(char::from(*byte)),
            _ => {
                let _ = write!(value, "\\x{byte:02X}");
            }
        }
    }
    value
}

struct Group {
    count: usize,
    examples: Vec<String>,
}

impl KeyConnection {
    pub async fn live_diagram(&self) -> Result<LiveDiagram, Error> {
        let (keys, bounded) = timeout(Duration::from_secs(10), async {
            let mut scan = self.scan().await?;
            let mut keys = BTreeSet::new();
            for _ in 0..BATCHES {
                let batch = scan.next().await?;
                for key in batch.keys {
                    if keys.len() == KEYS {
                        return Ok((keys, true));
                    }
                    keys.insert(key);
                }
                if batch.end != KeyScanEnd::More {
                    return Ok((keys, batch.end != KeyScanEnd::Complete));
                }
            }
            Ok::<_, Error>((keys, true))
        })
        .await
        .map_err(|_| Error::TimedOut)??;

        let (groups, unreadable) = self
            .grid_wire(async |wire| {
                let mut groups = BTreeMap::new();
                let mut unreadable = 0;
                for key in keys {
                    let kind = match key_type(wire, &key).await {
                        Ok(kind) if kind != "none" => kind,
                        Ok(_) | Err(Error::Server { .. }) => {
                            unreadable += 1;
                            continue;
                        }
                        Err(error) => return Err(error),
                    };
                    // Prefixes are display groupings. Keep binary prefixes distinct
                    // and leave unprefixed keys in a separate group.
                    let prefix = key
                        .iter()
                        .position(|b| *b == b':')
                        .map(|at| key[..at].to_vec());
                    let group = groups.entry((kind, prefix)).or_insert_with(|| Group {
                        count: 0,
                        examples: Vec::new(),
                    });
                    group.count += 1;
                    if group.examples.len() < EXAMPLES {
                        group.examples.push(escaped(&key));
                    }
                }
                Ok((groups, unreadable))
            })
            .await?;

        let objects = groups
            .into_iter()
            .map(|((kind, prefix), group)| {
                let label = match prefix {
                    Some(prefix) if prefix.is_empty() => "Empty prefix".into(),
                    Some(prefix) => format!("Prefix {}", escaped(&prefix)),
                    None => "Unprefixed".into(),
                };
                let mut details = vec![
                    DiagramFact {
                        label: "Native type".into(),
                        value: kind.clone(),
                    },
                    DiagramFact {
                        label: "Observed keys".into(),
                        value: group.count.to_string(),
                    },
                ];
                details.extend(group.examples.into_iter().map(|key| DiagramFact {
                    label: "Example key".into(),
                    value: key,
                }));
                DiagramObject {
                    schema: String::new(),
                    name: format!("{kind} · {label}"),
                    kind: DiagramObjectKind::KeyGroup,
                    columns: Vec::new(),
                    details,
                }
            })
            .collect();
        let mut notes = vec![
            "Keys are grouped by observed native type and the bytes before the first colon.".into(),
            "These groups describe the visible keyspace. The server declares no foreign-key relationships.".into(),
        ];
        if bounded {
            notes.push(
                "The bounded SCAN sample stopped before the full keyspace was observed.".into(),
            );
        }
        if unreadable > 0 {
            notes.push(format!(
                "{unreadable} returned keys expired or could not be typed during capture."
            ));
        }
        Ok(LiveDiagram {
            engine: match self.engine() {
                KeyEngine::Redis => DiagramEngine::Redis,
                KeyEngine::Valkey => DiagramEngine::Valkey,
            },
            database: self.database().to_string(),
            objects,
            relationships: Vec::new(),
            notes,
            next_after: None,
        })
    }
}
