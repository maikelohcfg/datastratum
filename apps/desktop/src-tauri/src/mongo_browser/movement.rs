use super::{Connected, MongoBrowser, Status, stale};
use crate::{
    data_movement::{
        adapter::{
            BatchWrite, Commit, KeyedWrite, NATIVE_RECORD_BYTES, NativeObject, NativeObjects,
            NativeRecord, NativeSchema,
        },
        endpoints::network_endpoint,
    },
    workspaces::Workspace,
};
use datastratum_core::{
    DiagramObjectRef, MovementEndpoint, MovementEngine, MovementObjects, MovementStep,
    MovementWriteMode,
};
use datastratum_mongodb::{edit::EditOutcome, movement as native};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::sync::mpsc;
use uuid::Uuid;

const SCHEMA: &str = "The reviewed MongoDB collection definition is unreadable.";

struct MongoMovement {
    endpoint: MovementEndpoint,
    workspace: Arc<Workspace>,
    connection: Arc<Connected>,
}

impl MongoBrowser {
    pub(crate) async fn movement_endpoint(
        &self,
        workspace: &Workspace,
    ) -> Option<MovementEndpoint> {
        let connection = match &*self.lock().await {
            Status::Connected(open) => open.clone(),
            _ => return None,
        };
        self.validate(&connection).await.ok()?;
        Some(
            network_endpoint(
                workspace,
                MovementEngine::Mongodb,
                &connection.target,
                connection.profile.as_ref().map(|(profiles, _)| profiles),
            )
            .await,
        )
    }

    pub(crate) async fn movement_native(
        &self,
        workspace: Arc<Workspace>,
        endpoint: MovementEndpoint,
    ) -> Result<Arc<dyn NativeObjects>, String> {
        let connection = self
            .connection(&endpoint.id.session_id)
            .await
            .map_err(|error| error.message)?;
        let source = MongoMovement {
            endpoint,
            workspace,
            connection,
        };
        source.check_current().await?;
        Ok(Arc::new(source))
    }
}

impl MongoMovement {
    fn namespace(&self, object: &DiagramObjectRef) -> Result<(), String> {
        if !object.schema.is_empty() && object.schema != self.endpoint.database {
            return Err("Choose a collection in this connected MongoDB database.".into());
        }
        Ok(())
    }

    async fn session(&self) -> Result<native::Session, String> {
        self.check_current().await?;
        let access = self.connection.client.lock().await;
        self.connection
            .ensure_open()
            .map_err(|error| error.message)?;
        Ok(access.as_ref().ok_or_else(|| stale().message)?.movement())
    }

    async fn fresh(&self) -> Result<native::Independent, String> {
        self.check_current().await?;
        let access = self.connection.client.lock().await;
        self.connection
            .ensure_open()
            .map_err(|error| error.message)?;
        access
            .as_ref()
            .ok_or_else(|| stale().message)?
            .movement_verifier()
            .map_err(|error| error.to_string())
    }

    fn object(&self, name: &str, native: &native::Collection) -> NativeObject {
        // Collection UUIDs are assigned by MongoDB and survive endpoint aliases.
        let physical_identity = format!("mongodb:{:x}", Sha256::digest(native.id()));
        let revision = format!("{:x}", Sha256::digest(native.options()));
        NativeObject {
            object: DiagramObjectRef::new(&self.endpoint.database, name),
            physical_identity,
            revision,
        }
    }

    async fn collection(
        &self,
        session: &native::Session,
        object: &NativeObject,
    ) -> Result<native::Collection, String> {
        self.namespace(&object.object)?;
        let name = &object.object.name;
        match session
            .inspect(name)
            .await
            .map_err(|error| error.to_string())?
        {
            Some(current) if self.object(name, &current) == *object => Ok(current),
            _ => Err("The MongoDB collection or its native settings changed after review.".into()),
        }
    }
}

fn with_code(message: &str, code: Option<i32>) -> String {
    code.map_or_else(
        || message.to_owned(),
        |code| format!("{message} [MongoDB code {code}]"),
    )
}

fn outcome(outcome: EditOutcome, proof: Option<Value>) -> BatchWrite {
    use EditOutcome::*;
    match outcome {
        Applied => BatchWrite {
            outcome: Commit::Committed,
            proof,
            message: "MongoDB acknowledged this write.".into(),
        },
        Conflict => BatchWrite {
            outcome: Commit::Rejected,
            proof: None,
            message: "The MongoDB collection identity changed or the destination already exists."
                .into(),
        },
        Denied { code } => BatchWrite {
            outcome: Commit::Rejected,
            proof: None,
            message: with_code("MongoDB denied this write.", Some(code)),
        },
        Rejected {
            code: Some(code @ (11000 | 11001)),
        } => BatchWrite {
            outcome: Commit::Rejected,
            proof: None,
            message: with_code(
                "A duplicate _id or another unique key blocked the insert. Existing documents were preserved.",
                Some(code),
            ),
        },
        Rejected { code } => BatchWrite {
            outcome: Commit::Rejected,
            proof: None,
            message: with_code("MongoDB rejected the reviewed write.", code),
        },
        Unknown { code } => BatchWrite {
            outcome: Commit::Unknown,
            proof,
            message: with_code("MongoDB did not confirm the reviewed write.", code),
        },
    }
}

fn native_record(rows: &[NativeRecord]) -> Result<native::Record, String> {
    let [row] = rows else {
        return Err("MongoDB requires one document per acknowledged write.".into());
    };
    if row.expires_at.is_some()
        || row.body.len().saturating_add(row.key.len()) > NATIVE_RECORD_BYTES
    {
        return Err("The MongoDB record is outside the supported BSON movement limit.".into());
    }
    Ok(native::Record {
        id: row.key.clone(),
        body: row.body.clone(),
    })
}

async fn check_bound(workspace: &Workspace, connection: &Arc<Connected>) -> Result<(), String> {
    if workspace.is_closing() {
        return Err(stale().message);
    }
    let current = workspace
        .mongo
        .connection(&connection.target.session_id)
        .await
        .map_err(|error| error.message)?;
    if workspace.is_closing() || !Arc::ptr_eq(connection, &current) {
        return Err(stale().message);
    }
    Ok(())
}

impl MongoMovement {
    async fn verify_document(
        &self,
        object: &NativeObject,
        rows: &[NativeRecord],
        proof: &Value,
        keyed: bool,
    ) -> Result<u64, String> {
        if proof.as_str() != Some(object.physical_identity.as_str()) {
            return Err("The verification proof belongs to a different MongoDB collection.".into());
        }
        let row = native_record(rows)?;
        let session = self.fresh().await?;
        let verified = async {
            let collection = self.collection(&session, object).await?;
            if keyed {
                session.verify_keyed(&collection, &row).await
            } else {
                session.verify(&collection, &row).await
            }
            .map_err(|error| error.to_string())
        }
        .await;
        let closed = session.close().await.map_err(|error| error.to_string());
        self.check_current().await?;
        let verified = verified?;
        closed?;
        Ok(u64::from(verified))
    }
}

#[async_trait::async_trait]
impl NativeObjects for MongoMovement {
    fn endpoint(&self) -> &MovementEndpoint {
        &self.endpoint
    }

    async fn check_current(&self) -> Result<(), String> {
        check_bound(&self.workspace, &self.connection).await
    }

    async fn list(&self, after: Option<DiagramObjectRef>) -> Result<MovementObjects, String> {
        if let Some(cursor) = &after {
            self.namespace(cursor)?;
        }
        let list = self
            .session()
            .await?
            .list(after)
            .await
            .map_err(|error| error.to_string())?;
        self.check_current().await?;
        Ok(list)
    }

    async fn inspect(&self, object: &DiagramObjectRef) -> Result<Option<NativeObject>, String> {
        self.namespace(object)?;
        let collection = self
            .session()
            .await?
            .inspect(&object.name)
            .await
            .map_err(|error| error.to_string())?;
        self.check_current().await?;
        Ok(collection.map(|collection| self.object(&object.name, &collection)))
    }

    async fn stream(
        &self,
        object: &NativeObject,
        output: mpsc::Sender<Vec<NativeRecord>>,
    ) -> Result<(), String> {
        let session = self.session().await?;
        let collection = self.collection(&session, object).await?;
        let mut reader = session
            .reader(&collection)
            .await
            .map_err(|error| error.to_string())?;
        loop {
            self.check_current().await?;
            let Some(record) = reader
                .next(NATIVE_RECORD_BYTES)
                .await
                .map_err(|error| match error {
                    datastratum_mongodb::Error::MovementLimit => format!(
                        "A source BSON document and its encoded identifier exceed the {} MiB transfer limit. Prepare a collection with smaller documents before reviewing a new transfer.",
                        NATIVE_RECORD_BYTES / (1024 * 1024)
                    ),
                    error => error.to_string(),
                })?
            else {
                break;
            };
            let record = NativeRecord {
                key: record.id,
                body: record.body,
                expires_at: None,
            };
            if output.send(vec![record]).await.is_err() {
                return Ok(());
            }
        }
        self.collection(&session, object).await?;
        self.check_current().await
    }

    async fn append(
        &self,
        object: &NativeObject,
        rows: &[NativeRecord],
    ) -> Result<BatchWrite, String> {
        let row = native_record(rows)?;
        let session = self.session().await?;
        let collection = self.collection(&session, object).await?;
        self.check_current().await?;
        let observed = session
            .append(&collection, &row)
            .await
            .map_err(|error| error.to_string())?;
        Ok(outcome(observed, Some(json!(object.physical_identity))))
    }

    fn keyed_write_blocker(
        &self,
        _object: &NativeObject,
        _mode: MovementWriteMode,
    ) -> Option<String> {
        None
    }

    async fn write_keyed(
        &self,
        object: &NativeObject,
        rows: &[NativeRecord],
        mode: MovementWriteMode,
    ) -> Result<KeyedWrite, String> {
        let row = native_record(rows)?;
        let session = self.session().await?;
        let collection = self.collection(&session, object).await?;
        self.check_current().await?;
        let (observed, disposition) = session
            .write_keyed(&collection, &row, mode)
            .await
            .map_err(|error| error.to_string())?;
        let mut write = outcome(observed, Some(json!(object.physical_identity)));
        if write.outcome == Commit::Unknown {
            write.proof = None;
        }
        Ok(KeyedWrite {
            write,
            dispositions: disposition.into_iter().collect(),
        })
    }

    async fn verify(
        &self,
        object: &NativeObject,
        rows: &[NativeRecord],
        proof: &Value,
    ) -> Result<u64, String> {
        self.verify_document(object, rows, proof, false).await
    }

    async fn verify_keyed(
        &self,
        object: &NativeObject,
        rows: &[NativeRecord],
        proof: &Value,
    ) -> Result<u64, String> {
        self.verify_document(object, rows, proof, true).await
    }

    async fn schema(&self, object: &NativeObject) -> Result<NativeSchema, String> {
        let session = self.fresh().await?;
        let observed = async {
            let collection = self.collection(&session, object).await?;
            session.schema(&collection).await
        }
        .await;
        let closed = session.close().await.map_err(|error| error.to_string());
        self.check_current().await?;
        let definition = serde_json::to_value(observed?).map_err(|_| SCHEMA)?;
        closed?;
        Ok(NativeSchema {
            object: object.clone(),
            definition,
            issues: vec![],
        })
    }

    fn plan_schema(
        &self,
        source: &NativeSchema,
        destination: &DiagramObjectRef,
    ) -> Result<Vec<MovementStep>, String> {
        self.namespace(destination)?;
        let definition: native::Definition =
            serde_json::from_value(source.definition.clone()).map_err(|_| SCHEMA)?;
        Ok(definition
            .preview(&self.endpoint.database, &destination.name)?
            .into_iter()
            .map(|(description, statement)| MovementStep {
                description,
                statement: Some(statement),
            })
            .collect())
    }

    async fn apply_schema(
        &self,
        source: &NativeSchema,
        destination: &DiagramObjectRef,
    ) -> Result<BatchWrite, String> {
        self.namespace(destination)?;
        let definition: native::Definition =
            serde_json::from_value(source.definition.clone()).map_err(|_| SCHEMA)?;
        let session = self.session().await?;
        let staging = format!("_datastratum_staging_{}", Uuid::new_v4().simple());
        let workspace = self.workspace.clone();
        let connection = self.connection.clone();
        let written = session
            .apply_schema(&definition, &staging, &destination.name, move || {
                let workspace = workspace.clone();
                let connection = connection.clone();
                async move { check_bound(&workspace, &connection).await.is_ok() }
            })
            .await?;
        let mut receipt = outcome(written.outcome, None);
        if receipt.outcome != Commit::Committed {
            receipt.message = format!("{} {}", receipt.message, written.message);
        }
        Ok(receipt)
    }
}
