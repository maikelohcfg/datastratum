//! Compile and execute the four approved read-only aggregation stages.
#[cfg(test)]
mod tests;
use crate::{
    BATCH, Error, catalog, collection_name, document, filter, inspector, valid_collection,
};
use datastratum_core::{
    MONGO_MAX_DOCUMENT_BYTES, MONGO_MAX_PAGE_BYTES, MONGO_MAX_PAGE_ROWS, MongoAggregateEnd,
    MongoAggregateResult, MongoAggregateRow, MongoAggregateSpec,
};
use mongodb::{
    Client, ClientSession, Database,
    bson::{Bson, Document, RawBsonRef, RawDocument, RawDocumentBuf, doc},
    options::ClientOptions,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};

const SERVER_DEADLINE: Duration = Duration::from_secs(20);
const RUN_DEADLINE: Duration = Duration::from_secs(25);
const CLEANUP_DEADLINE: Duration = Duration::from_secs(3);

fn stages(spec: &MongoAggregateSpec) -> Result<Vec<Document>, Error> {
    if !(1..=MONGO_MAX_PAGE_ROWS).contains(&spec.limit) {
        return Err(Error::PageLimit);
    }
    let group = match &spec.group_field {
        None => Bson::Null,
        Some(field) if !field.is_empty() && field.len() <= 255 && !field.contains('\0') => {
            Bson::Document(doc! {"$getField":{"field":{"$literal":field},"input":"$$ROOT"}})
        }
        Some(_) => return Err(Error::GroupField),
    };
    let mut stages = Vec::with_capacity(4);
    if let Some(equality) = &spec.filter {
        stages.push(doc! {"$match":filter::predicate(equality)?});
    }
    stages.push(doc! {"$group":{"_id":group,"count":{"$sum":1_i64}}});
    stages.push(doc! {"$sort":{"count":if spec.descending {-1} else {1},"_id":1}});
    stages.push(doc! {"$limit":i64::from(spec.limit)});
    Ok(stages)
}

pub fn preview(spec: &MongoAggregateSpec) -> Result<String, Error> {
    let values: Vec<_> = stages(spec)?
        .into_iter()
        .map(|stage| Bson::Document(stage).into_canonical_extjson())
        .collect();
    serde_json::to_string_pretty(&values).map_err(|_| Error::InvalidResponse)
}

fn display_key(raw: RawBsonRef<'_>, value: &Value) -> Option<String> {
    Some(match raw {
        RawBsonRef::Int32(v) => v.to_string(),
        RawBsonRef::Int64(v) => v.to_string(),
        RawBsonRef::Decimal128(v) => v.to_string(),
        RawBsonRef::Double(_) => value["$numberDouble"].as_str()?.to_owned(),
        RawBsonRef::ObjectId(v) => v.to_hex(),
        RawBsonRef::DateTime(v) => format!("{} ms", v.timestamp_millis()),
        RawBsonRef::Binary(_) => format!(
            "{} · subtype {}",
            value["$binary"]["base64"].as_str()?,
            value["$binary"]["subType"].as_str()?
        ),
        _ => value.to_string(),
    })
}

fn projected_row(raw: &RawDocument) -> Result<MongoAggregateRow, MongoAggregateEnd> {
    use MongoAggregateEnd::Unrepresentable;
    if raw.as_bytes().len() > MONGO_MAX_DOCUMENT_BYTES {
        return Err(MongoAggregateEnd::DocumentTooLarge);
    }
    let mut key = None;
    let mut count = None;
    for pair in raw {
        match pair.map_err(|_| Unrepresentable)? {
            ("_id", value) if key.is_none() => key = Some(value),
            ("count", RawBsonRef::Int64(n)) if n > 0 && count.is_none() => count = Some(n),
            _ => return Err(Unrepresentable),
        }
    }
    let raw_key = key.ok_or(Unrepresentable)?;
    let value = document::projected_value(raw_key, 0).ok_or(Unrepresentable)?;
    let count = count.ok_or(Unrepresentable)?.to_string();
    Ok(MongoAggregateRow {
        key: display_key(raw_key, &value).ok_or(Unrepresentable)?,
        key_type: inspector::native_type(raw_key).into(),
        canonical_extended_json: json!({"_id":value,"count":{"$numberLong":&count}}).to_string(),
        count,
    })
}

struct Job {
    database: Database,
    collection: String,
    stages: Vec<Document>,
    limit: u16,
}

struct State {
    job: Mutex<Option<Job>>,
    cancel: watch::Sender<bool>,
}

/// All clones refer to exactly one execution and its native cancel signal.
#[derive(Clone)]
pub struct Aggregation(Arc<State>);

#[derive(Debug, PartialEq, Eq)]
pub enum AggregationOutcome {
    Completed(MongoAggregateResult),
    Cancelled,
}

impl Aggregation {
    pub fn new(
        mut options: ClientOptions,
        database: &str,
        collection: &str,
        spec: &MongoAggregateSpec,
    ) -> Result<Self, Error> {
        if !valid_collection(collection) {
            return Err(Error::CollectionName);
        }
        let stages = stages(spec)?;
        options.retry_reads = Some(false);
        options.retry_writes = Some(false);
        options.max_pool_size = Some(2);
        // Client construction captures the original TLS roots in the pool's
        // connection establisher. No socket or session is shared with the source tab.
        let client = Client::with_options(options)?;
        let job = Job {
            database: client.database(database),
            collection: collection.to_string(),
            stages,
            limit: spec.limit,
        };
        Ok(Self(Arc::new(State {
            job: Mutex::new(Some(job)),
            cancel: watch::Sender::new(false),
        })))
    }

    pub fn request_cancel(&self) {
        self.0.cancel.send_replace(true);
    }

    pub async fn run(&self) -> Result<AggregationOutcome, Error> {
        let job = self
            .0
            .job
            .lock()
            .map_err(|_| Error::Interrupted)?
            .take()
            .ok_or(Error::AggregateUsed)?;
        let client = job.database.client().clone();
        let result = timeout(RUN_DEADLINE, job.run(self.0.cancel.subscribe()))
            .await
            .unwrap_or(Err(Error::TimedOut));
        // Dropping a partly consumed cursor schedules killCursors. Give the
        // driver time to complete the cleanup before closing the private pool.
        if timeout(CLEANUP_DEADLINE, async { client.clone().shutdown().await })
            .await
            .is_err()
        {
            let _ = timeout(CLEANUP_DEADLINE, async {
                client.shutdown().immediate(true).await
            })
            .await;
        }
        result
    }
}

impl Job {
    async fn open_session(&self) -> Result<ClientSession, Error> {
        {
            let mut names = catalog(&self.database, Some(&self.collection)).await?;
            if !names.advance().await? || collection_name(names.current())? != self.collection {
                return Err(Error::Unavailable);
            }
        }
        Ok(self.database.client().start_session().await?)
    }

    async fn run(self, mut cancelled: watch::Receiver<bool>) -> Result<AggregationOutcome, Error> {
        // The aggregate is still local while MongoDB authorizes the source.
        // A cancellation here needs no server interrupt for the pipeline.
        let mut session = tokio::select! {
            biased;
            _ = cancelled.wait_for(|value| *value) => return Ok(AggregationOutcome::Cancelled),
            session = self.open_session() => session?,
        };
        let id = session.id().clone();
        if *cancelled.borrow() {
            return Ok(AggregationOutcome::Cancelled);
        }
        let read = self.read(&mut session);
        tokio::pin!(read);
        tokio::select! {
            biased;
            result = &mut read => return result.map(AggregationOutcome::Completed),
            _ = cancelled.wait_for(|value| *value) => (),
        }
        let admin = self.database.client().database("admin");
        // Both positive observations are required: an accepted kill request
        // for this private session and an interrupted aggregate/getMore.
        let first_kill = kill(&admin, &id);
        tokio::pin!(first_kill);
        let accepted = tokio::select! {
            biased;
            accepted = &mut first_kill => accepted,
            result = &mut read => {
                if matches!(result, Err(Error::Server(43 | 237 | 11601))) {
                    return classify_stop(result, first_kill.await);
                }
                return result.map(AggregationOutcome::Completed);
            }
        };
        if !accepted {
            return read.await.map(AggregationOutcome::Completed);
        }
        tokio::select! {
            biased;
            result = &mut read => classify_stop(result, true),
            _ = repeat_kill(&admin, &id) => classify_stop(read.await, true),
        }
    }

    async fn read(&self, session: &mut ClientSession) -> Result<MongoAggregateResult, Error> {
        let command = doc! {
            "aggregate":&self.collection, "pipeline":&self.stages,
            "cursor":{"batchSize":BATCH as i32},"collation":{"locale":"simple"},
            "maxTimeMS":SERVER_DEADLINE.as_millis() as i64,"allowDiskUse":false
        };
        let mut cursor = self
            .database
            .run_cursor_command(command)
            .batch_size(BATCH)
            .session(&mut *session)
            .await?
            .with_type::<RawDocumentBuf>();
        let mut rows = Vec::with_capacity(usize::from(self.limit));
        let mut size = 2;
        let end = loop {
            if !cursor.advance(session).await? {
                break MongoAggregateEnd::Complete;
            }
            if rows.len() >= usize::from(self.limit) {
                return Err(Error::InvalidResponse);
            }
            let row = match projected_row(cursor.current()) {
                Ok(row) => row,
                Err(end) => break end,
            };
            let next = size + usize::from(!rows.is_empty()) + document::encoded_size(&row)?;
            if next > MONGO_MAX_PAGE_BYTES {
                break MongoAggregateEnd::ByteLimit;
            }
            size = next;
            rows.push(row);
        };
        Ok(MongoAggregateResult { rows, end })
    }
}

async fn kill(admin: &Database, id: &Document) -> bool {
    matches!(
        timeout(Duration::from_secs(3), async {
            admin.run_command(doc! {"killSessions":[id]}).await
        })
        .await,
        Ok(Ok(_))
    )
}

async fn repeat_kill(admin: &Database, id: &Document) {
    // The read has exclusive use of this logical session and client until
    // terminal observation. A cancel arriving before aggregate/getMore is
    // registered can miss; repeat only against this same private session.
    loop {
        sleep(Duration::from_millis(300)).await;
        if !kill(admin, id).await {
            return;
        }
    }
}

fn classify_stop(
    result: Result<MongoAggregateResult, Error>,
    accepted: bool,
) -> Result<AggregationOutcome, Error> {
    match result {
        Err(Error::Server(43 | 237 | 11601)) if accepted => Ok(AggregationOutcome::Cancelled),
        other => other.map(AggregationOutcome::Completed),
    }
}
