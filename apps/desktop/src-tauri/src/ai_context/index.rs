//! Bind an assistant's typed index request to a native estimate and a trusted desktop review.
use super::*;
use crate::index_proposals::IndexProposals;
use datastratum_core::{AiIndexQuery, IndexPlanNode};
use datastratum_postgres::index_proposal::{self, Review, Spec};
use sha2::{Digest, Sha256};

fn index_name(table: &str, equality: &str, ordering: &str) -> String {
    let name = format!("{table}_{equality}_{ordering}_idx");
    if name.len() <= 63 {
        return name;
    }
    let hash = Sha256::digest(name.as_bytes());
    let suffix = format!(
        "_{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}_idx",
        hash[0], hash[1], hash[2], hash[3], hash[4], hash[5]
    );
    let mut boundary = 63 - suffix.len();
    while !name.is_char_boundary(boundary) {
        boundary -= 1;
    }
    format!("{}{suffix}", &name[..boundary])
}

pub(super) async fn estimate(
    t: &Turn,
    w: &Workbench,
    p: &Profiles,
    query: &AiIndexQuery,
) -> Result<Review> {
    let target = &t.context.table;
    let expected = Spec {
        schema: target.schema.clone(),
        table: target.name.clone(),
        projection: query.projection.clone(),
        equality: query.equality.clone(),
        ordering: query.ordering.clone(),
        index: index_name(&target.name, &query.equality, &query.ordering),
        value: query
            .value
            .parse()
            .map_err(|_| "The equality parameter must be a signed bigint.")?,
    };
    t.context.source.check(w, p).await?;
    let mut live = t.context.source.connect_live(w).await?;
    let result =
        index_proposal::review(&mut live.session, &t.context.source.native, &expected).await?;
    t.context.source.check(w, p).await?;
    if t.expired() || *t.stop.borrow() {
        return Err(EXPIRED.into());
    }
    Ok(result)
}

pub(super) fn nodes(review: &Review) -> Vec<IndexPlanNode> {
    review
        .plan
        .iter()
        .map(|n| IndexPlanNode {
            depth: n.depth,
            node: n.node.clone(),
            rows: n.rows.to_string(),
            cost: n.cost.to_string(),
        })
        .collect()
}

pub(super) async fn recheck(t: &Turn, w: &Workbench, p: &Profiles) -> Result<()> {
    let previous = lock(&t.state).index_review.clone();
    if let Some(previous) = previous {
        let query = t.view().index_query.ok_or(STALE)?;
        if estimate(t, w, p, &query).await? != previous {
            return Err("The reviewed PostgreSQL estimate or its source changed. Start a fresh investigation.".into());
        }
    }
    Ok(())
}

pub(super) async fn register(
    t: &Turn,
    w: &Workbench,
    p: &Profiles,
    authority: Option<&IndexProposals>,
) -> Result<AiTurn> {
    if let Err(e) = recheck(t, w, p).await {
        return t.end(AiPhase::Stale, &e).await;
    }
    let review = lock(&t.state).index_review.clone().ok_or(STALE)?;
    let authority = authority.ok_or("The trusted desktop proposal service is unavailable.")?;
    let expected_metadata = t.context.table.scope(&t.view().columns)?.fingerprint()?;
    let result = authority
        .register_guarded(&t.context.source, w, p, &t.id.to_string(), expected_metadata, review, |insert| {
            let mut state = lock(&t.state);
            if state.view.phase != AiPhase::MetadataSending
                || !state.dispatched
                || t.expired()
                || *t.stop.borrow()
            {
                return Err(STALE.into());
            }
            let receipt = insert()?;
            state.view.proposal_id = Some(receipt.id.clone());
            t.end_locked(
                &mut state,
                AiPhase::Completed,
                "The assistant requested a composite index for the reviewed query. Open the proposal to inspect the SQL, estimate and staging target.",
            );
            Ok(receipt)
        })
        .await;
    if let Err(e) = result {
        return t.end(AiPhase::Unavailable, &e).await;
    }
    t.record("completed").await?;
    Ok(t.view())
}
