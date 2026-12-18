use super::*;
use datastratum_mcp_bridge::{Broker, Column, Describe, Endpoint, Pending};
use tauri::{AppHandle, Manager, Runtime};
use tokio::time::{timeout, timeout_at};

struct Host<R: Runtime>(AppHandle<R>);
pub(crate) fn start_mcp_host<R: Runtime>(
    app: AppHandle<R>,
) -> tauri::async_runtime::JoinHandle<()> {
    // Do not retain an app handle from its own state. Binding checks still run
    // at admission and publication, including if the bridge is inactive.
    let registry = Arc::downgrade(&app.state::<McpClients>().inner);
    if let Some(workspaces) = app.try_state::<crate::workspaces::Workspaces>() {
        workspaces.observe_disconnect(move |workspace| {
            if let Some(registry) = registry.upgrade()
                && let Ok(mut state) = registry.lock()
                && let Some(r) = state.as_mut()
            {
                r.close_workspace_access(workspace);
            }
        });
    }
    tauri::async_runtime::spawn(async move {
        let state = app.state::<McpClients>();
        if let Err(reason) = state.access(|_, _| Ok(())) {
            if let Ok(mut f) = state.failure.lock() {
                *f = Some(reason);
            }
            return;
        }
        let result = match Endpoint::for_state(&state.directory) {
            Ok(endpoint) => {
                datastratum_mcp_bridge::serve(endpoint, Arc::new(Host(app.clone()))).await
            }
            Err(e) => Err(e),
        };
        if result.is_err()
            && let Ok(mut f) = state.failure.lock()
        {
            *f = Some("The desktop could not open its private MCP endpoint.".into());
        }
    })
}

#[derive(Clone)]
struct Admission {
    owner: String,
    grant: Grant,
    binding: Option<String>,
    epoch: u64,
}

impl<R: Runtime> Host<R> {
    fn require_active(&self, session: &str) -> std::result::Result<(), Denial> {
        self.0
            .state::<McpClients>()
            .access(|r, _| r.activity_epoch(session).map(|_| ()))
            .map_err(|error| {
                if error == policy::PAUSED {
                    Denial::new("client_paused")
                } else {
                    denied()
                }
            })
    }

    async fn read(
        &self,
        session: &str,
        a: &Admission,
        names: &[String],
    ) -> Result<(Source, Vec<Column>)> {
        let registry = self.0.state::<crate::workspaces::Workspaces>();
        let p = self.0.state::<Profiles>();
        let state = self.0.state::<McpClients>();
        let _permit = state
            .readers
            .try_acquire()
            .map_err(|_| "Other metadata reads are in progress.")?;
        // Resolve only the workspace that holds the grant's own connection: its bound
        // session, or for a restored registration the open workspace of its saved profile.
        let bound = match &a.binding {
            Some(id) => {
                let w = registry.for_session(id).await;
                let target = w.saved_postgres_target().await;
                target.map(|target| (w, target))
            }
            None => {
                registry
                    .saved_postgres_database(
                        &a.grant.owner,
                        a.grant.revision,
                        &a.grant.native.database,
                    )
                    .await
            }
        };
        let (w, target) = bound.ok_or(if a.binding.is_some() {
            STALE
        } else {
            "Open the saved PostgreSQL connection."
        })?;
        if a.binding.is_none() && target.connection_id != a.grant.owner {
            return Err("Open the saved PostgreSQL connection.".into());
        }
        if a.binding
            .as_ref()
            .is_some_and(|id| id != &target.session_id)
        {
            return Err(STALE.into());
        }
        let source = a.grant.source(target)?;
        // A restored public registration may attach only to an already opened matching
        // saved profile. The dedicated reader also verifies database, role and table identity.
        source.check(&w, &p).await?;
        state.access(|r, _| Self::check(r, session, a, &source))?;
        let mut live = source.connect(&p).await?;
        let g = &a.grant;
        let table = source
            .observe(
                &mut live,
                &g.view.schema,
                &g.view.table,
                Some(&g.view.columns),
            )
            .await?;
        drop(live);
        if table.fingerprint()? != g.shape {
            return Err(STALE.into());
        }
        let columns = table
            .scope(names)?
            .columns
            .into_iter()
            .map(|c| Column {
                name: c.name,
                native_type: c.native_type,
                nullable: c.nullable,
            })
            .collect::<Vec<_>>();
        if serde_json::to_vec(&columns).map_err(|_| STALE)?.len() > 4096 {
            return Err("The response exceeds the metadata byte limit.".into());
        }
        Ok((source, columns))
    }
    fn check(r: &mut Registry, session: &str, a: &Admission, source: &Source) -> Result<()> {
        r.check_activity(session, a.epoch)?;
        let (owner, client, grant) = r.admitted(session)?;
        if owner != a.owner
            || grant.id != a.grant.id
            || client
                .binding
                .as_ref()
                .is_some_and(|id| id != &source.target.session_id)
        {
            return Err(UNPAIRED.into());
        }
        r.clients.get_mut(&a.owner).ok_or(UNPAIRED)?.binding =
            Some(source.target.session_id.clone());
        Ok(())
    }
    fn admit(r: &Registry, session: &str) -> Result<Admission> {
        let (id, client, g) = r.admitted(session)?;
        Ok(Admission {
            owner: id.into(),
            grant: g.clone(),
            binding: client.binding.clone(),
            epoch: r.activity_epoch(session)?,
        })
    }
    fn failure(&self, session: &str, admission: &Admission, ticket: &str, why: &str) -> Denial {
        let timeout = why == "request_timeout";
        let _ = self.0.state::<McpClients>().access(|r, _| {
            r.end_call(
                session,
                ticket,
                if timeout {
                    "describe_object timed out"
                } else {
                    "describe_object withheld"
                },
                0,
            );
            if why == STALE
                && r.admitted(session)
                    .is_ok_and(|(id, _, g)| id == admission.owner && g.id == admission.grant.id)
            {
                r.finish(
                    &admission.owner,
                    "stale",
                    "Source or column identity changed",
                )?;
            }
            Ok(())
        });
        if timeout {
            Denial::new("request_timeout")
        } else {
            denied()
        }
    }
}

/// Links for sessions of assistants trusted through the loopback endpoint (ADR 0027):
/// each runs the bridge's handshake and session loop against this broker in process,
/// admitted through `opened_trusted` with the family the endpoint verified.
pub(crate) fn trusted_links<R: Runtime>(app: AppHandle<R>) -> crate::assistant_trust::Links {
    let host = Arc::new(Host(app));
    Arc::new(move |trusted: &datastratum_mcp_bridge::Trusted| {
        datastratum_mcp_bridge::Link::trusted(host.clone(), trusted.clone())
    })
}

#[async_trait::async_trait]
impl<R: Runtime> Broker for Host<R> {
    fn opened(&self, peer: &Peer) -> std::result::Result<Pairing, Denial> {
        let state = self.0.state::<McpClients>();
        state
            .access(|r, now| r.opened(&state.clock, now, peer))
            .map_err(|_| denied())
    }
    fn opened_trusted(
        &self,
        peer: &Peer,
        trusted: &datastratum_mcp_bridge::Trusted,
    ) -> std::result::Result<Pairing, Denial> {
        self.0
            .state::<McpClients>()
            .access(|r, _| r.opened_trusted(peer, trusted))
            .map_err(|_| denied())
    }
    fn check_session(&self, session: &str) -> std::result::Result<(), Denial> {
        self.0
            .state::<McpClients>()
            .access(|r, _| {
                if r.unpaired.contains_key(session)
                    || r.pairs.values().any(|p| p.session == session)
                    || r.sessions
                        .get(session)
                        .and_then(|id| r.clients.get(id))
                        .is_some_and(|c| {
                            c.view.connected
                                && matches!(c.view.status.as_str(), "paired" | "active")
                        })
                {
                    Ok(())
                } else {
                    Err(UNPAIRED.into())
                }
            })
            .map_err(|_| Denial::new("session_ended"))
    }
    fn request_pairing(&self, session: &str) -> std::result::Result<(), Denial> {
        let state = self.0.state::<McpClients>();
        match state.access(|r, now| r.request_pairing(&state.clock, now, session)) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(code)) => Err(Denial::new(code)),
            Err(_) => Err(denied()),
        }
    }
    fn pairing_signal(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        Some(self.0.state::<McpClients>().pairing.subscribe())
    }
    fn pairing_notice(&self, session: &str) -> Option<datastratum_mcp_bridge::Notice> {
        self.0
            .state::<McpClients>()
            .access(|r, _| Ok(r.pairing_notice(session)))
            .ok()
            .flatten()
    }
    fn closed(&self, session: &str) {
        let _ = self.0.state::<McpClients>().access(|r, _| r.close(session));
    }
    fn denied(&self, session: &str) {
        let _ = self.0.state::<McpClients>().access(|r, _| {
            let id = r.sessions.get(session).map(String::as_str).or_else(|| {
                r.pairs
                    .iter()
                    .find(|(_, p)| p.session == session)
                    .map(|(id, _)| id.as_str())
            });
            if let Some(id) = id {
                r.store.event(id, "Tool request denied", 0)?
            }
            Ok(())
        });
    }
    async fn assistant(
        &self,
        session: &str,
        request: datastratum_mcp_bridge::AssistantTool,
        send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> std::result::Result<(), Denial> {
        use datastratum_mcp_bridge::AssistantTool::*;
        if !request.valid() {
            return Err(denied());
        }
        self.require_active(session)?;
        if matches!(
            request,
            GetSessionContext { after: None, .. } | ListDatabases { after: None, .. }
        ) {
            durable::restore_session(&self.0, session).await;
            self.require_active(session)?;
        }
        match request {
            OpenTable(_)
            | OpenDiagram { .. }
            | OpenInEditor(_)
            | ProposeIndex { .. }
            | ProposeMigration(_)
            | ProposeDataChanges(_) => requests::dispatch(&self.0, session, request, send).await,
            _ => access::dispatch::dispatch(&self.0, session, request, send).await,
        }
    }
    async fn catalog(
        &self,
        session: &str,
        request: datastratum_mcp_bridge::CatalogTool,
        send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> std::result::Result<(), Denial> {
        self.require_active(session)?;
        access::dispatch::catalog(&self.0, session, request, send).await
    }
    async fn change(
        &self,
        session: &str,
        request: datastratum_mcp_bridge::ChangeTool,
        send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> std::result::Result<(), Denial> {
        if let datastratum_mcp_bridge::ChangeTool::Approval { approval } = &request
            && self
                .0
                .state::<McpClients>()
                .access(|r, _| r.send_request_status(session, approval, send))
                .map_err(|_| denied())?
        {
            return Ok(());
        }
        if !matches!(
            request,
            datastratum_mcp_bridge::ChangeTool::Approval { .. }
                | datastratum_mcp_bridge::ChangeTool::Job { .. }
        ) {
            self.require_active(session)?;
        }
        changes::invoke(&self.0, session, request, send)
            .await
            .map_err(|_| denied())
    }
    async fn query(
        &self,
        session: &str,
        request: datastratum_mcp_bridge::QueryTool,
        send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> std::result::Result<(), Denial> {
        self.require_active(session)?;
        queries::invoke(&self.0, session, request, send)
            .await
            .map_err(|_| denied())
    }
    fn query_flushed(
        &self,
        session: &str,
        grant: &str,
        editor: bool,
    ) -> std::result::Result<(), Denial> {
        self.0
            .state::<McpClients>()
            .access(|r, _| r.query_flushed(session, grant, editor))
            .map_err(|_| denied())
    }
    async fn row(
        &self,
        session: &str,
        request: datastratum_mcp_bridge::RowTool,
        send: &mut (dyn for<'json> FnMut(&'json str) -> bool + Send),
    ) -> std::result::Result<(), Denial> {
        self.require_active(session)?;
        rows::invoke(&self.0, session, request, send)
            .await
            .map_err(|_| denied())
    }
    async fn sql(
        &self,
        session: &str,
        request: datastratum_mcp_bridge::SqlTool,
    ) -> std::result::Result<String, Denial> {
        self.require_active(session)?;
        use datastratum_mcp_bridge::SqlTool;
        if matches!(
            request,
            SqlTool::Discover | SqlTool::DiscoverPage { after: None, .. }
        ) {
            durable::restore_session(&self.0, session).await;
            self.require_active(session)?;
        }
        let discovery = matches!(request, SqlTool::Discover | SqlTool::DiscoverPage { .. });
        sql::invoke(&self.0, session, request)
            .await
            .map_err(|error| {
                if discovery {
                    access::dispatch::pages::sql_error(&error)
                } else {
                    denied()
                }
            })
    }
    fn sql_flushed(&self, session: &str, result: &str) -> std::result::Result<(), Denial> {
        sql::flushed(&self.0.state::<McpClients>(), session, result).map_err(|_| denied())
    }
    fn row_flushed(&self, session: &str, grant: &str) -> std::result::Result<(), Denial> {
        self.0
            .state::<McpClients>()
            .access(|r, _| r.row_flushed(session, grant))
            .map_err(|_| denied())
    }
    async fn comparison(
        &self,
        session: &str,
        request: datastratum_mcp_bridge::ComparisonTool,
        send: &mut (dyn for<'json> FnMut(&'json str) -> bool + Send),
    ) -> std::result::Result<(), Denial> {
        self.require_active(session)?;
        comparison::dispatch::invoke(&self.0, session, request, send)
            .await
            .map_err(|_| denied())
    }
    async fn describe(
        &self,
        session: &str,
        request: Describe,
    ) -> std::result::Result<Pending, Denial> {
        let started = Instant::now();
        let state = self.0.state::<McpClients>();
        let (admission, ticket) = state
            .access(|r, _| {
                let a = match Self::admit(r, session) {
                    Ok(a) => a,
                    Err(e) => {
                        let id = r.sessions.get(session).map(String::as_str).or_else(|| {
                            r.pairs
                                .iter()
                                .find(|(_, p)| p.session == session)
                                .map(|(id, _)| id.as_str())
                        });
                        if let Some(id) = id {
                            r.store.event(id, "Ungranted metadata request denied", 0)?;
                        }
                        return Err(e);
                    }
                };
                let audit = Audit::describe(&a.owner, &a.grant);
                if r.held.contains_key(session)
                    || !matches_object(&a.grant.view, &request.object)
                    || !(1..=3).contains(&request.columns.len())
                    || request.columns.iter().enumerate().any(|(i, n)| {
                        !a.grant.view.columns.contains(n) || request.columns[..i].contains(n)
                    })
                {
                    r.store.scoped(&audit, "describe_object denied", 0)?;
                    return Err(UNPAIRED.into());
                }
                r.store.scoped(&audit, "describe_object admitted", 0)?;
                let ticket = audit.operation.clone().ok_or(UNPAIRED)?;
                r.held.insert(
                    session.into(),
                    Held {
                        audit,
                        ready: false,
                        names: request.columns.clone(),
                        started,
                    },
                );
                Ok((a, ticket))
            })
            .map_err(|_| denied())?;
        let (source, columns) =
            timeout(TOOL_LIMIT, self.read(session, &admission, &request.columns))
                .await
                .map_err(|_| self.failure(session, &admission, &ticket, "request_timeout"))?
                .map_err(|why| self.failure(session, &admission, &ticket, &why))?;
        state
            .access(|r, _| {
                Self::check(r, session, &admission, &source)?;
                let held = r
                    .held
                    .get_mut(session)
                    .filter(|h| h.audit.operation.as_deref() == Some(&ticket))
                    .ok_or(UNPAIRED)?;
                held.ready = true;
                Ok(())
            })
            .map_err(|why| self.failure(session, &admission, &ticket, &why))?;
        Ok(Pending { ticket, columns })
    }
    async fn deliver(
        &self,
        session: &str,
        pending: Pending,
        send: &mut (dyn for<'col> FnMut(&'col [Column]) -> bool + Send),
    ) -> std::result::Result<(), Denial> {
        let state = self.0.state::<McpClients>();
        let (admission, held) = state
            .access(|r, _| {
                let a = Self::admit(r, session)?;
                let held = r
                    .held
                    .get_mut(session)
                    .filter(|h| {
                        h.ready
                            && h.audit.operation.as_deref() == Some(&pending.ticket)
                            && h.audit.grant == a.grant.id
                    })
                    .ok_or(UNPAIRED)?;
                held.ready = false;
                Ok((a, held.clone()))
            })
            .map_err(|_| denied())?;
        let until = held.started + TOOL_LIMIT;
        let outcome = timeout_at(until.into(), async {
            // Read again after transport backpressure or a delayed delivery. Only a
            // newly verified projection may reach the socket.
            let (source, columns) = self.read(session, &admission, &held.names).await?;
            let workbench = self
                .0
                .state::<crate::workspaces::Workspaces>()
                .for_session(&source.target.session_id)
                .await;
            let profiles = self.0.state::<Profiles>();
            source
                .with_authority(&workbench, &profiles, || {
                    state.access(|r, _| {
                        Self::check(r, session, &admission, &source)?;
                        // Revoke and close acquire the same native lock. The socket callback
                        // attempts one bounded nonblocking write while this authority is held.
                        r.store.scoped(
                            &held.audit,
                            "describe_object authorized for dispatch",
                            columns.len(),
                        )?;
                        if Instant::now() >= until
                            || state
                                .clock
                                .remaining(&admission.grant.deadline, state.clock.now()?)
                                == 0
                        {
                            return Err(UNPAIRED.into());
                        }
                        if !send(&columns) {
                            r.end_call(
                                session,
                                &pending.ticket,
                                "describe_object delivery uncertain",
                                0,
                            );
                            return Err("Delivery failed.".into());
                        }
                        // Handoff has happened. A receipt write failure cannot undo it.
                        r.end_call(
                            session,
                            &pending.ticket,
                            "describe_object delivered",
                            columns.len(),
                        );
                        Ok(())
                    })
                })
                .await
        })
        .await
        .map_err(|_| self.failure(session, &admission, &pending.ticket, "request_timeout"))?;
        outcome.map_err(|why| self.failure(session, &admission, &pending.ticket, &why))
    }
}

#[cfg(all(test, feature = "fixtures"))]
pub(crate) async fn hold_metadata<R: Runtime>(
    app: &AppHandle<R>,
    client_id: &str,
    object: &str,
    columns: &[&str],
) -> impl std::future::Future<Output = bool> + use<R> {
    let host = Host(app.clone());
    let session = app
        .state::<McpClients>()
        .access(|r, _| {
            r.sessions
                .iter()
                .find(|(_, id)| id.as_str() == client_id)
                .map(|(s, _)| s.clone())
                .ok_or_else(|| UNPAIRED.into())
        })
        .unwrap();
    let held = host
        .describe(
            &session,
            Describe {
                object: object.into(),
                columns: columns.iter().map(|n| n.to_string()).collect(),
            },
        )
        .await
        .ok()
        .expect("admitted native metadata read");
    async move {
        let mut sent = false;
        let outcome = host
            .deliver(&session, held, &mut |_| {
                sent = true;
                true
            })
            .await;
        assert_eq!(sent, outcome.is_ok());
        sent
    }
}
