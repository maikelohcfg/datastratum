use super::KeyBrowser;
use crate::{
    data_movement::{
        adapter::{
            self, BatchWrite, Commit, KeyedWrite, NativeObject, NativeObjects, NativeRecord,
            NativeSchema,
        },
        endpoints::network_endpoint,
    },
    workspaces::Workspace,
};
use datastratum_core::{
    DiagramObjectRef, KeyScanEnd, MovementEndpoint, MovementEngine, MovementObjects, MovementStep,
    MovementWriteMode,
};
use datastratum_keyvalue::{KeyEngine, KeyImage, KeyMovement, KeyMovementOutcome, KeyPayload};
use serde_json::json;
use std::{collections::HashSet, sync::Arc};
use tokio::sync::mpsc;

const KEYSPACE_NAME: &str = "Keyspace";
const MAX_KEYS: usize = 100_000;
const MAX_KEY_INDEX_BYTES: usize = 16 * 1024 * 1024;
const MAX_SCAN_BATCHES: usize = 20_000;
const SESSION_ENDED: &str = "The reviewed key session is no longer open.";

fn explain(error: datastratum_keyvalue::Error) -> String {
    error.to_string()
}

impl KeyBrowser {
    pub(crate) async fn movement_endpoint(
        &self,
        workspace: &Workspace,
    ) -> Option<MovementEndpoint> {
        let state = self.lock().await;
        let session = state.session.as_ref()?;
        if session.ended || state.retirement.is_some() || session.client.is_ended() {
            return None;
        }
        let engine = match session.client.engine() {
            KeyEngine::Redis => MovementEngine::Redis,
            KeyEngine::Valkey => MovementEngine::Valkey,
        };
        let target = session.target.clone();
        let profiles = session.source.profiles.clone();
        let write_blocker = session.client.movement().err().map(explain);
        drop(state);
        let mut endpoint = network_endpoint(workspace, engine, &target, profiles.as_ref()).await;
        endpoint.write_blocker = write_blocker;
        Some(endpoint)
    }

    pub(crate) async fn movement_native(
        &self,
        workspace: Arc<Workspace>,
        endpoint: MovementEndpoint,
    ) -> Result<Arc<dyn NativeObjects>, String> {
        let state = self.lock().await;
        let session = state
            .session
            .as_ref()
            .filter(|session| !session.ended && session.target.session_id == endpoint.id.session_id)
            .ok_or(SESSION_ENDED)?;
        if state.retirement.is_some() || workspace.is_closing() {
            return Err(SESSION_ENDED.into());
        }
        let database = session.client.database();
        if endpoint.database != database.to_string() {
            return Err("The logical database differs from the reviewed key endpoint.".into());
        }
        let client = session.client.movement().map_err(explain)?;
        Ok(Arc::new(Keyspace {
            endpoint,
            workspace,
            client,
            database,
        }))
    }
}

struct Keyspace {
    endpoint: MovementEndpoint,
    workspace: Arc<Workspace>,
    client: KeyMovement,
    database: u32,
}

impl Keyspace {
    fn object_name(&self) -> DiagramObjectRef {
        DiagramObjectRef::new(self.database.to_string(), KEYSPACE_NAME)
    }

    fn object(&self) -> NativeObject {
        NativeObject {
            object: self.object_name(),
            physical_identity: format!("keyspace:{}:{}", self.client.run_id(), self.database),
            revision: self.client.version().to_owned(),
        }
    }

    fn definition(&self) -> serde_json::Value {
        json!({
            "engine": self.endpoint.engine,
            "version": self.client.version(),
            "format": "binary strings and native images with absolute TTL",
        })
    }

    fn exact_object(&self, object: &NativeObject) -> Result<(), String> {
        if *object == self.object() {
            Ok(())
        } else {
            Err("The logical keyspace or original server identity changed.".into())
        }
    }
}

#[async_trait::async_trait]
impl NativeObjects for Keyspace {
    fn endpoint(&self) -> &MovementEndpoint {
        &self.endpoint
    }

    async fn check_current(&self) -> Result<(), String> {
        let state = self.workspace.workbench.keys.lock().await;
        let session = state
            .session
            .as_ref()
            .filter(|session| {
                !session.ended
                    && !session.client.is_ended()
                    && session.target.session_id == self.endpoint.id.session_id
                    && session.client.database() == self.database
                    && session.client.run_id() == Some(self.client.run_id())
            })
            .ok_or(SESSION_ENDED)?;
        if self.workspace.is_closing() || state.retirement.is_some() {
            return Err(SESSION_ENDED.into());
        }
        let source = session.source.clone();
        drop(state);
        source.verify().await.map_err(|fault| fault.message)
    }

    async fn list(&self, after: Option<DiagramObjectRef>) -> Result<MovementObjects, String> {
        self.check_current().await?;
        Ok(MovementObjects {
            objects: if after.is_none() {
                vec![self.object_name()]
            } else {
                Vec::new()
            },
            next_after: None,
        })
    }

    async fn inspect(&self, object: &DiagramObjectRef) -> Result<Option<NativeObject>, String> {
        self.check_current().await?;
        if *object != self.object_name() {
            return Ok(None);
        }
        self.client.reader().await.map_err(explain)?;
        Ok(Some(self.object()))
    }

    async fn stream(
        &self,
        object: &NativeObject,
        output: mpsc::Sender<Vec<NativeRecord>>,
    ) -> Result<(), String> {
        self.exact_object(object)?;
        self.check_current().await?;
        let mut reader = self.client.reader().await.map_err(explain)?;
        let initial_count = reader.count().await.map_err(explain)?;
        if initial_count > MAX_KEYS as u64 {
            return Err(format!(
                "The source keyspace exceeds the {MAX_KEYS}-key transfer limit. Prepare a smaller source keyspace before reviewing a new transfer."
            ));
        }
        let mut scan = self.client.scan().await.map_err(explain)?;
        let mut seen = HashSet::new();
        let mut key_bytes = 0;
        let mut page = Vec::new();
        let mut page_bytes = 0;
        let mut complete = false;
        for _ in 0..MAX_SCAN_BATCHES {
            if output.is_closed() {
                return Err("The key movement stopped.".into());
            }
            self.check_current().await?;
            let result = scan.next().await.map_err(explain)?;
            match result.end {
                KeyScanEnd::More | KeyScanEnd::Complete => {}
                KeyScanEnd::EntryLimit => return Err("A source scan returned too many keys in one response. Prepare a smaller source keyspace before reviewing a new transfer.".into()),
                KeyScanEnd::KeyLimit => return Err("A source key exceeds the native scan key size limit. Prepare a source keyspace with shorter keys before reviewing a new transfer.".into()),
                KeyScanEnd::ByteLimit => return Err("A source scan exceeded the native response byte limit. Prepare a smaller source keyspace or use shorter keys before reviewing a new transfer.".into()),
            }
            for key in result.keys {
                if seen.contains(&key) {
                    continue;
                }
                key_bytes += key.len();
                if seen.len() >= MAX_KEYS {
                    return Err(format!(
                        "The source scan exceeded the {MAX_KEYS}-key transfer limit. Prepare a smaller source keyspace before reviewing a new transfer."
                    ));
                }
                if key_bytes > MAX_KEY_INDEX_BYTES {
                    return Err(format!(
                        "The source key names exceed the {} MiB transfer index limit. Prepare a smaller source keyspace or use shorter keys before reviewing a new transfer.",
                        MAX_KEY_INDEX_BYTES / (1024 * 1024)
                    ));
                }
                let image = reader.image(&key).await.map_err(|error| match error {
                    datastratum_keyvalue::Error::MovementLimit => format!(
                        "A source key and its native image exceed the {} MiB transfer record limit. Prepare a source keyspace with smaller values or shorter keys before reviewing a new transfer.",
                        adapter::NATIVE_RECORD_BYTES / (1024 * 1024)
                    ),
                    error => explain(error),
                })?.ok_or_else(|| {
                    "A source key disappeared or expired before capture. The source scan cannot be verified.".to_owned()
                })?;
                seen.insert(key);
                let (tag, bytes) = match image.payload {
                    KeyPayload::String(bytes) => (b'S', bytes),
                    KeyPayload::Dump(bytes) => (b'D', bytes),
                };
                let mut body = Vec::with_capacity(bytes.len() + 1);
                body.push(tag);
                body.extend_from_slice(&bytes);
                let bytes = image.key.len() + body.len();
                if bytes > adapter::NATIVE_RECORD_BYTES {
                    return Err(format!(
                        "A source key and its encoded value exceed the {} MiB transfer record limit. Prepare a source keyspace with smaller values or shorter keys before reviewing a new transfer.",
                        adapter::NATIVE_RECORD_BYTES / (1024 * 1024)
                    ));
                }
                if !page.is_empty()
                    && (page.len() >= adapter::PAGE_ROWS
                        || page_bytes + bytes > adapter::PAGE_BYTES)
                {
                    output
                        .send(std::mem::take(&mut page))
                        .await
                        .map_err(|_| "The key movement stopped.")?;
                    page_bytes = 0;
                }
                page_bytes += bytes;
                page.push(NativeRecord {
                    key: image.key,
                    body,
                    expires_at: image.expires_at,
                });
            }
            if result.end == KeyScanEnd::Complete {
                complete = true;
                break;
            }
        }
        if !complete {
            return Err(format!(
                "The source cursor did not finish within the {MAX_SCAN_BATCHES}-response transfer scan limit. Prepare a smaller source keyspace before reviewing a new transfer."
            ));
        }
        let final_count = reader.count().await.map_err(explain)?;
        if initial_count != final_count || final_count != seen.len() as u64 {
            return Err("The source key count changed or the scan was incomplete. The source scan cannot be verified.".into());
        }
        if !page.is_empty() {
            output
                .send(page)
                .await
                .map_err(|_| "The key movement stopped.")?;
        }
        Ok(())
    }

    async fn append(
        &self,
        object: &NativeObject,
        rows: &[NativeRecord],
    ) -> Result<BatchWrite, String> {
        self.write_keyed(object, rows, MovementWriteMode::Append)
            .await
            .map(|result| result.write)
    }

    fn keyed_write_blocker(
        &self,
        _object: &NativeObject,
        _mode: MovementWriteMode,
    ) -> Option<String> {
        self.endpoint.write_blocker.clone()
    }

    async fn write_keyed(
        &self,
        object: &NativeObject,
        rows: &[NativeRecord],
        mode: MovementWriteMode,
    ) -> Result<KeyedWrite, String> {
        self.exact_object(object)?;
        self.check_current().await?;
        let images = rows
            .iter()
            .map(|row| {
                let payload = match row.body.split_first() {
                    Some((b'S', bytes)) => KeyPayload::String(bytes.to_vec()),
                    Some((b'D', bytes)) => KeyPayload::Dump(bytes.to_vec()),
                    _ => return Err("The source returned an invalid key payload format."),
                };
                Ok(KeyImage {
                    key: row.key.clone(),
                    payload,
                    expires_at: row.expires_at,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let proof = || json!({"runId": self.client.run_id(), "database": self.database});
        let (outcome, dispositions) = self
            .client
            .write_keyed(&images, mode)
            .await
            .map_err(explain)?;
        let write = match outcome {
            KeyMovementOutcome::Committed => BatchWrite {
                outcome: Commit::Committed,
                proof: Some(proof()),
                message: "The destination acknowledged an exact key batch.".into(),
            },
            KeyMovementOutcome::Rejected(error) => BatchWrite {
                outcome: Commit::Rejected,
                proof: None,
                message: explain(error),
            },
            KeyMovementOutcome::Unknown(error) => BatchWrite {
                outcome: Commit::Unknown,
                proof: (mode == MovementWriteMode::Append).then(proof),
                message: explain(error),
            },
        };
        Ok(KeyedWrite {
            write,
            dispositions,
        })
    }

    async fn verify(
        &self,
        object: &NativeObject,
        rows: &[NativeRecord],
        proof: &serde_json::Value,
    ) -> Result<u64, String> {
        self.exact_object(object)?;
        self.check_current().await?;
        if *proof != json!({"runId": self.client.run_id(), "database": self.database}) {
            return Err("The acknowledgement differs from the reviewed key destination.".into());
        }
        let mut reader = self.client.reader().await.map_err(explain)?;
        let mut matching = 0;
        for expected in rows {
            if let Some(observed) = reader.image(&expected.key).await.map_err(explain)?
                && observed.expires_at == expected.expires_at
                && observed.payload.bytes() == expected.body.get(1..).unwrap_or_default()
                && match observed.payload {
                    KeyPayload::String(_) => expected.body.first() == Some(&b'S'),
                    KeyPayload::Dump(_) => expected.body.first() == Some(&b'D'),
                }
            {
                matching += 1;
            }
        }
        Ok(matching)
    }

    async fn schema(&self, object: &NativeObject) -> Result<NativeSchema, String> {
        self.exact_object(object)?;
        self.check_current().await?;
        Ok(NativeSchema {
            object: object.clone(),
            definition: self.definition(),
            issues: Vec::new(),
        })
    }

    async fn check_schema_destination(&self, destination: &DiagramObjectRef) -> Result<(), String> {
        self.check_current().await?;
        if *destination != self.object_name() {
            return Err("Select the existing logical database of this destination session.".into());
        }
        if self
            .client
            .reader()
            .await
            .map_err(explain)?
            .count()
            .await
            .map_err(explain)?
            != 0
        {
            return Err(
                "Keyspace migration requires an empty destination logical database.".into(),
            );
        }
        Ok(())
    }

    fn plan_schema(
        &self,
        source: &NativeSchema,
        destination: &DiagramObjectRef,
    ) -> Result<Vec<MovementStep>, String> {
        if source.definition != self.definition() {
            return Err("Keyspace migration requires matching engine families and server versions for exact native definitions.".into());
        }
        if *destination != self.object_name() {
            return Err("Select the existing logical database of this destination session.".into());
        }
        Ok(vec![MovementStep {
            description: "Confirm the empty destination keyspace and compatible native format."
                .into(),
            statement: None,
        }])
    }

    async fn apply_schema(
        &self,
        source: &NativeSchema,
        destination: &DiagramObjectRef,
    ) -> Result<BatchWrite, String> {
        self.plan_schema(source, destination)?;
        self.check_schema_destination(destination).await?;
        Ok(BatchWrite {
            outcome: Commit::Committed,
            proof: None,
            message:
                "The destination logical database is empty and confirms the reviewed key format."
                    .into(),
        })
    }
}
