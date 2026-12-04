//! Revalidate saved captures on dedicated PostgreSQL connections before external disclosure.
use super::{Cached, Connection, Snapshots, read_receipt, uuid};
use crate::profiles::Profiles;
use datastratum_core::{
    ComparisonClass, ComparisonKind, ProfileEngine, SnapshotReceipt, SnapshotReceiptPage,
};
use datastratum_postgres::{administration, snapshot};
use serde::Serialize;
use std::{collections::HashMap, time::Duration};
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
const CHANGED: &str =
    "A saved capture or its PostgreSQL authority changed. Review the current captures.";
const LIMIT: &str = "The complete comparison exceeds 32 observations or 4 KiB.";

#[derive(Clone, PartialEq, Eq, Hash)]
struct Origin {
    profile: Uuid,
    revision: u32,
    host: String,
    port: u16,
    db_oid: u32,
}

impl Origin {
    fn load(db: &Connection, receipt: &SnapshotReceipt) -> super::Result<Self> {
        let (host, port, db_oid) = db.query_row(
            "SELECT json_extract(origin,'$[3]'), json_extract(origin,'$[4]'), json_extract(origin,'$[6]') FROM captures WHERE id=?1",
            [&receipt.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        ).map_err(|_| super::unavailable())?;
        Ok(Self {
            profile: uuid(&receipt.connection_id)?,
            revision: receipt.connection_revision,
            host,
            port,
            db_oid,
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Verified {
    profile: Uuid,
    revision: u32,
    authority: String,
    identity: administration::Identity,
    schema_oid: u32,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct BoundPair {
    pub reference: SnapshotReceipt,
    pub target: SnapshotReceipt,
    pub result_json: String,
    pub plan_fingerprint: Option<String>,
    sources: [Verified; 2],
}

impl BoundPair {
    pub(crate) fn with_authority<T>(
        &self,
        profiles: &Profiles,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let bindings = self
            .sources
            .each_ref()
            .map(|s| ((s.profile, s.revision), s.authority.as_str()));
        profiles.with_profile_authorities(&bindings, action)?
    }
}

struct Current {
    verified: Verified,
    fingerprint: String,
    server: String,
}

impl Current {
    fn matches(&self, origin: &Origin, receipt: &SnapshotReceipt) -> bool {
        let id = &self.verified.identity;
        self.verified.profile == origin.profile
            && self.verified.revision == origin.revision
            && id.database_oid == origin.db_oid
            && id.database == receipt.database
            && id.role == receipt.role
            && self.server == receipt.server
            && self.fingerprint == receipt.fingerprint
    }
}

async fn observe(
    profiles: &Profiles,
    origin: &Origin,
    receipt: &SnapshotReceipt,
) -> Result<Current> {
    let (id, revision) = (origin.profile, origin.revision);
    let database = receipt.database.clone();
    let (material, authority) = profiles
        .run(move |registry| {
            let (current, _, _, authority) = registry.migration_profile(id)?;
            if current != revision {
                return Err(CHANGED.into());
            }
            Ok((
                registry.saved_material_for_database((id, revision), &database)?,
                authority,
            ))
        })
        .await?;
    let f = &material.fields;
    if f.engine() != ProfileEngine::Postgresql
        || f.host != origin.host
        || f.port != origin.port
        || f.database != receipt.database
        || f.username != receipt.role
    {
        return Err(CHANGED.into());
    }
    #[cfg(test)]
    let ca = profiles.fixture_ca();
    #[cfg(not(test))]
    let ca = None;
    let live = async {
        let mut db = material.connect(ca).await.map_err(|_| CHANGED.to_owned())?;
        let identity = administration::identity(&mut db.session)
            .await
            .map_err(|_| CHANGED.to_owned())?;
        let capture = snapshot::capture(&mut db.session, &receipt.schema)
            .await
            .map_err(|_| CHANGED.to_owned())?;
        if identity.database_oid != capture.database_oid || identity.role != capture.role {
            return Err(CHANGED.into());
        }
        Ok(Current {
            verified: Verified {
                profile: id,
                revision,
                authority,
                identity,
                schema_oid: capture.schema_oid,
            },
            fingerprint: capture.fingerprint,
            server: capture.server,
        })
    };
    tokio::time::timeout(Duration::from_secs(12), live)
        .await
        .map_err(|_| CHANGED.to_owned())?
}

// The opaque SQLite sequence cursor also advances through pages containing only stale captures.
pub(crate) async fn eligible(
    snapshots: &Snapshots,
    profiles: &Profiles,
    offset: u32,
) -> Result<SnapshotReceiptPage> {
    let (mut page, origins) = snapshots
        .local()
        .map_err(|e| e.message)?
        .call(move |db| {
            let tx = db.transaction().map_err(|_| super::storage())?;
            let page = super::super::store::list_page(&tx, None, None, offset, 4)?;
            let origins = page
                .items
                .iter()
                .map(|r| {
                    if read_receipt(&tx, uuid(&r.id)?)? != *r {
                        return Err(super::unavailable());
                    }
                    Origin::load(&tx, r)
                })
                .collect::<super::Result<Vec<_>>>()?;
            Ok((page, origins))
        })
        .await
        .map_err(|e| e.message)?;
    // Each selector page admits at most four distinct native readers. An offline route
    // may time out without hiding healthy candidates or losing the next receipt cursor.
    let mut groups = HashMap::new();
    for (i, (receipt, origin)) in page.items.iter().zip(&origins).enumerate() {
        groups
            .entry((origin, &receipt.schema, &receipt.role, &receipt.database))
            .or_insert_with(Vec::new)
            .push(i);
    }
    let mut tasks = tokio::task::JoinSet::new();
    for indices in groups.into_values() {
        let i = indices[0];
        let (profiles, origin, receipt) =
            (profiles.clone(), origins[i].clone(), page.items[i].clone());
        tasks.spawn(async move {
            let current = tokio::time::timeout(
                Duration::from_secs(9),
                observe(&profiles, &origin, &receipt),
            )
            .await
            .ok()
            .and_then(Result::ok);
            (indices, current)
        });
    }
    let mut valid = vec![false; page.items.len()];
    while let Some(task) = tasks.join_next().await {
        let (indices, current) = task.map_err(|_| CHANGED.to_owned())?;
        if let Some(current) = current {
            for i in indices {
                valid[i] = current.matches(&origins[i], &page.items[i]);
            }
        }
    }
    page.items = page
        .items
        .into_iter()
        .zip(valid)
        .filter_map(|(receipt, valid)| valid.then_some(receipt))
        .collect();
    Ok(page)
}

#[derive(Serialize)]
struct Observation {
    table: String,
    kind: ComparisonKind,
    name: String,
    classification: ComparisonClass,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Disclosure<'a> {
    schema: &'a str,
    reference: &'a str,
    target: &'a str,
    observations: Vec<Observation>,
    uncertain_count: u32,
}

pub(super) fn disclose(pair: &Cached) -> super::Result<String> {
    let page = pair.comparison.page(None, 0);
    if page.next_offset.is_some() {
        return Err(super::error(super::Kind::Limit, LIMIT));
    }
    let observations = page
        .items
        .into_iter()
        .filter(|r| r.classification != ComparisonClass::Uncertain)
        .map(|r| Observation {
            table: r.object.table,
            kind: r.object.kind,
            name: r.object.name,
            classification: r.classification,
        })
        .collect();
    let body = serde_json::to_string(&Disclosure {
        schema: &pair.reference.schema,
        reference: &pair.reference.id,
        target: &pair.target.id,
        observations,
        uncertain_count: page.counts.uncertain,
    })
    .map_err(|_| super::unavailable())?;
    if body.len() > 4096 {
        return Err(super::error(super::Kind::Limit, LIMIT));
    }
    Ok(body)
}

pub(crate) async fn review(
    snapshots: &Snapshots,
    profiles: &Profiles,
    reference: &str,
    target: &str,
) -> Result<BoundPair> {
    let (left, right, l_origin, r_origin, result_json, plan_fingerprint) = snapshots
        .with_saved_pair(reference.into(), target.into(), |pair, db| {
            Ok((
                pair.reference.clone(),
                pair.target.clone(),
                Origin::load(db, &pair.reference)?,
                Origin::load(db, &pair.target)?,
                disclose(pair)?,
                pair.external_plan_fingerprint(db)?,
            ))
        })
        .await
        .map_err(|e| e.message)?;
    let (a, b) = tokio::try_join!(
        observe(profiles, &l_origin, &left),
        observe(profiles, &r_origin, &right)
    )?;
    if !a.matches(&l_origin, &left) || !b.matches(&r_origin, &right) {
        return Err(CHANGED.into());
    }
    let pair = BoundPair {
        reference: left,
        target: right,
        result_json,
        plan_fingerprint,
        sources: [a.verified, b.verified],
    };
    pair.with_authority(profiles, || Ok(()))?;
    Ok(pair)
}
