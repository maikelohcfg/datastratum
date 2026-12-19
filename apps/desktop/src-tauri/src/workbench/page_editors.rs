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
use crate::query_export::ExportingEditors;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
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
}

/// An editor's id and a handle that does not keep the editor open.
type Registered = (Uuid, Weak<dyn PageEditor>);

#[derive(Clone, Default)]
pub(super) struct PageEditors(Arc<Mutex<Vec<Registered>>>);

impl PageEditors {
    pub(super) fn register(&self, id: Uuid, editor: Weak<dyn PageEditor>) {
        let mut editors = self.0.lock().unwrap_or_else(|e| e.into_inner());
        editors.retain(|(_, e)| e.strong_count() > 0);
        editors.push((id, editor));
    }

    pub(super) fn take(&self) -> Vec<(Uuid, Arc<dyn PageEditor>)> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .filter_map(|(id, e)| Some((id, e.upgrade()?)))
            .collect()
    }
}

/// Stop each editor at call time and return the rest of the closes. An editor
/// running a query export is left to that export, which keeps its Cancel export
/// in the export list, and closed once the export ends.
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
