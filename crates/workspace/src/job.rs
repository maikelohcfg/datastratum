//! Version-one scheduled PostgreSQL backup workflow.
use crate::{Error, Result, manifest};
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Clone, PartialEq, Eq)]
pub struct Job {
    pub id: String,
    pub name: String,
    pub path: String,
    pub fingerprint: String,
    pub reference: String,
    pub schema: String,
    pub cron: String,
    pub timezone: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Definition {
    version: u64,
    id: String,
    name: String,
    schedule: Timing,
    on_failure: String,
    steps: [Step; 3],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Timing {
    cron: String,
    timezone: String,
    missed_runs: String,
    overlap: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    SchemaSnapshot {
        id: String,
        connection: String,
        schema: String,
    },
    DatabaseBackup {
        id: String,
        connection: String,
        format: String,
        #[serde(rename = "dependsOn")]
        depends_on: [String; 1],
    },
    BackupVerification {
        id: String,
        method: String,
        #[serde(rename = "dependsOn")]
        depends_on: [String; 1],
    },
}

pub fn read(path: &str, body: &str) -> Result<Job> {
    let d: Definition = manifest::decode(body)?;
    let [
        Step::SchemaSnapshot {
            id: snapshot,
            connection,
            schema,
        },
        Step::DatabaseBackup {
            id: backup,
            connection: writer,
            format,
            depends_on: [first],
        },
        Step::BackupVerification {
            id: last,
            method,
            depends_on: [second],
        },
    ] = d.steps
    else {
        return Err(Error::Invalid);
    };
    let cron: Vec<_> = d.schedule.cron.split_whitespace().collect();
    let daily = matches!(&cron[..],[minute,hour,"*","*","*"] if minute.parse::<u8>().is_ok_and(|v|v<60) && hour.parse::<u8>().is_ok_and(|v|v<24));
    if d.version != 1
        || !manifest::label(&d.name)
        || !daily
        || !manifest::identifier(&d.schedule.timezone)
        || d.schedule.missed_runs != "skip"
        || d.schedule.overlap != "skip"
        || d.on_failure != "stop"
        || format != "postgres_custom"
        || method != "archive_toc"
        || [
            d.id.as_str(),
            &snapshot,
            &backup,
            &last,
            &connection,
            &schema,
        ]
        .iter()
        .any(|id| !manifest::identifier(id))
        || snapshot == backup
        || snapshot == last
        || backup == last
        || first != snapshot
        || second != backup
        || writer != connection
        || schema.len() > 63
    {
        return Err(Error::Invalid);
    }
    Ok(Job {
        id: d.id,
        name: d.name,
        path: path.into(),
        fingerprint: format!("{:x}", Sha256::digest(body.as_bytes())),
        reference: connection,
        schema,
        cron: d.schedule.cron,
        timezone: d.schedule.timezone,
    })
}
