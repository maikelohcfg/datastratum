//! The SQL editors a page opened, released when that page is replaced.
//!
//! A page that is replaced (a reload, or the reload after its web content
//! process ended) loses the editor ids it held: no host command lists them, so
//! nobody could cancel their statements or end their transactions. The MySQL,
//! SQLite and DuckDB editors of a workspace live in its state, which may be
//! locked across network I/O, so each one is also registered here when it
//! opens. PostgreSQL editors are reached through their own handle registry.
//! Both are plain mutexes: the page-load handler sends every stop at call time,
//! and any network cancel runs in the returned future.
//!
//! An open reads the page counter when it starts and lists its editor only while
//! that page is still current. An open the release overtook, one whose page was
//! replaced while it connected, closes its editor instead: no page can address it.
use crate::query_export::ExportingEditors;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak, atomic::AtomicUsize};
use uuid::Uuid;

pub(super) type Closing = Pin<Box<dyn Future<Output = ()> + Send>>;

/// An editor a page can lose. Its close is the close the person's own Close
/// takes: the running statement is stopped and the session ends, which rolls
/// back an open transaction.
pub(super) trait PageEditor: Send + Sync {
    /// Signal the close's stop now, through a flag or channel the running
    /// statement observes: no lock held across I/O, no network.
    fn begin_close(&self);
    /// The rest of the close, network cancels included.
    fn close_rest(self: Arc<Self>) -> Closing;
    /// Refuse new runs and new exports from now on, but let the running export
    /// finish: the release keeps an exporting editor for its export, and closes it
    /// once that export ends. PostgreSQL needs nothing here: the release has already
    /// taken its editor out of the handle registry that every command looks up.
    fn stop_new_runs(&self) {}
}

/// An editor's id and a handle that does not keep the editor open.
type Registered = (Uuid, Weak<dyn PageEditor>);

/// The error of an open whose page was replaced before its editor was listed.
pub(crate) const PAGE_REPLACED: &str =
    "The window was reloaded while this SQL tab was opening, so its session was closed.";

#[derive(Default)]
struct Registry {
    /// How many times this workspace's page was replaced.
    page: u64,
    editors: Vec<Registered>,
    /// Per saved profile, the MySQL and MariaDB statements still running on the
    /// server after their SQL tab closed. It outlives the profile's session, so a
    /// reconnect counts them against its tabs too.
    mysql_orphans: HashMap<Uuid, Arc<AtomicUsize>>,
    #[cfg(test)]
    gate: Option<OpenGate>,
    #[cfg(test)]
    close_gate: Option<CloseGate>,
    #[cfg(test)]
    overtaken: OvertakenClose,
}

/// How an open that its page's reload overtook closes its tab. Only tests choose
/// another way than `Released`, as negative controls.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) enum OvertakenClose {
    /// The workspace state lock is released first, and the tab keeps its place among
    /// the eight until its close ends.
    #[default]
    Released,
    /// As before: the tab closes while the open holds the workspace state lock.
    UnderLock,
    /// The lock is released, but the closing tab is not counted.
    Uncounted,
}

/// Tells a test whether the overtaken tab's session has closed.
#[cfg(test)]
pub(crate) type ClosedProbe = Box<dyn Fn() -> bool + Send>;

#[cfg(test)]
type CloseGate = (
    tokio::sync::oneshot::Sender<(Uuid, ClosedProbe)>,
    tokio::sync::oneshot::Receiver<()>,
);

#[cfg(test)]
type OpenGate = (
    tokio::sync::oneshot::Sender<Uuid>,
    tokio::sync::oneshot::Receiver<()>,
);

#[derive(Clone, Default)]
pub(super) struct PageEditors(Arc<Mutex<Registry>>);

impl PageEditors {
    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The count of `profile`'s MySQL or MariaDB statements whose SQL tab closed while
    /// they ran on. Each one adds itself when its close gives up waiting, and leaves
    /// when its session is released or its tab is dropped.
    pub(super) fn mysql_orphans(&self, profile: Uuid) -> Arc<AtomicUsize> {
        Arc::clone(self.registry().mysql_orphans.entry(profile).or_default())
    }

    /// The page that is current now. An open reads it before anything else.
    pub(super) fn page(&self) -> u64 {
        self.registry().page
    }

    /// List an editor an open made. Refused when the page that started the open was
    /// replaced meanwhile: the opener must then close the editor.
    pub(super) fn register(&self, page: u64, id: Uuid, editor: Weak<dyn PageEditor>) -> bool {
        let mut registry = self.registry();
        if registry.page != page {
            return false;
        }
        registry.editors.retain(|(_, e)| e.strong_count() > 0);
        registry.editors.push((id, editor));
        true
    }

    /// Run `list`, which lists an editor elsewhere, only while `page` is current, under
    /// the same lock the release takes.
    pub(super) fn admit(&self, page: u64, list: impl FnOnce()) -> bool {
        let registry = self.registry();
        if registry.page != page {
            return false;
        }
        list();
        true
    }

    /// Start a new page and take the listed editors, with those `elsewhere` takes under
    /// the same lock.
    pub(super) fn take(
        &self,
        elsewhere: impl FnOnce() -> Vec<(Uuid, Arc<dyn PageEditor>)>,
    ) -> Vec<(Uuid, Arc<dyn PageEditor>)> {
        let mut registry = self.registry();
        registry.page += 1;
        let mut taken: Vec<(Uuid, Arc<dyn PageEditor>)> = registry
            .editors
            .drain(..)
            .filter_map(|(id, e)| Some((id, e.upgrade()?)))
            .collect();
        taken.extend(elsewhere());
        taken
    }

    /// Called by an open between its native open and its listing. Tests hold it there.
    pub(super) async fn opened(&self, id: Uuid) {
        #[cfg(test)]
        {
            let gate = self.registry().gate.take();
            if let Some((observed, resume)) = gate {
                let _ = observed.send(id);
                let _ = resume.await;
            }
        }
        #[cfg(not(test))]
        let _ = id;
    }

    /// Called by an open that its page's reload overtook, with the workspace state
    /// lock already released, just before it closes its tab. Tests hold it there, and
    /// keep `closed` to ask whether the tab's close has ended; elsewhere it is dropped
    /// at once.
    pub(super) async fn closing(&self, id: Uuid, closed: impl Fn() -> bool + Send + 'static) {
        #[cfg(test)]
        {
            let gate = self.registry().close_gate.take();
            if let Some((observed, resume)) = gate {
                let _ = observed.send((id, Box::new(closed)));
                let _ = resume.await;
            }
        }
        #[cfg(not(test))]
        let _ = (id, closed);
    }

    /// How an overtaken open closes its tab: always `Released` outside tests, where a
    /// negative control applies to the next overtaken open only.
    pub(super) fn overtaken_close(&self) -> OvertakenClose {
        #[cfg(test)]
        return std::mem::take(&mut self.registry().overtaken);
        #[cfg(not(test))]
        OvertakenClose::Released
    }

    /// Hold the next overtaken open just before it closes its tab, until the returned
    /// sender is used or dropped. The receiver gets the editor's id.
    #[cfg(test)]
    pub(super) fn pause_next_close(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<(Uuid, ClosedProbe)>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (observed, seen) = tokio::sync::oneshot::channel();
        let (resume, resumed) = tokio::sync::oneshot::channel();
        self.registry().close_gate = Some((observed, resumed));
        (seen, resume)
    }

    /// Hold the next open after its native open, until the returned sender is used or
    /// dropped. The receiver gets the editor's id.
    #[cfg(test)]
    pub(super) fn pause_next_open(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<Uuid>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (observed, seen) = tokio::sync::oneshot::channel();
        let (resume, resumed) = tokio::sync::oneshot::channel();
        self.registry().gate = Some((observed, resumed));
        (seen, resume)
    }
}

/// Stop each editor at call time and return the rest of the closes. An editor
/// running a query export is left to that export, which keeps its Cancel export
/// in the export list, and closed once the export ends; until then it refuses
/// new runs, which could only come from the replaced page.
/// `closed` runs after each editor's own close, so one that waits for its
/// export does not hold back the others.
pub(super) fn release(
    editors: Vec<(Uuid, Arc<dyn PageEditor>)>,
    exporting: &ExportingEditors,
    closed: Arc<dyn Fn(Uuid) -> Closing + Send + Sync>,
) -> Closing {
    let mut closes: Vec<Closing> = Vec::with_capacity(editors.len());
    for (id, editor) in editors {
        let closed = Arc::clone(&closed);
        if exporting.contains(id) {
            if exporting.stops_new_runs(id) {
                editor.stop_new_runs();
            }
            let exporting = exporting.clone();
            closes.push(Box::pin(async move {
                exporting.ended(id).await;
                editor.begin_close();
                editor.close_rest().await;
                closed(id).await;
            }));
        } else {
            editor.begin_close();
            let close = editor.close_rest();
            closes.push(Box::pin(async move {
                close.await;
                closed(id).await;
            }));
        }
    }
    Box::pin(async move {
        let mut closing = tokio::task::JoinSet::new();
        for close in closes {
            closing.spawn(close);
        }
        while closing.join_next().await.is_some() {}
    })
}

#[cfg(test)]
impl super::Workbench {
    /// Hold this workspace's next overtaken open just before it closes its tab.
    pub(crate) fn pause_next_overtaken_close(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<(Uuid, ClosedProbe)>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        self.page_editors.pause_next_close()
    }

    /// Negative control: this workspace's next overtaken open closes its tab while it
    /// holds the workspace state lock, as before.
    pub(crate) fn close_overtaken_under_lock_for_test(&self) {
        self.page_editors.registry().overtaken = OvertakenClose::UnderLock;
    }

    /// Negative control: this workspace's next overtaken open releases the workspace
    /// state lock, but its closing tab does not count among the eight.
    pub(crate) fn leave_overtaken_uncounted_for_test(&self) {
        self.page_editors.registry().overtaken = OvertakenClose::Uncounted;
    }
}
