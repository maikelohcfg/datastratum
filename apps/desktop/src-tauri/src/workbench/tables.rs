use super::{
    Workbench,
    editors::{EditorSource, OpeningTab},
};
use crate::profile_network::LiveDatabase;
use datastratum_activity::Actor;
use datastratum_application::table::{TableDataError, TableOwner, TableTab};
use datastratum_core::{TableDataInfo, TableNavigation, TableQuery, TableVerification};
use datastratum_postgres::table::{ForeignTarget, Table};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
};
use tokio::{
    sync::{Mutex as AsyncMutex, OwnedSemaphorePermit},
    task::JoinSet,
};
use uuid::Uuid;

struct OpenTable {
    service: Arc<TableTab>,
    _slot: OwnedSemaphorePermit,
}

/// A native export job retains its authorized target and original metadata
/// independently of the interactive tab and its connection slot.
#[derive(Clone)]
pub(crate) struct TableExportSource {
    pub table: Table,
    pub connection: Uuid,
    pub revision: u32,
    source: EditorSource,
}

impl TableExportSource {
    pub(crate) fn saved_profiles(&self) -> Option<&crate::profiles::Profiles> {
        match &self.source {
            EditorSource::Saved(profiles, ..) => Some(profiles),
            EditorSource::Launcher(_) => None,
        }
    }

    pub async fn check_revision(&self) -> Result<(), String> {
        if let Some(check) = self.source.revision_guard() {
            check().await?;
        }
        Ok(())
    }

    pub async fn connect(&self) -> Result<LiveDatabase, String> {
        self.check_revision().await?;
        let connection = self.source.open().await?;
        self.check_revision().await?;
        Ok(connection)
    }
}

type Key = (Uuid, Uuid);
// Live admissions remain addressable. Terminal receipts retain only request
// identity, input metadata and close status, never a result row or FK value.
const RECENT_REQUESTS: usize = 256;

#[derive(Clone, PartialEq, Eq)]
enum Request {
    Open {
        schema: String,
        name: String,
    },
    Follow {
        source: Uuid,
        row: Uuid,
        foreign_key: u32,
        limit: u16,
    },
}

struct Registered {
    tab: Arc<OpenTable>,
    request: Uuid,
    input: Request,
    related: Option<TableQuery>,
    closing: bool,
    // An unpublished destination whose related-query validation failed may
    // be retried after its native close and audit have both been confirmed.
    retry_after_close: bool,
}

enum Admission {
    Open(TableDataInfo),
    Follow(Option<TableNavigation>),
}

impl Registered {
    fn reply(&self) -> Admission {
        let info = self.tab.service.info();
        match &self.related {
            Some(query) => Admission::Follow(Some(TableNavigation {
                table: info,
                query: query.clone(),
            })),
            None => Admission::Open(info),
        }
    }
}

enum Terminal {
    Closed {
        tab: Option<Uuid>,
        notice: Option<String>,
    },
    NoReference(Request),
    Retryable(Request),
}

#[derive(Default)]
struct Registry {
    tabs: HashMap<Key, Registered>,
    recent: VecDeque<(Key, Terminal)>,
    // Admission is serialized. Disconnect can invalidate an in-flight open
    // without waiting for network I/O or acquiring the admission gate.
    pending: Option<Key>,
}

const MISMATCH: &str = "This request ID already belongs to a different table operation.";
const CLOSED: &str = "This Data tab request was released. Start a new request to open it again.";

impl Registry {
    fn remember(&mut self, key: Key, outcome: Terminal) {
        self.recent.retain(|(k, _)| *k != key);
        if self.recent.len() >= RECENT_REQUESTS {
            self.recent.pop_front();
        }
        self.recent.push_back((key, outcome));
    }

    fn tab_for(&self, (catalog, request): Key) -> Option<Uuid> {
        self.tabs
            .iter()
            .find(|((owner, _), item)| *owner == catalog && item.request == request)
            .map(|((_, tab), _)| *tab)
    }

    fn terminal(&self, key: Key) -> Option<&Terminal> {
        self.recent
            .iter()
            .rev()
            .find(|(k, _)| *k == key)
            .map(|(_, outcome)| outcome)
    }

    fn replay(&self, key: Key, input: &Request) -> Result<Option<Admission>, String> {
        if let Some(tab) = self.tab_for(key) {
            let item = &self.tabs[&(key.0, tab)];
            if item.input != *input {
                return Err(MISMATCH.into());
            }
            if item.closing {
                return Err(CLOSED.into());
            }
            return Ok(Some(item.reply()));
        }
        match self.terminal(key) {
            None => Ok(None),
            Some(Terminal::Closed { .. }) => Err(CLOSED.into()),
            Some(Terminal::NoReference(original)) if original == input => {
                Ok(Some(Admission::Follow(None)))
            }
            Some(Terminal::Retryable(original)) if original == input => Ok(None),
            Some(_) => Err(MISMATCH.into()),
        }
    }

    fn begin_close(&mut self, key: Key) -> Option<Arc<OpenTable>> {
        let entry = self.tabs.get_mut(&key)?;
        entry.closing = true;
        entry.retry_after_close = false;
        entry.related = None;
        entry.tab.service.request_close();
        Some(entry.tab.clone())
    }

    fn released(&mut self, (catalog, id): Key, notice: Option<String>) {
        if let Some(entry) = self.tabs.remove(&(catalog, id)) {
            let outcome = if entry.retry_after_close && notice.is_none() {
                Terminal::Retryable(entry.input)
            } else {
                Terminal::Closed {
                    tab: Some(id),
                    notice,
                }
            };
            self.remember((catalog, entry.request), outcome);
            for ((owner, _), outcome) in &mut self.recent {
                if *owner == catalog
                    && matches!(outcome,Terminal::NoReference(Request::Follow{source,..}) if *source==id)
                {
                    *outcome = Terminal::Closed {
                        tab: None,
                        notice: None,
                    };
                }
            }
        }
    }

    fn settle_close(
        &mut self,
        key: Key,
        result: Result<(), TableDataError>,
    ) -> Result<Option<String>, TableDataError> {
        let notice = match result {
            Ok(()) => None,
            Err(TableDataError::Disconnect) => Some(TableDataError::Disconnect.to_string()),
            Err(error) => return Err(error),
        };
        self.released(key, notice.clone());
        Ok(notice)
    }

    fn publish(
        &mut self,
        (catalog, request): Key,
        input: Request,
        tab: Arc<OpenTable>,
        related: Result<Option<TableQuery>, String>,
    ) -> Result<(), String> {
        let valid = self.pending.take() == Some((catalog, request))
            && match &input {
                Request::Follow { source, .. } => self
                    .tabs
                    .get(&(catalog, *source))
                    .is_some_and(|entry| !entry.closing),
                Request::Open { .. } => true,
            };
        let result = if valid { related } else { Err(CLOSED.into()) };
        let (related, failure) = match result {
            Ok(query) => (query, None),
            Err(reason) => (None, Some(reason)),
        };
        // A closing entry retains the session for a later journal-cleanup retry.
        self.tabs.insert(
            (catalog, tab.service.id()),
            Registered {
                tab,
                request,
                input,
                related,
                closing: failure.is_some(),
                retry_after_close: valid && failure.is_some(),
            },
        );
        failure.map_or(Ok(()), Err)
    }

    fn prior_close(&self, (catalog, id): Key) -> Option<Option<String>> {
        self.recent
            .iter()
            .rev()
            .find_map(|((owner, _), outcome)| match outcome {
                Terminal::Closed {
                    tab: Some(tab),
                    notice,
                } if *owner == catalog && *tab == id => Some(notice.clone()),
                _ => None,
            })
    }
}

#[derive(Clone, Default)]
pub(super) struct TableHandles {
    registry: Arc<Mutex<Registry>>,
    admitting: Arc<AsyncMutex<()>>,
}

impl TableHandles {
    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock().expect("table handles")
    }

    async fn open_registered(
        &self,
        key: Key,
        opening: OpeningTab,
        input: Request,
        target: Option<ForeignTarget>,
    ) -> Result<(), String> {
        if self.registry().pending != Some(key) {
            return Err(CLOSED.into());
        }
        let (schema, name) = match (&input, &target) {
            (Request::Open { schema, name }, None) => (schema.as_str(), name.as_str()),
            (Request::Follow { .. }, Some(target)) => {
                (target.schema.as_str(), target.name.as_str())
            }
            _ => return Err(MISMATCH.into()),
        };
        let tab = match connect_table(opening, schema, name).await {
            Ok(tab) => tab,
            Err(reason) => {
                let mut registry = self.registry();
                if registry.pending.take() != Some(key) {
                    registry.remember(
                        key,
                        Terminal::Closed {
                            tab: None,
                            notice: None,
                        },
                    );
                    return Err(CLOSED.into());
                }
                registry.remember(key, Terminal::Retryable(input));
                return Err(reason);
            }
        };
        let query = match (&input, target) {
            (Request::Follow { limit, .. }, Some(target)) => tab
                .service
                .related_query(&target, *limit)
                .map(Some)
                .map_err(|e| e.to_string()),
            _ => Ok(None),
        };
        let result = self.registry().publish(key, input, tab.clone(), query);
        if result.is_err() {
            tab.service.request_close();
            let close = tab.service.close().await;
            let _ = self
                .registry()
                .settle_close((key.0, tab.service.id()), close);
        }
        result
    }

    /// Tell every Data tab's running request to stop, as closing it does, without closing
    /// the tab or waiting. Takes no async lock.
    pub(super) fn stop_all(&self) {
        for entry in self.registry().tabs.values() {
            entry.tab.service.request_close();
        }
    }

    /// Close every Data tab (of one catalog session, or all). The tabs are marked closing
    /// and their running requests are told to stop before this returns, without a runtime;
    /// the returned future waits for each tab to finish closing.
    pub(super) fn close_all(
        &self,
        catalog: Option<Uuid>,
    ) -> impl Future<Output = Result<(), String>> + Send + use<> {
        let closing: Vec<_> = {
            let mut registry = self.registry();
            if registry
                .pending
                .is_some_and(|(owner, _)| catalog.is_none_or(|id| id == owner))
            {
                registry.pending = None;
            }
            let keys: Vec<_> = registry
                .tabs
                .keys()
                .copied()
                .filter(|(owner, _)| catalog.is_none_or(|id| id == *owner))
                .collect();
            keys.into_iter()
                .filter_map(|key| Some((key, registry.begin_close(key)?)))
                .collect()
        };
        let tables = self.clone();
        async move {
            let mut running = JoinSet::new();
            for (key, tab) in closing {
                running.spawn(async move { (key, tab.service.close().await) });
            }
            let mut failed = 0;
            while let Some(result) = running.join_next().await {
                let clean = match result {
                    Ok((key, result)) => {
                        matches!(tables.registry().settle_close(key, result), Ok(None))
                    }
                    Err(_) => false,
                };
                failed += usize::from(!clean);
            }
            if failed != 0 {
                return Err(format!(
                    "Could not confirm shutdown and activity recording for {failed} Data tab(s)."
                ));
            }
            Ok(())
        }
    }
}

async fn connect_table(
    opening: OpeningTab,
    schema: &str,
    name: &str,
) -> Result<Arc<OpenTable>, String> {
    let OpeningTab {
        source,
        connection,
        revision,
        activity,
        slot,
        ..
    } = opening;
    let live = source.open().await?;
    let owner = TableOwner {
        connection,
        revision,
        activity,
        actor: Actor::Desktop,
        guard: source.revision_guard(),
    };
    let service = TableTab::open(live.session, owner, schema, name)
        .await
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(OpenTable {
        service,
        _slot: slot,
    }))
}

impl Workbench {
    pub async fn capture_table_export(
        &self,
        catalog: Uuid,
        id: Uuid,
    ) -> Result<TableExportSource, String> {
        let tab = self.table(catalog, id).await?;
        let table = tab.export_source().await.map_err(|e| e.to_string())?;
        let mut state = self.state.lock().await;
        let source = self
            .current_editors(&mut state, catalog)
            .await?
            .source
            .clone();
        let registry = self.tables.registry();
        if registry
            .tabs
            .get(&(catalog, id))
            .is_none_or(|entry| entry.closing || !Arc::ptr_eq(&entry.tab.service, &tab))
        {
            return Err(CLOSED.into());
        }
        let (connection, revision) = tab.export_connection();
        Ok(TableExportSource {
            table,
            connection,
            revision,
            source,
        })
    }

    pub fn attached_table(&self, catalog: Uuid, id: Uuid) -> Result<Arc<TableTab>, String> {
        self.tables
            .registry()
            .tabs
            .get(&(catalog, id))
            .map(|item| item.tab.service.clone())
            .ok_or_else(|| "This Data tab is closed.".into())
    }

    pub async fn table(&self, catalog: Uuid, id: Uuid) -> Result<Arc<TableTab>, String> {
        let mut state = self.state.lock().await;
        self.current_editors(&mut state, catalog).await?;
        self.attached_table(catalog, id)
    }

    pub async fn open_table(
        &self,
        catalog: Uuid,
        request: Uuid,
        schema: &str,
        name: &str,
    ) -> Result<TableDataInfo, String> {
        if [schema, name]
            .iter()
            .any(|s| s.is_empty() || s.len() > 63 || s.contains('\0'))
        {
            return Err("Invalid PostgreSQL relation name.".into());
        }
        match self
            .admit(
                catalog,
                request,
                Request::Open {
                    schema: schema.into(),
                    name: name.into(),
                },
            )
            .await?
        {
            Admission::Open(info) => Ok(info),
            Admission::Follow(_) => Err(MISMATCH.into()),
        }
    }

    pub async fn follow(
        &self,
        catalog: Uuid,
        request: Uuid,
        id: Uuid,
        row: Uuid,
        fk: u32,
        limit: u16,
    ) -> Result<Option<TableNavigation>, String> {
        if !(1..=1000).contains(&limit) {
            return Err("Invalid foreign-key page size.".into());
        }
        match self
            .admit(
                catalog,
                request,
                Request::Follow {
                    source: id,
                    row,
                    foreign_key: fk,
                    limit,
                },
            )
            .await?
        {
            Admission::Follow(nav) => Ok(nav),
            Admission::Open(_) => Err(MISMATCH.into()),
        }
    }

    async fn admit(
        &self,
        catalog: Uuid,
        request: Uuid,
        input: Request,
    ) -> Result<Admission, String> {
        let key = (catalog, request);
        let gate = self.tables.admitting.clone().lock_owned().await;
        {
            let mut state = self.state.lock().await;
            self.current_editors(&mut state, catalog).await?;
            if let Some(reply) = self.tables.registry().replay(key, &input)? {
                return Ok(reply);
            }
        }
        let fail = |reason: String| {
            self.tables
                .registry()
                .remember(key, Terminal::Retryable(input.clone()));
            reason
        };
        let target = if let Request::Follow {
            source,
            row,
            foreign_key,
            ..
        } = &input
        {
            let tab = self.attached_table(catalog, *source).map_err(&fail)?;
            let (row, fk) = (*row, *foreign_key);
            // Dropping an IPC waiter must not interrupt its source table's
            // read transaction and retire a still-open source session.
            match tokio::spawn(async move { tab.foreign_target(row, fk).await })
                .await
                .map_err(|_| fail("The foreign-key lookup worker stopped.".into()))?
                .map_err(|e| fail(e.to_string()))?
            {
                Some(target) => Some(target),
                None => {
                    let mut state = self.state.lock().await;
                    self.current_editors(&mut state, catalog).await?;
                    let mut registry = self.tables.registry();
                    if registry
                        .tabs
                        .get(&(catalog, *source))
                        .is_none_or(|entry| entry.closing)
                    {
                        return Err(CLOSED.into());
                    }
                    registry.remember(key, Terminal::NoReference(input));
                    return Ok(Admission::Follow(None));
                }
            }
        } else {
            None
        };
        let opening = self.reserve_tab(catalog).await.map_err(&fail)?;
        {
            // Install the pending marker atomically with the final catalog check.
            // close_all can fence this publication even while connect() runs.
            let mut state = self.state.lock().await;
            self.current_editors(&mut state, catalog).await?;
            self.tables.registry().pending = Some(key);
        }
        let tables = self.tables.clone();
        let delivered_input = input.clone();
        // Keep ownership of the admission gate, tunnel and slot even when
        // the renderer loses its IPC response or drops this awaiting future.
        tokio::spawn(async move {
            let _gate = gate;
            tables.open_registered(key, opening, input, target).await
        })
        .await
        .map_err(|_| "The table-opening worker stopped.".to_string())??;
        let mut state = self.state.lock().await;
        self.current_editors(&mut state, catalog).await?;
        // A release may have completed between worker publication and delivery.
        self.tables
            .registry()
            .replay(key, &delivered_input)?
            .ok_or_else(|| CLOSED.into())
    }

    pub async fn verify_table(
        &self,
        catalog: Uuid,
        id: Uuid,
        review: Uuid,
    ) -> Result<TableVerification, String> {
        let source = self.table(catalog, id).await?;
        let info = source.info();
        let fresh =
            connect_table(self.reserve_tab(catalog).await?, &info.schema, &info.name).await?;
        // This worker also owns the tunnel and slot until the verification session has closed.
        let proof = tokio::spawn(async move {
            let result = source
                .verify(review, &fresh.service)
                .await
                .map_err(|e| e.to_string());
            let closed = fresh.service.close().await.map_err(|e| e.to_string());
            let proof = result?;
            closed?;
            Ok::<_, String>(proof)
        })
        .await
        .map_err(|_| "The table verification worker stopped.")??;
        // Do not return row data to a connection that changed while the fresh read was running.
        self.table(catalog, id).await?;
        Ok(proof)
    }

    pub async fn close_table(&self, catalog: Uuid, id: Uuid) -> Result<Option<String>, String> {
        let key = (catalog, id);
        let tab = {
            let mut registry = self.tables.registry();
            let Some(tab) = registry.begin_close(key) else {
                const EXPIRED: &str = "This Data tab was already released. Its original close acknowledgement is unavailable.";
                return Ok(registry
                    .prior_close(key)
                    .unwrap_or_else(|| Some(EXPIRED.into())));
            };
            tab
        };
        let tables = self.tables.clone();
        tokio::spawn(async move {
            let result = tab.service.close().await;
            tables.registry().settle_close(key, result).map_err(|error| {
                format!("{error} Close this Data tab again to retry finalizing its activity journal.")
            })
        })
        .await
        .map_err(|_| "The Data tab close worker stopped.".to_string())?
    }

    pub async fn close_table_request(
        &self,
        catalog: Uuid,
        request: Uuid,
    ) -> Result<Option<String>, String> {
        let _gate = self.tables.admitting.lock().await;
        let key = (catalog, request);
        let tab = {
            let mut r = self.tables.registry();
            if let Some(Terminal::Closed { notice, .. }) = r.terminal(key) {
                return Ok(notice.clone());
            }
            let tab = r.tab_for(key);
            if tab.is_none() && r.terminal(key).is_some() {
                r.remember(
                    key,
                    Terminal::Closed {
                        tab: None,
                        notice: None,
                    },
                );
                return Ok(None);
            }
            tab
        };
        if let Some(id) = tab {
            return self.close_table(catalog, id).await;
        }
        // An early release fences a delayed IPC invocation for this catalog.
        let mut state = self.state.lock().await;
        if self.current_editors(&mut state, catalog).await.is_ok() {
            self.tables.registry().remember(
                key,
                Terminal::Closed {
                    tab: None,
                    notice: None,
                },
            );
        }
        Ok(None)
    }
}
