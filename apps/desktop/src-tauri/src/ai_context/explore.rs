//! The bounded multi-step turn. The operator approves one schema and the tables that may be
//! described. The provider may then ask for several fixed metadata reads, one per reply. Every
//! read needs its own decision, and every following request is reviewed exactly before it is
//! sent. One follow-up question can be added within the same bounds.
use super::*;
use datastratum_ai_provider::ProviderKind;
use datastratum_ai_provider::explore::{
    self as provider, Ask, Exchange, ForeignKey, Grant, Observation, ObservedColumn, Turned,
};
use datastratum_core::{
    AiExplore, AiRead, AiTool, AiToolRequest, MAX_AI_EXPLORE_BYTES, MAX_AI_EXPLORE_READS,
    MAX_AI_EXPLORE_REQUESTS, MAX_AI_EXPLORE_TABLES,
};

// The renderer states the bounds that the provider layer enforces.
const _: () = assert!(
    MAX_AI_EXPLORE_REQUESTS == provider::MAX_REQUESTS
        && MAX_AI_EXPLORE_READS == provider::MAX_READS
        && MAX_AI_EXPLORE_TABLES == provider::MAX_TABLES
        && MAX_AI_EXPLORE_BYTES == provider::MAX_DISCLOSED
);

/// A multi-step turn waits for a decision at every step, so it may stay open longer.
pub(super) const TTL: Duration = Duration::from_secs(900);
const CHANGED: &str = "The reviewed metadata changed. Start a fresh turn.";

/// Raw names behind the display-quoted grant.
pub(super) struct Approved {
    schema: String,
    tables: Vec<String>,
}

/// A reviewed read, kept to confirm it again immediately before its result is sent.
pub(super) type Observed = (Ask, Observation);

fn qualified(schema: &str, table: &str) -> String {
    format!("{}.{}", display_ident(schema), display_ident(table))
}

fn tool(ask: Ask) -> AiTool {
    match ask {
        Ask::ListTables => AiTool::ListTables,
        Ask::DescribeTable(_) => AiTool::DescribeTable,
        Ask::ListForeignKeys(_) => AiTool::ListForeignKeys,
    }
}

fn target(grant: &Grant, ask: Ask) -> String {
    match ask {
        Ask::ListTables => grant.schema.clone(),
        Ask::DescribeTable(i) | Ask::ListForeignKeys(i) => grant.tables[i].clone(),
    }
}

/// Tables of the opened table's schema, for the scope picker. An unreadable list is empty.
pub(super) async fn listed(
    source: &Source,
    live: &mut LiveDatabase,
    table: &catalog::Table,
) -> Vec<String> {
    match catalog::explore::tables(&mut live.session, &source.native, &table.schema).await {
        Ok(found) if found.names.contains(&table.name) => found.names,
        _ => vec![],
    }
}

/// Render the first request of a multi-step turn for the approved tables.
pub(super) fn first(
    recipient: &datastratum_ai_provider::Recipient,
    prompt: &str,
    context: &Context,
    tables: &[String],
) -> Result<(Exchange, Approved, AiExplore)> {
    if recipient.kind() == ProviderKind::Codex {
        return Err("A multi-step turn has not been exercised with Codex and is unavailable for it. Choose another provider.".into());
    }
    if context.tables.is_empty() {
        return Err(
            "This schema's tables could not be listed, so a multi-step turn is unavailable.".into(),
        );
    }
    if !(1..=MAX_AI_EXPLORE_TABLES).contains(&tables.len())
        || tables
            .iter()
            .enumerate()
            .any(|(i, name)| !context.tables.contains(name) || tables[..i].contains(name))
    {
        return Err(format!(
            "Choose one to {MAX_AI_EXPLORE_TABLES} listed tables for this turn."
        ));
    }
    let schema = &context.table.schema;
    let grant = Grant {
        schema: display_ident(schema),
        tables: tables.iter().map(|t| qualified(schema, t)).collect(),
    };
    let exchange = Exchange::first(recipient, prompt, grant.clone()).map_err(|e| e.to_string())?;
    let view = AiExplore {
        schema: grant.schema,
        tables: grant.tables,
        request: None,
        result: None,
        answer: None,
        reads: vec![],
        requests: 1,
        disclosed_bytes: 0,
        followed: false,
    };
    Ok((
        exchange,
        Approved {
            schema: schema.clone(),
            tables: tables.to_vec(),
        },
        view,
    ))
}

async fn read(t: &Turn, ask: Ask) -> Result<Observation> {
    let approved = t.approved.as_ref().ok_or(STALE)?;
    let source = &t.context.source;
    let mut live = t.live.lock().await;
    let live = live.as_mut().ok_or(STALE)?;
    let name = |table: &str| qualified(&approved.schema, table);
    Ok(match ask {
        Ask::ListTables => {
            let found =
                catalog::explore::tables(&mut live.session, &source.native, &approved.schema)
                    .await?;
            Observation::Tables {
                tables: found.names.iter().map(|n| name(n)).collect(),
                more: found.more,
            }
        }
        Ask::DescribeTable(i) => {
            let table = approved.tables.get(i).ok_or(STALE)?;
            let described = source.observe(live, &approved.schema, table, None).await?;
            Observation::Columns(
                described
                    .columns
                    .into_iter()
                    .map(|c| ObservedColumn {
                        name: c.name,
                        r#type: c.native_type,
                        nullable: c.nullable,
                    })
                    .collect(),
            )
        }
        Ask::ListForeignKeys(i) => {
            let table = approved.tables.get(i).ok_or(STALE)?;
            let found = catalog::explore::keys(
                &mut live.session,
                &source.native,
                &approved.schema,
                table,
                &approved.tables,
            )
            .await?;
            let (mut references, mut referenced_by) = (vec![], vec![]);
            for key in found.keys {
                if key.from == *table {
                    references.push(ForeignKey {
                        constraint: key.constraint,
                        table: name(&key.to),
                        columns: key.columns,
                        other_columns: key.referenced,
                    });
                } else {
                    referenced_by.push(ForeignKey {
                        constraint: key.constraint,
                        table: name(&key.from),
                        columns: key.referenced,
                        other_columns: key.columns,
                    });
                }
            }
            Observation::ForeignKeys {
                references,
                referenced_by,
                outside: found.outside,
            }
        }
    })
}

/// Confirm the read under review once more, immediately before its result is sent.
pub(super) async fn recheck(t: &Turn) -> Result<()> {
    let reviewed = {
        let s = lock(&t.state);
        if s.view.phase != AiPhase::MetadataSending {
            return Ok(());
        }
        s.observed.clone()
    };
    match reviewed {
        Some((ask, observed)) if read(t, ask).await? != observed => Err(CHANGED.into()),
        _ => Ok(()),
    }
}

/// Place a validated reply: a tool request waits for a decision, an answer closes the turn or
/// leaves it open for its one follow-up question.
pub(super) async fn received(
    t: &Turn,
    phase: AiPhase,
    exchange: &Exchange,
    turned: Turned,
) -> Result<AiTurn> {
    match turned {
        Turned::Tool(step) => {
            if let Err(e) = t.record("tool_requested").await {
                return t.end(AiPhase::Unavailable, &e).await;
            }
            let mut s = lock(&t.state);
            if s.view.phase != phase {
                return Ok(s.view.clone());
            }
            let request = AiToolRequest {
                tool: tool(step.ask()),
                target: target(exchange.grant(), step.ask()),
            };
            s.view.message = match request.tool {
                AiTool::ListTables => {
                    "The provider asked to list the tables of the approved schema."
                }
                AiTool::DescribeTable => {
                    "The provider asked for the column definitions of one approved table."
                }
                AiTool::ListForeignKeys => {
                    "The provider asked for the foreign keys of one approved table."
                }
            }
            .into();
            if let Some(explore) = s.view.explore.as_mut() {
                explore.request = Some(request);
            }
            s.step = Some(step);
            s.view.phase = AiPhase::ToolRequested;
            s.dispatched = false;
            s.note("tool_requested");
            Ok(s.view.clone())
        }
        Turned::Answer(answer) if exchange.can_follow_up() => {
            if let Err(e) = t.record("answered").await {
                return t.end(AiPhase::Unavailable, &e).await;
            }
            let mut s = lock(&t.state);
            if s.view.phase != phase {
                return Ok(s.view.clone());
            }
            s.view.phase = AiPhase::Answered;
            s.view.message.clone_from(&answer);
            s.answer = Some(answer);
            s.dispatched = false;
            s.note("answered");
            Ok(s.view.clone())
        }
        Turned::Answer(answer) => t.answer(&answer).await,
    }
}

pub(super) async fn allow(t: &Turn, w: &Workbench, p: &Profiles) -> Result<AiTurn> {
    if t.expired() {
        return t.expire().await;
    }
    let (exchange, step) = {
        let mut s = lock(&t.state);
        if s.view.phase != AiPhase::ToolRequested || s.reading {
            return Err("The metadata grant is unavailable or has already been used.".into());
        }
        let Some(Request::Explore(exchange)) = s.envelope.clone() else {
            return Err(STALE.into());
        };
        let step = s.step.take().ok_or(STALE)?;
        s.reading = true;
        (exchange, step)
    };
    if let Err(e) = t.record("tool_authorized").await {
        return t.end(AiPhase::Unavailable, &e).await;
    }
    {
        let mut s = lock(&t.state);
        if s.view.phase != AiPhase::ToolRequested {
            return Ok(s.view.clone());
        }
        s.note("tool_authorized");
    }
    let mut cancelled = t.stop.subscribe();
    let ask = step.ask();
    let read = async {
        t.verify(w, p).await?;
        let observed = read(t, ask).await?;
        t.context.source.check(w, p).await?;
        Ok::<_, String>(observed)
    };
    let observed = tokio::select! {
        biased;
        _=cancelled.wait_for(|cancel|*cancel)=>return Ok(t.view()),
        result=read=>result,
    };
    let observed = match observed {
        Ok(v) => v,
        Err(e) if e == STALE || e == EXPIRED => return t.end(AiPhase::Stale, &e).await,
        Err(e) => return t.end(AiPhase::Unavailable, &e).await,
    };
    let (next, result) = match exchange.observe(&step, &observed) {
        Ok(v) => v,
        Err(e) => return t.end(AiPhase::Withheld, &e.to_string()).await,
    };
    if let Err(e) = t.record("metadata_reviewed").await {
        return t.end(AiPhase::Unavailable, &e).await;
    }
    let mut s = lock(&t.state);
    if s.view.phase != AiPhase::ToolRequested || !s.reading {
        return Ok(s.view.clone());
    }
    s.reading = false;
    s.view.phase = AiPhase::MetadataReview;
    s.view.message = "Review the exact request that carries this result before sending it.".into();
    if let Some(explore) = s.view.explore.as_mut() {
        explore.request = None;
        explore.reads.push(AiRead {
            tool: tool(ask),
            target: target(exchange.grant(), ask),
            bytes: result.len() as u32,
        });
        explore.requests = next.request();
        explore.disclosed_bytes = next.disclosed() as u32;
        explore.result = Some(result);
    }
    s.observed = Some((ask, observed));
    s.set_disclosure(Request::Explore(next));
    s.note("metadata_reviewed");
    Ok(s.view.clone())
}

pub(super) async fn follow_up(
    t: &Turn,
    w: &Workbench,
    p: &Profiles,
    prompt: &str,
) -> Result<AiTurn> {
    if t.expired() {
        return t.expire().await;
    }
    const UNAVAILABLE: &str = "A follow-up question is unavailable for this turn.";
    let next = {
        let s = lock(&t.state);
        let (AiPhase::Answered, Some(Request::Explore(exchange)), Some(answer)) =
            (s.view.phase, s.envelope.as_ref(), s.answer.as_ref())
        else {
            return Err(UNAVAILABLE.into());
        };
        // A question that cannot be rendered leaves the answered turn as it is.
        exchange
            .follow_up(answer, prompt)
            .map_err(|e| e.to_string())?
    };
    if let Err(e) = t.verify(w, p).await {
        return exchange::stale(t, &e).await;
    }
    if let Err(e) = t.record("followup_reviewed").await {
        return t.end(AiPhase::Unavailable, &e).await;
    }
    let mut s = lock(&t.state);
    if s.view.phase != AiPhase::Answered {
        return Ok(s.view.clone());
    }
    s.view.phase = AiPhase::FollowupReview;
    s.view.message = "Review the exact follow-up request before sending it.".into();
    let answer = s.answer.clone();
    if let Some(explore) = s.view.explore.as_mut() {
        explore.followed = true;
        explore.requests = next.request();
        explore.answer = answer;
    }
    s.set_disclosure(Request::Explore(next));
    s.note("followup_reviewed");
    Ok(s.view.clone())
}
