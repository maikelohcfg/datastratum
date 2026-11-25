//! A table request can be stopped while its PostgreSQL session is occupied.
use super::{TableApplyReceipt, TableDataError};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Progress {
    pub closed: bool,
    active: Option<Running>,
    receipts: VecDeque<TableApplyReceipt>,
}

struct Running {
    id: Uuid,
    stop: watch::Sender<bool>,
    done: watch::Receiver<bool>,
}

impl Progress {
    #[cfg(all(test, feature = "fixtures"))]
    pub(super) fn active_id(&self) -> Option<Uuid> {
        self.active.as_ref().map(|run| run.id)
    }

    pub fn idle(&self) -> Result<(), TableDataError> {
        if self.closed {
            return Err(TableDataError::Closed);
        }
        if self.active.is_some() {
            return Err(TableDataError::Busy);
        }
        Ok(())
    }

    pub fn stop(&mut self, id: Uuid) -> Result<(), TableDataError> {
        let running = self
            .active
            .as_ref()
            .filter(|run| run.id == id)
            .ok_or(TableDataError::Stale)?;
        running.stop.send_replace(true);
        Ok(())
    }

    pub fn close(&mut self) -> Option<watch::Receiver<bool>> {
        self.closed = true;
        let active = self.active.as_ref()?;
        active.stop.send_replace(true);
        Some(active.done.clone())
    }

    pub fn receipt(&self, id: Uuid) -> Option<TableApplyReceipt> {
        let id = id.to_string();
        self.receipts.iter().find(|r| r.review_id == id).cloned()
    }

    pub fn record(&mut self, receipt: TableApplyReceipt) {
        self.receipts.retain(|r| r.review_id != receipt.review_id);
        if self.receipts.len() >= 8 {
            self.receipts.pop_front();
        }
        self.receipts.push_back(receipt);
    }
    pub fn mark_recorded(&mut self, id: Uuid) {
        let id = id.to_string();
        if let Some(receipt) = self.receipts.iter_mut().find(|r| r.review_id == id) {
            receipt.audit_recorded = true;
        }
    }
}

pub(super) struct Active {
    pub id: Uuid,
    pub stop: watch::Receiver<bool>,
    owner: Arc<Mutex<Progress>>,
    done: watch::Sender<bool>,
}
impl Active {
    pub fn begin(owner: &Arc<Mutex<Progress>>, id: Uuid) -> Result<Self, TableDataError> {
        let mut progress = owner.lock().expect("table progress");
        progress.idle()?;
        let (sender, stop) = watch::channel(false);
        let (done, finished) = watch::channel(false);
        progress.active = Some(Running {
            id,
            stop: sender,
            done: finished,
        });
        Ok(Self {
            id,
            stop,
            owner: owner.clone(),
            done,
        })
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        let mut owner = self.owner.lock().expect("table progress");
        if owner.active.as_ref().is_some_and(|run| run.id == self.id) {
            owner.active = None;
            self.done.send_replace(true);
        }
    }
}
