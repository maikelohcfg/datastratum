//! Native PostgreSQL metadata disclosures from the primary desktop window: the fixed
//! two-request turn and the bounded multi-step turn.
mod audit;
mod draft;
mod exchange;
mod explore;
mod index;
mod routes;
pub(crate) mod source;

use crate::{profile_network::LiveDatabase, profiles::Profiles, workbench::Workbench};
use audit::Audit;
use datastratum_ai_provider::{Envelope, RateLimit, Scope, ToolCall, Usage};
use datastratum_core::{
    AiContextEntry, AiDisclosure, AiFailure, AiPhase, AiRateLimit, AiRecipient, AiStreamEvent,
    AiTask, AiTurn, AiUsage, MAX_AI_REPLY_BYTES,
};
use datastratum_postgres::ai_context as catalog;
use routes::Route;
use source::Source;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tauri::State;
use tokio::sync::{Semaphore, watch};
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
const STALE: &str = "The PostgreSQL source, provider or review changed. Open a fresh AI context.";
const EXPIRED: &str = "This AI turn expired. Review a new turn before sending another request.";
const TTL: Duration = Duration::from_secs(300);
const CONTEXT_TTL: Duration = Duration::from_secs(1800);

/// The request under review or in flight.
#[derive(Clone)]
enum Request {
    Fixed(Envelope),
    Explore(datastratum_ai_provider::explore::Exchange),
}
impl Request {
    fn json(&self) -> &str {
        match self {
            Self::Fixed(envelope) => envelope.json(),
            Self::Explore(exchange) => exchange.json(),
        }
    }
}

fn uuid(value: &str) -> Result<Uuid> {
    Uuid::parse_str(value).map_err(|_| STALE.into())
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Context {
    id: Uuid,
    opened: Instant,
    released: AtomicBool,
    source: Source,
    table: catalog::Table,
    // Tables of the same schema that the metadata role could describe when the operator last
    // picked the multi-step task. Nothing is listed before that.
    listing: Mutex<Option<explore::Listing>>,
    recipients: Vec<AiRecipient>,
}
impl Context {
    fn object(&self) -> String {
        format!(
            "{}.{}",
            display_ident(&self.table.schema),
            display_ident(&self.table.name)
        )
    }
}
struct Slot {
    context: Arc<Context>,
    turn: Option<Arc<Turn>>,
}

pub(crate) struct AiContexts {
    entries: Mutex<HashMap<Uuid, Slot>>,
    audit: Arc<Audit>,
    readers: Semaphore,
}
impl AiContexts {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            entries: Mutex::default(),
            audit: Arc::new(Audit::new(directory)),
            readers: Semaphore::new(4),
        }
    }
    fn slot(&self, context: Uuid, session: &str) -> Result<Arc<Context>> {
        lock(&self.entries)
            .get(&context)
            .filter(|slot| {
                slot.context.source.target.session_id == session
                    && slot.context.opened.elapsed() < CONTEXT_TTL
            })
            .map(|s| s.context.clone())
            .ok_or_else(|| STALE.into())
    }
    fn turn(&self, id: Uuid, session: &str) -> Result<Arc<Turn>> {
        lock(&self.entries)
            .values()
            .filter(|s| s.context.source.target.session_id == session)
            .filter_map(|s| s.turn.as_ref())
            .find(|t| t.id == id)
            .cloned()
            .ok_or_else(|| STALE.into())
    }
    fn add(&self, context: Arc<Context>) -> Result<()> {
        let mut entries = lock(&self.entries);
        // An existing turn owns its receipt and cancellation handle until settlement.
        entries.retain(|_, s| {
            s.context.opened.elapsed() < CONTEXT_TTL
                || s.turn.as_ref().is_some_and(|t| !lock(&t.state).terminal())
        });
        if entries.len() >= 16 {
            return Err("Close an unused AI context before opening another.".into());
        }
        entries.insert(
            context.id,
            Slot {
                context,
                turn: None,
            },
        );
        Ok(())
    }
    /// Returns the turn this one replaced and whether replacing it completed an answered turn.
    fn install(&self, turn: Arc<Turn>) -> Result<(Option<Arc<Turn>>, bool)> {
        let mut closed = false;
        let mut entries = lock(&self.entries);
        let slot = entries.get_mut(&turn.context.id).ok_or(STALE)?;
        if slot.context.opened.elapsed() >= CONTEXT_TTL {
            return Err(STALE.into());
        }
        // Replacing an unsent review is safe. A concurrent dispatch has its own receipt
        // and must first be stopped or reach a terminal outcome.
        if let Some(old) = slot.turn.as_ref() {
            let mut state = lock(&old.state);
            if state.view.phase == AiPhase::Answered {
                // An answered multi-step turn only waits for an optional follow-up question.
                let answer = state.answer.take().unwrap_or_default();
                old.end_locked(&mut state, AiPhase::Completed, &answer);
                closed = true;
            } else {
                if !state.terminal() && state.view.phase != AiPhase::FirstReview {
                    return Err("Finish or stop the current AI turn first.".into());
                }
                old.end_locked(
                    &mut state,
                    AiPhase::Withheld,
                    "The earlier unsent review was replaced.",
                );
            }
        }
        Ok((slot.turn.replace(turn), closed))
    }
}

struct TurnState {
    view: AiTurn,
    envelope: Option<Request>,
    request: Option<ToolCall>,
    // A multi-step turn's pending tool call, its last reviewed read and its first answer.
    step: Option<datastratum_ai_provider::explore::Step>,
    observed: Option<explore::Observed>,
    answer: Option<String>,
    index_review: Option<datastratum_postgres::index_proposal::Review>,
    reading: bool,
    dispatched: bool,
    // Requests this turn has claimed for dispatch. Streamed text names the request it answers.
    requests: u32,
}
// Streaming stops at the bound past which the provider layer refuses the reply.
const _: () = assert!(MAX_AI_REPLY_BYTES == datastratum_ai_provider::MAX_ANSWER);

fn count(value: Option<u64>) -> Option<u32> {
    value.map(|v| u32::try_from(v).unwrap_or(u32::MAX))
}
fn sum(total: &mut Option<u32>, value: Option<u64>) {
    if let Some(value) = count(value) {
        *total = Some(total.unwrap_or(0).saturating_add(value));
    }
}
impl TurnState {
    /// Keep what the adapter reported for one request: numbers and a bounded reset time only.
    fn absorb(&mut self, usage: Usage, rate_limit: Option<RateLimit>) {
        if usage != Usage::default() {
            let total = self.view.usage.get_or_insert_with(AiUsage::default);
            total.requests += 1;
            sum(&mut total.input_tokens, usage.input_tokens);
            sum(&mut total.output_tokens, usage.output_tokens);
        }
        if let Some(rate) = rate_limit {
            self.view.rate_limit = Some(AiRateLimit {
                requests_remaining: count(rate.requests_remaining),
                tokens_remaining: count(rate.tokens_remaining),
                reset: rate.reset.filter(|r| {
                    r.len() <= 64
                        && r.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b".:+-".contains(&b))
                }),
                retry_after_seconds: rate.retry_after_seconds,
                used_percent: rate.used_percent,
            });
        }
    }
    fn terminal(&self) -> bool {
        !matches!(
            self.view.phase,
            AiPhase::FirstReview
                | AiPhase::FirstSending
                | AiPhase::ToolRequested
                | AiPhase::MetadataReview
                | AiPhase::MetadataSending
                | AiPhase::Answered
                | AiPhase::FollowupReview
                | AiPhase::FollowupSending
        )
    }
    fn note(&mut self, code: &'static str) {
        self.view.events.push(code.into());
    }
    fn set_disclosure(&mut self, request: Request) {
        self.view.disclosure = Some(AiDisclosure {
            id: Uuid::new_v4().to_string(),
            body: request.json().into(),
            bytes: request.json().len() as u32,
        });
        self.envelope = Some(request);
    }
}
struct Turn {
    id: Uuid,
    context: Arc<Context>,
    started: Instant,
    ttl: Duration,
    // Raw names behind a multi-step turn's approved scope.
    approved: Option<explore::Approved>,
    state: Mutex<TurnState>,
    live: tokio::sync::Mutex<Option<LiveDatabase>>,
    // A watch signal retains cancellation that races with a newly admitted worker.
    stop: watch::Sender<bool>,
    route: AiRecipient,
    stamp: Option<[u8; 32]>,
    audit: Arc<Audit>,
}

impl Turn {
    fn expired(&self) -> bool {
        self.started.elapsed() >= self.ttl
            || self.context.opened.elapsed() >= CONTEXT_TTL
            || self.context.released.load(Ordering::Acquire)
    }

    fn current_route(&self) -> Result<Route> {
        routes::configured()?
            .into_iter()
            .find(|r| r.descriptor == self.route && r.stamp() == self.stamp)
            .ok_or_else(|| STALE.into())
    }
    fn view(&self) -> AiTurn {
        lock(&self.state).view.clone()
    }
    async fn record(&self, event: &'static str) -> Result<()> {
        self.audit
            .record(
                self.id,
                self.context.source.owner,
                self.context.source.target.connection_revision,
                event,
                &self.route,
            )
            .await
    }
    fn end_locked(&self, s: &mut TurnState, phase: AiPhase, message: &str) {
        if s.terminal() {
            return;
        }
        s.view.phase = phase;
        s.view.message = message.into();
        s.view.disclosure = None;
        s.view.metadata.clear();
        s.view.plan.clear();
        s.index_review = None;
        if phase != AiPhase::Completed {
            s.view.columns.clear();
            s.view.index_query = None;
            s.view.proposal_id = None;
            s.view.sql_draft = None;
            s.view.explore = None;
        }
        if let Some(explore) = s.view.explore.as_mut() {
            explore.request = None;
            explore.result = None;
            // A turn closed before its follow-up was answered has one answer, the message.
            if explore.answer.as_deref() == Some(message) {
                explore.answer = None;
            }
        }
        s.envelope = None;
        s.request = None;
        s.step = None;
        s.observed = None;
        s.answer = None;
        s.reading = false;
        s.note(outcome_event(phase));
        self.stop.send_replace(true);
        // A concurrent database operation owns the lock only while its cancellable future is alive.
        // The worker drops its connection after observing the signal.
        if let Ok(mut live) = self.live.try_lock() {
            live.take();
        }
    }
    async fn end(&self, phase: AiPhase, message: &str) -> Result<AiTurn> {
        self.settle(phase, message, |_| {}).await
    }
    /// Close the turn after a failed provider request, keeping its stable code and numbers.
    async fn fail(&self, phase: AiPhase, message: &str, failure: AiFailure) -> Result<AiTurn> {
        self.settle(phase, message, |view| view.failure = Some(failure))
            .await
    }
    /// Close a draft turn with the provider's reply. The statement, when the reply holds exactly
    /// one SELECT, becomes visible in the same transition that completes the turn.
    async fn answer(&self, reply: &str) -> Result<AiTurn> {
        let drafting = lock(&self.state).view.task == AiTask::Draft;
        let sql = drafting.then(|| draft::extract(reply)).flatten();
        self.settle(AiPhase::Completed, reply, |view| view.sql_draft = sql)
            .await
    }
    async fn settle(
        &self,
        phase: AiPhase,
        message: &str,
        apply: impl FnOnce(&mut AiTurn),
    ) -> Result<AiTurn> {
        let (view, changed) = {
            let mut s = lock(&self.state);
            let changed = !s.terminal();
            if changed {
                apply(&mut s.view);
            }
            self.end_locked(&mut s, phase, message);
            (s.view.clone(), changed)
        };
        if changed {
            self.record(outcome_event(phase)).await?;
        }
        self.live.lock().await.take();
        Ok(view)
    }
    async fn verify(&self, w: &Workbench, p: &Profiles) -> Result<catalog::Table> {
        if *self.stop.borrow() || self.expired() {
            return Err(EXPIRED.into());
        }
        self.current_route()?;
        self.context.source.check(w, p).await?;
        let columns = lock(&self.state).view.columns.clone();
        let observed = {
            let mut live = self.live.lock().await;
            let live = live.as_mut().ok_or(STALE)?;
            self.context
                .source
                .observe(
                    live,
                    &self.context.table.schema,
                    &self.context.table.name,
                    self.selection(&columns)?,
                )
                .await?
        };
        if observed != self.scoped(&columns)? {
            return Err(STALE.into());
        }
        self.context.source.check(w, p).await?;
        if *self.stop.borrow() || self.expired() {
            return Err(EXPIRED.into());
        }
        Ok(observed)
    }
    /// The columns a metadata check reads. A multi-step turn selects no columns and binds its
    /// authority to the whole opened table.
    fn selection<'a>(&self, columns: &'a [String]) -> Result<Option<&'a [String]>> {
        match (columns.is_empty(), self.approved.is_some()) {
            (true, true) => Ok(None),
            (false, false) => Ok(Some(columns)),
            _ => Err(STALE.into()),
        }
    }
    fn scoped(&self, columns: &[String]) -> Result<catalog::Table> {
        match self.selection(columns)? {
            Some(columns) => self.context.table.scope(columns),
            None => Ok(self.context.table.clone()),
        }
    }
    fn start_expiry(turn: &Arc<Self>) {
        let weak = Arc::downgrade(turn);
        let remaining = turn
            .ttl
            .min(CONTEXT_TTL.saturating_sub(turn.context.opened.elapsed()));
        tokio::spawn(async move {
            tokio::time::sleep(remaining).await;
            if let Some(t) = weak.upgrade() {
                let _ = t.expire().await;
            }
        });
    }
    async fn expire(&self) -> Result<AiTurn> {
        Ok(redact(exchange::lapse(self).await?, EXPIRED))
    }
}

fn redact(mut view: AiTurn, detail: &str) -> AiTurn {
    if view.phase != AiPhase::Uncertain {
        view.phase = AiPhase::Stale;
        view.message = detail.into();
    }
    view.columns.clear();
    view.plan.clear();
    view.index_query = None;
    view.proposal_id = None;
    view.sql_draft = None;
    view.explore = None;
    view.metadata.clear();
    view.disclosure = None;
    view
}

fn outcome_event(phase: AiPhase) -> &'static str {
    match phase {
        AiPhase::Completed => "completed",
        AiPhase::Declined => "declined",
        AiPhase::Kept => "kept",
        AiPhase::Denied => "denied",
        AiPhase::Stale => "stale",
        AiPhase::Unavailable => "unavailable",
        AiPhase::Uncertain => "uncertain",
        AiPhase::Withheld => "withheld",
        AiPhase::Stopped => "stopped",
        _ => unreachable!("terminal AI phase required"),
    }
}
fn display_ident(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_lowercase() || b == b'_' || (i > 0 && b.is_ascii_digit()))
    {
        s.into()
    } else {
        format!("\"{}\"", s.replace('"', "\"\""))
    }
}

#[tauri::command]
pub(crate) async fn ai_context_open(
    state: State<'_, AiContexts>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    schema: String,
    table: String,
) -> Result<AiContextEntry> {
    if [&schema, &table]
        .iter()
        .any(|s| s.is_empty() || s.len() > 63 || s.contains('\0'))
    {
        return Err(STALE.into());
    }
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::AiContext,
        datastratum_core::UsageEngine::Postgresql,
    );
    let _reader = state
        .readers
        .try_acquire()
        .map_err(|_| "Other AI metadata reads are in progress.")?;
    let source = Source::capture(&workbench, &profiles, &session_id).await?;
    let mut live = source.connect_live(&workbench).await?;
    let table = source.observe(&mut live, &schema, &table, None).await?;
    drop(live);
    source.check(&workbench, &profiles).await?;
    let routes = routes::configured()?;
    let context = Arc::new(Context {
        id: Uuid::new_v4(),
        opened: Instant::now(),
        released: AtomicBool::new(false),
        source,
        table,
        listing: Mutex::default(),
        recipients: routes.into_iter().map(|r| r.descriptor).collect(),
    });
    let entry = AiContextEntry {
        id: context.id.to_string(),
        role: catalog::ROLE.into(),
        columns: context.table.columns.clone(),
        recipients: context.recipients.clone(),
        table: context.table.name.clone(),
    };
    state.add(context)?;
    Ok(entry)
}

/// List the tables a multi-step turn can approve. The operator asks for this by picking that
/// task; opening the assistant does not read it.
#[tauri::command]
pub(crate) async fn ai_context_tables(
    state: State<'_, AiContexts>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    context_id: String,
) -> Result<datastratum_core::AiTableList> {
    let _reader = state
        .readers
        .try_acquire()
        .map_err(|_| "Other AI metadata reads are in progress.")?;
    let context = state.slot(uuid(&context_id)?, &session_id)?;
    context.source.check(&workbench, &profiles).await?;
    let mut live = context.source.connect_live(&workbench).await?;
    let found = explore::listed(&context.source, &mut live, &context.table).await;
    drop(live);
    context.source.check(&workbench, &profiles).await?;
    let found = found?;
    let list = explore::picker(&context.table.schema, &found);
    *lock(&context.listing) = Some(found);
    Ok(list)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn ai_context_review(
    state: State<'_, AiContexts>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    context_id: String,
    recipient_id: String,
    local_only: bool,
    prompt: String,
    columns: Vec<String>,
    index_query: Option<datastratum_core::AiIndexQuery>,
    task: Option<AiTask>,
    tables: Option<Vec<String>>,
) -> Result<AiTurn> {
    // Callers that predate the task argument describe an index turn by its query alone.
    let task = task.unwrap_or(if index_query.is_some() {
        AiTask::Index
    } else {
        AiTask::Explain
    });
    if (task == AiTask::Index) != index_query.is_some() {
        return Err("Choose one assistant task for this turn.".into());
    }
    let _reader = state
        .readers
        .try_acquire()
        .map_err(|_| "Other AI metadata reads are in progress.")?;
    let context = state.slot(uuid(&context_id)?, &session_id)?;
    let route = routes::configured()?
        .into_iter()
        .find(|r| {
            r.descriptor.id == recipient_id
                && (!local_only || r.descriptor.local)
                && context.recipients.contains(&r.descriptor)
        })
        .ok_or(STALE)?;
    if (task == AiTask::Explore) != tables.is_some() {
        return Err("Choose one assistant task for this turn.".into());
    }
    let mut approved = None;
    let mut exploring = None;
    let (request, columns) = if let Some(tables) = tables {
        // A multi-step turn selects tables, not columns of the opened table.
        let (exchange, scope, view) = explore::first(&route.recipient, &prompt, &context, &tables)?;
        approved = Some(scope);
        exploring = Some(view);
        (Request::Explore(exchange), vec![])
    } else {
        if !(1..=3).contains(&columns.len())
            || columns
                .iter()
                .any(|name| !context.table.columns.iter().any(|c| c.name == *name))
        {
            return Err("Choose one to three available columns.".into());
        }
        let object = context.object();
        let scope = Scope {
            object,
            columns: columns.clone(),
        };
        let envelope = match (&index_query, task) {
            (Some(query), _) => Envelope::index(&route.recipient, &prompt, scope, query.clone()),
            (None, AiTask::Draft) => Envelope::draft(&route.recipient, &prompt, scope),
            (None, _) => Envelope::first(&route.recipient, &prompt, scope),
        }
        .map_err(|e| e.to_string())?;
        (Request::Fixed(envelope), columns)
    };
    context.source.check(&workbench, &profiles).await?;
    let mut live = context.source.connect_live(&workbench).await?;
    let (selected, expected) = if columns.is_empty() {
        (None, context.table.clone())
    } else {
        (Some(&columns[..]), context.table.scope(&columns)?)
    };
    if context
        .source
        .observe(
            &mut live,
            &context.table.schema,
            &context.table.name,
            selected,
        )
        .await?
        != expected
    {
        return Err(STALE.into());
    }
    context.source.check(&workbench, &profiles).await?;
    let id = Uuid::new_v4();
    let mut turn_state = TurnState {
        view: AiTurn {
            id: id.to_string(),
            context_id,
            phase: AiPhase::FirstReview,
            recipient: route.descriptor.clone(),
            columns,
            disclosure: None,
            metadata: vec![],
            index_query,
            proposal_id: None,
            task,
            sql_draft: None,
            usage: None,
            rate_limit: None,
            failure: None,
            explore: exploring,
            plan: vec![],
            message: "Review the exact first request before sending it.".into(),
            events: vec!["first_reviewed".into()],
        },
        envelope: None,
        request: None,
        step: None,
        observed: None,
        answer: None,
        index_review: None,
        reading: false,
        dispatched: false,
        requests: 0,
    };
    turn_state.set_disclosure(request);
    let turn = Arc::new(Turn {
        id,
        context,
        started: Instant::now(),
        ttl: if approved.is_some() {
            explore::TTL
        } else {
            TTL
        },
        approved,
        state: Mutex::new(turn_state),
        live: tokio::sync::Mutex::new(Some(live)),
        stop: watch::channel(false).0,
        stamp: route.stamp(),
        route: route.descriptor,
        audit: state.audit.clone(),
    });
    turn.record("first_reviewed").await?;
    let (old, closed) = state.install(turn.clone())?;
    Turn::start_expiry(&turn);
    if let Some(old) = old {
        if closed {
            old.record("completed").await?;
            old.live.lock().await.take();
        } else if matches!(old.view().phase, AiPhase::Withheld) {
            old.record("withheld").await?;
        }
    }
    Ok(turn.view())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn ai_context_send<R: tauri::Runtime>(
    window: tauri::WebviewWindow<R>,
    state: State<'_, AiContexts>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    turn_id: String,
    consent_id: String,
    reply: tauri::ipc::Channel<AiStreamEvent>,
) -> Result<AiTurn> {
    let turn = state.turn(uuid(&turn_id)?, &session_id)?;
    use tauri::Manager;
    let proposals = window.try_state::<crate::index_proposals::IndexProposals>();
    // Reply text goes only to the WebView that opened this channel. A failed send loses that
    // fragment on screen; the settled turn still carries the complete reply.
    let progress = |event: AiStreamEvent| {
        let _ = reply.send(event);
    };
    exchange::send(
        &turn,
        &workbench,
        &profiles,
        &consent_id,
        proposals.as_deref(),
        &progress,
    )
    .await
}

#[tauri::command]
pub(crate) async fn ai_context_allow(
    state: State<'_, AiContexts>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    turn_id: String,
) -> Result<AiTurn> {
    let turn = state.turn(uuid(&turn_id)?, &session_id)?;
    if turn.approved.is_some() {
        return explore::allow(&turn, &workbench, &profiles).await;
    }
    exchange::allow(&turn, &workbench, &profiles).await
}

/// Prepare the one follow-up question of an answered multi-step turn for review.
#[tauri::command]
pub(crate) async fn ai_context_followup(
    state: State<'_, AiContexts>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    turn_id: String,
    prompt: String,
) -> Result<AiTurn> {
    let turn = state.turn(uuid(&turn_id)?, &session_id)?;
    explore::follow_up(&turn, &workbench, &profiles, &prompt).await
}

#[tauri::command]
pub(crate) async fn ai_context_stop(
    state: State<'_, AiContexts>,
    session_id: String,
    turn_id: String,
) -> Result<AiTurn> {
    let t = state.turn(uuid(&turn_id)?, &session_id)?;
    let answered = matches!(
        t.view().phase,
        AiPhase::Answered | AiPhase::FollowupReview | AiPhase::FollowupSending
    );
    let mut view = exchange::stop(&t).await?;
    if answered && view.phase == AiPhase::Completed {
        // Closing an answered multi-step turn keeps the answer it already showed.
        return Ok(view);
    }
    if view.phase == AiPhase::Completed {
        view.message = "The provider already replied and the turn is closed.".into();
    }
    view.columns.clear();
    view.plan.clear();
    view.index_query = None;
    view.proposal_id = None;
    view.sql_draft = None;
    view.explore = None;
    Ok(view)
}

#[tauri::command]
pub(crate) async fn ai_context_status(
    state: State<'_, AiContexts>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    turn_id: String,
) -> Result<AiTurn> {
    let turn = state.turn(uuid(&turn_id)?, &session_id)?;
    loop {
        if turn.expired() {
            return turn.expire().await;
        }
        let status = turn.view();
        let authority = if status.phase == AiPhase::Completed {
            // The live grant has already closed. Reopen a dedicated read-only connection
            // before returning any cached model text to a desynchronised WebView.
            let _permit = state
                .readers
                .try_acquire()
                .map_err(|_| "Other AI metadata reads are in progress.")?;
            async {
                turn.current_route()?;
                turn.context.source.check(&workbench, &profiles).await?;
                let mut live = turn.context.source.connect_live(&workbench).await?;
                let observed = turn
                    .context
                    .source
                    .observe(
                        &mut live,
                        &turn.context.table.schema,
                        &turn.context.table.name,
                        turn.selection(&status.columns)?,
                    )
                    .await?;
                if observed != turn.scoped(&status.columns)? {
                    return Err(STALE.into());
                }
                turn.context.source.check(&workbench, &profiles).await
            }
            .await
        } else if matches!(
            status.phase,
            AiPhase::FirstReview
                | AiPhase::ToolRequested
                | AiPhase::MetadataReview
                | AiPhase::FirstSending
                | AiPhase::MetadataSending
                | AiPhase::Answered
                | AiPhase::FollowupReview
                | AiPhase::FollowupSending
        ) {
            turn.verify(&workbench, &profiles).await.map(|_| ())
        } else {
            turn.context.source.check(&workbench, &profiles).await
        };
        let observed = turn.view();
        if observed.phase != status.phase {
            // Completion or cancellation can release the operation connection during
            // the authority check. Check the newly observed phase before returning it.
            continue;
        }
        return match authority {
            Ok(()) if !turn.expired() => Ok(observed),
            _ => Ok(redact(exchange::stale(&turn, STALE).await?, STALE)),
        };
    }
}

#[tauri::command]
pub(crate) async fn ai_context_release(
    state: State<'_, AiContexts>,
    session_id: String,
    context_id: String,
) -> Result<()> {
    let slot = {
        let mut entries = lock(&state.entries);
        let id = uuid(&context_id)?;
        if entries
            .get(&id)
            .is_none_or(|s| s.context.source.target.session_id != session_id)
        {
            return Err(STALE.into());
        }
        let slot = entries.remove(&id).ok_or(STALE)?;
        slot.context.released.store(true, Ordering::Release);
        slot
    };
    if let Some(turn) = slot.turn {
        exchange::stop(&turn).await?;
        turn.record("released").await?;
    }
    Ok(())
}
