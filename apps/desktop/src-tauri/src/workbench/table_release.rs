//! The MySQL and SQLite Data tabs of a window whose page was replaced (a reload, or the
//! reload after its web content crashed). The new page cannot address them, and their
//! reads and counts have no deadline, so nobody could stop them.
//!
//! The tabs are listed here as well as in the session, so the page-load handler reaches
//! them without the workbench state lock, which a running command can hold.
use super::{State, Workbench};
use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, Weak},
};
use uuid::Uuid;

/// Records a closed tab in its session, under the state lock.
pub(super) type Settle = Box<dyn FnOnce(&mut State) + Send>;
pub(super) type Closing = Pin<Box<dyn Future<Output = Settle> + Send>>;

/// A Data tab the page-load release can close.
pub(super) trait Release: Send + Sync {
    /// Retire the tab and tell its running read or count to stop, before this returns.
    /// The future closes the tab once its request has ended.
    fn release(self: Arc<Self>, id: Uuid) -> Closing;
}

#[derive(Default)]
pub(super) struct Releases(Mutex<Registry>);

#[derive(Default)]
struct Registry {
    /// How many times this workspace's page was replaced.
    page: u64,
    tabs: HashMap<Uuid, Weak<dyn Release>>,
}

impl Releases {
    fn registry(&self) -> MutexGuard<'_, Registry> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The page that is current now. An open reads it when it starts.
    pub(super) fn page(&self) -> u64 {
        self.registry().page
    }

    /// List a tab an open made. Refused when the page that started the open was replaced
    /// meanwhile: the opener must close the tab, since no page can address it.
    pub(super) fn list(&self, page: u64, id: Uuid, tab: Weak<dyn Release>) -> bool {
        let mut registry = self.registry();
        if registry.page != page {
            return false;
        }
        registry.tabs.retain(|_, listed| listed.strong_count() != 0);
        registry.tabs.insert(id, tab);
        true
    }
}

impl Workbench {
    /// Close this workspace's MySQL and SQLite Data tabs; see
    /// `Workspaces::release_window_tables`. Each tab is retired and its running read or
    /// count told to stop before this returns. A save in flight finds the tab retired and
    /// rolls back before COMMIT, as when the person closes the tab during a save; one past
    /// COMMIT finishes and is recorded in the activity log. An open in flight is closed when
    /// it finishes. The future closes the tabs; the connection stays for the new page.
    pub(crate) fn release_engine_tables(&self) -> impl Future<Output = ()> + Send + use<> {
        let listed = {
            let mut registry = self.releases.registry();
            registry.page += 1;
            std::mem::take(&mut registry.tabs)
        };
        let closing: Vec<Closing> = listed
            .into_iter()
            .filter_map(|(id, tab)| Some(tab.upgrade()?.release(id)))
            .collect();
        let state = self.state.clone();
        async move {
            if closing.is_empty() {
                return;
            }
            let mut running = tokio::task::JoinSet::new();
            for close in closing {
                running.spawn(close);
            }
            let mut settled = Vec::new();
            while let Some(done) = running.join_next().await {
                settled.extend(done.ok());
            }
            let mut state = state.lock().await;
            for settle in settled {
                settle(&mut state);
            }
        }
    }
}
