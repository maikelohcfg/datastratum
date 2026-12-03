use super::*;
use datastratum_ai_provider::explore::Turned;
use datastratum_ai_provider::{Column, Delivery, Reply, StreamEvent};

enum Got {
    Fixed(Reply),
    Explore(Turned),
}

struct SendPlan {
    request: u32,
    phase: AiPhase,
    authorized: &'static str,
    dispatched: &'static str,
    envelope: Request,
}

fn claim(t: &Turn, consent: &str) -> Result<SendPlan> {
    let mut s = lock(&t.state);
    if s.view.disclosure.as_ref().is_none_or(|d| d.id != consent) || t.expired() {
        return Err("This disclosure has expired or has already been consumed.".into());
    }
    let (phase, authorized, dispatched) = match s.view.phase {
        AiPhase::FirstReview => (
            AiPhase::FirstSending,
            "first_authorized",
            "first_dispatched",
        ),
        AiPhase::MetadataReview => (
            AiPhase::MetadataSending,
            "metadata_authorized",
            "metadata_dispatched",
        ),
        AiPhase::FollowupReview => (
            AiPhase::FollowupSending,
            "followup_authorized",
            "followup_dispatched",
        ),
        _ => return Err("This disclosure has already been consumed.".into()),
    };
    let envelope = s.envelope.clone().ok_or(STALE)?;
    s.view.phase = phase;
    s.view.disclosure = None;
    if let Some(explore) = s.view.explore.as_mut() {
        explore.result = None;
    }
    s.dispatched = false;
    s.requests += 1;
    s.view.message = "Waiting for the selected provider.".into();
    Ok(SendPlan {
        request: s.requests,
        phase,
        authorized,
        dispatched,
        envelope,
    })
}

// Cancellation, uncertainty and expiry all compete for one state transition under this lock.
async fn terminate(
    t: &Turn,
    decide: impl FnOnce(&TurnState) -> (AiPhase, String),
) -> Result<AiTurn> {
    let (view, changed) = {
        let mut s = lock(&t.state);
        let changed = !s.terminal();
        if changed {
            let (phase, message) = decide(&s);
            t.end_locked(&mut s, phase, &message);
        }
        (s.view.clone(), changed)
    };
    if changed {
        t.record(outcome_event(view.phase)).await?;
    }
    t.live.lock().await.take();
    Ok(view)
}
fn sending(phase: AiPhase) -> bool {
    matches!(
        phase,
        AiPhase::FirstSending | AiPhase::MetadataSending | AiPhase::FollowupSending
    )
}
fn invalidation(phase: AiPhase, dispatched: bool, detail: &str) -> (AiPhase, String) {
    if dispatched && sending(phase) {
        (
            AiPhase::Uncertain,
            "Local authority ended after dispatch. Delivery is unconfirmed.".into(),
        )
    } else {
        (AiPhase::Stale, detail.into())
    }
}

pub(super) async fn stale(t: &Turn, detail: &str) -> Result<AiTurn> {
    terminate(t, |s| invalidation(s.view.phase, s.dispatched, detail)).await
}
/// The first answer of a multi-step turn, which closing the turn keeps on screen.
fn answered(s: &TurnState) -> Option<(AiPhase, String)> {
    let waiting = matches!(s.view.phase, AiPhase::Answered | AiPhase::FollowupReview)
        || (s.view.phase == AiPhase::FollowupSending && !s.dispatched);
    waiting.then(|| (AiPhase::Completed, s.answer.clone().unwrap_or_default()))
}

/// The turn's time ran out. An answered multi-step turn is complete; anything else is stale.
pub(super) async fn lapse(t: &Turn) -> Result<AiTurn> {
    terminate(t, |s| {
        answered(s).unwrap_or_else(|| invalidation(s.view.phase, s.dispatched, EXPIRED))
    })
    .await
}
pub(super) async fn stop(t: &Turn) -> Result<AiTurn> {
    terminate(t, |s| {
        if let Some(closed) = answered(s) {
            return closed;
        }
        let (phase,message) = match s.view.phase {
            AiPhase::ToolRequested if !s.reading && s.view.explore.is_some() => (AiPhase::Declined,
                "The metadata read was declined. Earlier requests of this turn were already sent."),
            AiPhase::ToolRequested if !s.reading => (AiPhase::Declined,
                "The metadata read was declined. The first request was already sent."),
            AiPhase::MetadataReview if s.view.explore.is_some() => (AiPhase::Kept,
                "The latest metadata result stayed on this device. Earlier requests of this turn were already sent."),
            AiPhase::MetadataReview => (AiPhase::Kept,
                "The metadata result stayed on this device. The first request was already sent."),
            phase if sending(phase) && s.dispatched => (AiPhase::Uncertain,
                "Stopped waiting after dispatch. The recipient may already have received the reviewed request."),
            AiPhase::FirstReview | AiPhase::FirstSending => (AiPhase::Withheld,
                "Stopped before dispatching the first request."),
            _ => (AiPhase::Stopped, "The first request was sent. Further reads and disclosures have stopped."),
        };
        (phase,message.into())
    }).await
}

pub(super) async fn send(
    t: &Turn,
    w: &Workbench,
    p: &Profiles,
    consent: &str,
    proposals: Option<&crate::index_proposals::IndexProposals>,
    progress: &(dyn Fn(AiStreamEvent) + Send + Sync),
) -> Result<AiTurn> {
    if t.expired() {
        return t.expire().await;
    }
    let plan = claim(t, consent)?;
    let mut cancelled = t.stop.subscribe();
    if let Err(e) = t.record(plan.authorized).await {
        return t.end(AiPhase::Unavailable, &e).await;
    }
    {
        let mut s = lock(&t.state);
        if s.view.phase != plan.phase {
            return Ok(s.view.clone());
        }
        s.note(plan.authorized);
    }
    let route = match t.current_route() {
        Ok(r) => r,
        Err(e) => return stale(t, &e).await,
    };
    let rejection = Mutex::new(None::<String>);
    // Reply text reaches the panel as it arrives, before the complete reply is validated. Only
    // the request this turn is still waiting for may put text on screen, and never more than a
    // valid reply can hold.
    let (mut bytes, mut units) = (0usize, 0u32);
    let mut stream = |event: StreamEvent| {
        let StreamEvent::Text(text) = event else {
            return;
        };
        bytes = bytes.saturating_add(text.len());
        if bytes > MAX_AI_REPLY_BYTES || *t.stop.borrow() {
            return;
        }
        {
            let s = lock(&t.state);
            if s.view.phase != plan.phase || !s.dispatched {
                return;
            }
        }
        let offset = units;
        units = units.saturating_add(text.encode_utf16().count() as u32);
        progress(AiStreamEvent {
            turn_id: t.id.to_string(),
            request: plan.request,
            offset,
            text,
        });
    };
    let admit = || async {
        // Preflight traffic contains only the model name. Recheck native authority after
        // the target socket and model are ready and immediately before releasing body bytes.
        if let Err(e) = index::recheck(t, w, p).await {
            *lock(&rejection) = Some(e);
            return false;
        }
        if let Err(e) = explore::recheck(t).await {
            *lock(&rejection) = Some(e);
            return false;
        }
        #[cfg(all(test, feature = "fixtures"))]
        if plan.phase == AiPhase::MetadataSending && t.view().index_query.is_some() {
            crate::ai_index_integration::pause_after_plan_check().await;
        }
        if let Err(e) = t.verify(w, p).await {
            *lock(&rejection) = Some(e);
            return false;
        }
        let admitted = t
            .context
            .source
            .with_authority(w, p, || {
                let mut state = lock(&t.state);
                if state.view.phase != plan.phase || t.expired() || t.current_route().is_err() {
                    return Err(STALE.to_owned());
                }
                state.dispatched = true;
                Ok(())
            })
            .await;
        if let Err(e) = admitted {
            *lock(&rejection) = Some(e);
            return false;
        }
        true
    };
    let response = async {
        match &plan.envelope {
            Request::Fixed(envelope) => envelope
                .send(route.bearer(), admit, &mut stream)
                .await
                .map(|o| (Got::Fixed(o.reply), o.usage, o.rate_limit)),
            Request::Explore(exchange) => exchange
                .send(route.bearer(), admit, &mut stream)
                .await
                .map(|o| (Got::Explore(o.reply), o.usage, o.rate_limit)),
        }
    };
    let result = tokio::select! {
        biased;
        _=cancelled.wait_for(|cancel|*cancel)=>return Ok(t.view()),
        value=response=>value,
    };
    if t.view().phase != plan.phase {
        return Ok(t.view());
    }
    // Record known dispatch independently of receiving a valid tool request. A cancelled
    // pending transport is conservatively uncertain; it is never automatically retried.
    if lock(&t.state).dispatched {
        if let Err(e) = t.record(plan.dispatched).await {
            return t.end(AiPhase::Uncertain, &e).await;
        }
        let mut s = lock(&t.state);
        if s.view.phase != plan.phase {
            return Ok(s.view.clone());
        }
        s.note(plan.dispatched);
    }
    let reply = match result {
        Err(e) => {
            let phase = match (e.code(), e.delivery()) {
                ("context_changed", _) | ("stale", _) => AiPhase::Stale,
                ("tool_denied", _) => AiPhase::Denied,
                (_, Delivery::Unconfirmed) => AiPhase::Uncertain,
                (_, _) => AiPhase::Unavailable,
            };
            let message = lock(&rejection).take().unwrap_or_else(|| e.to_string());
            let failure = AiFailure {
                code: e.code().into(),
                status: e.status(),
                retry_after_seconds: e.retry_after(),
            };
            return t.fail(phase, &message, failure).await;
        }
        Ok((reply, usage, rate_limit)) => {
            let mut s = lock(&t.state);
            if s.view.phase != plan.phase {
                return Ok(s.view.clone());
            }
            s.absorb(usage, rate_limit);
            reply
        }
    };
    // The provider may have taken time. A revoked source cannot introduce a new grant.
    if let Err(detail) = t.verify(w, p).await {
        return t
            .end(
                AiPhase::Stale,
                &format!("The recipient replied, but authority changed. {detail}"),
            )
            .await;
    }
    let reply = match (reply, &plan.envelope) {
        (Got::Explore(turned), Request::Explore(exchange)) => {
            return explore::received(t, plan.phase, exchange, turned).await;
        }
        (Got::Fixed(reply), Request::Fixed(_)) => reply,
        _ => return t.end(AiPhase::Stale, STALE).await,
    };
    match reply {
        Reply::IndexRequested => index::register(t, w, p, proposals).await,
        Reply::Answer(answer) => t.answer(&answer).await,
        Reply::Tool(call) => {
            if plan.phase != AiPhase::FirstSending {
                return t
                    .end(
                        AiPhase::Denied,
                        "A second tool request is outside this turn.",
                    )
                    .await;
            }
            if let Err(e) = t.record("tool_requested").await {
                return t.end(AiPhase::Unavailable, &e).await;
            }
            let mut s = lock(&t.state);
            if s.view.phase != plan.phase {
                return Ok(s.view.clone());
            }
            s.request = Some(call);
            s.view.phase = AiPhase::ToolRequested;
            s.dispatched = false;
            s.note("tool_requested");
            s.view.message = if s.view.index_query.is_some() { "The provider requested the selected column definitions and a PostgreSQL estimate for the reviewed query." } else { "The provider requested one read of the selected column definitions." }.into();
            Ok(s.view.clone())
        }
    }
}

pub(super) async fn allow(t: &Turn, w: &Workbench, p: &Profiles) -> Result<AiTurn> {
    if t.expired() {
        return t.expire().await;
    }
    let (envelope, request) = {
        let mut s = lock(&t.state);
        if s.view.phase != AiPhase::ToolRequested || s.reading {
            return Err("The metadata grant is unavailable or has already been used.".into());
        }
        let request = s.request.take().ok_or(STALE)?;
        if request.scope().object != t.context.object() || request.scope().columns != s.view.columns
        {
            return Err(STALE.into());
        }
        let Some(Request::Fixed(envelope)) = s.envelope.clone() else {
            return Err(STALE.into());
        };
        s.reading = true;
        (envelope, request)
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
    let result = tokio::select! {
        biased;
        _=cancelled.wait_for(|cancel|*cancel)=>return Ok(t.view()),
        result=t.verify(w,p)=>result,
    };
    let table = match result {
        Ok(v) => v,
        Err(e) => return t.end(AiPhase::Stale, &e).await,
    };
    let mut metadata = Vec::with_capacity(request.scope().columns.len());
    for name in &request.scope().columns {
        let Some(column) = table.columns.iter().find(|col| col.name == *name) else {
            return t.end(AiPhase::Denied, STALE).await;
        };
        metadata.push(column.clone());
    }
    let columns = metadata
        .iter()
        .map(|c| Column {
            name: c.name.clone(),
            r#type: c.native_type.clone(),
            nullable: c.nullable,
        })
        .collect::<Vec<_>>();
    let investigation = t.view().index_query;
    let review = if let Some(query) = investigation {
        let read = tokio::select! {
            biased;
            _=cancelled.wait_for(|stop|*stop)=>return Ok(t.view()),
            result=index::estimate(t,w,p,&query)=>result,
        };
        match read {
            Ok(review) => Some(review),
            Err(e) => return t.end(AiPhase::Unavailable, &e).await,
        }
    } else {
        None
    };
    let nodes = review.as_ref().map(index::nodes).unwrap_or_default();
    let followup = match review.as_ref() {
        Some(review) => envelope.with_estimate(&request, &columns, &review.query, &nodes),
        None => envelope.followup(&request, &columns),
    };
    let second = match followup {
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
    s.view.metadata = metadata;
    s.view.plan = nodes;
    s.index_review = review;
    s.view.message = "Review the exact metadata request before sending it.".into();
    s.set_disclosure(Request::Fixed(second));
    s.note("metadata_reviewed");
    Ok(s.view.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_admission_retains_uncertain_delivery() {
        for phase in [
            AiPhase::FirstSending,
            AiPhase::MetadataSending,
            AiPhase::FollowupSending,
        ] {
            assert_eq!(
                invalidation(phase, false, EXPIRED),
                (AiPhase::Stale, EXPIRED.into())
            );
            assert_eq!(invalidation(phase, true, EXPIRED).0, AiPhase::Uncertain);
        }
        assert_eq!(
            invalidation(AiPhase::MetadataReview, false, EXPIRED).0,
            AiPhase::Stale
        );
    }

    #[test]
    fn stale_status_cannot_reveal_an_earlier_answer_or_review() {
        let previous = AiTurn {
            id: "turn".into(),
            context_id: "context".into(),
            phase: AiPhase::Completed,
            recipient: AiRecipient {
                id: "local".into(),
                label: "Local".into(),
                endpoint: "http://127.0.0.1/api/chat".into(),
                model: "model".into(),
                local: true,
                kind: datastratum_core::AiProviderKind::Ollama,
                experimental: false,
            },
            columns: vec!["hidden".into()],
            metadata: vec![datastratum_core::AiColumn {
                name: "hidden".into(),
                native_type: "integer".into(),
                nullable: true,
            }],
            disclosure: Some(AiDisclosure {
                id: "old".into(),
                body: "sensitive".into(),
                bytes: 9,
            }),
            plan: vec![],
            index_query: None,
            proposal_id: None,
            task: datastratum_core::AiTask::Draft,
            sql_draft: Some("SELECT hidden".into()),
            usage: None,
            rate_limit: None,
            failure: None,
            explore: Some(datastratum_core::AiExplore {
                schema: "hidden".into(),
                tables: vec!["hidden.table".into()],
                request: None,
                result: Some("sensitive".into()),
                answer: Some("sensitive".into()),
                reads: vec![],
                requests: 2,
                disclosed_bytes: 9,
                followed: false,
                list_notice: "sensitive".into(),
            }),
            message: "sensitive".into(),
            events: vec!["completed".into()],
        };
        let receipt = redact(previous, STALE);
        assert_eq!(receipt.phase, AiPhase::Stale);
        assert_eq!(receipt.message, STALE);
        assert!(
            receipt.columns.is_empty()
                && receipt.metadata.is_empty()
                && receipt.disclosure.is_none()
                && receipt.sql_draft.is_none()
                && receipt.explore.is_none()
        );
        assert_eq!(receipt.events, ["completed"]);
    }
}
