//! Durable writes outside the state lock.
//!
//! Each family has a write slot that serializes its saves and removals, so a late save
//! can never land after the revocation that follows it. A request prepares its record
//! under the state lock, releases the lock, writes, then commits in memory only if the
//! family is still live. Every write runs on a blocking thread and is bounded by
//! `Limits::store_timeout`. A write that fails or exceeds the bound issues nothing.
//!
//! The slot travels with the write, not with the request: a request can go away at any
//! moment, when its client disconnects or the endpoint stops, while its write still
//! runs. When nobody takes the result, the slot stays held until the store again matches
//! memory.
use crate::{
    Event,
    state::{FamilyRecord, Shared, Store},
};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex},
};
use tokio::sync::{Mutex as Slot, OwnedMutexGuard};

#[derive(Default)]
pub(crate) struct Slots(Mutex<HashMap<String, Arc<Slot<()>>>>);

pub(crate) type Held = OwnedMutexGuard<()>;

pub(crate) enum Op {
    Save(FamilyRecord),
    /// Save the revoked marker (when there is a record), then remove the family.
    Revoke {
        family: String,
        marker: Option<FamilyRecord>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WriteError {
    /// The store refused the write. For a revocation, `marked` tells whether the revoked
    /// record was saved before the removal failed.
    Failed { marked: bool },
    /// The write did not finish within the bound. It may still land; the slot then
    /// rewrites what memory holds.
    TimedOut,
}

fn apply(store: &dyn Store, op: &Op) -> Result<(), WriteError> {
    match op {
        Op::Save(r) => store
            .save(r)
            .map_err(|_| WriteError::Failed { marked: false }),
        Op::Revoke { family, marker } => {
            let marked = marker.as_ref().is_some_and(|r| store.save(r).is_ok());
            store
                .remove(family)
                .map_err(|_| WriteError::Failed { marked })
        }
    }
}

/// A finished write with its slot. Unless the request takes both, the store is first
/// made to match memory and only then is the slot released.
struct Landed {
    shared: Arc<Shared>,
    family: String,
    done: Option<(Result<(), WriteError>, Held)>,
}

impl Landed {
    fn take(mut self) -> Option<(Result<(), WriteError>, Held)> {
        self.done.take()
    }
}

impl Drop for Landed {
    fn drop(&mut self) {
        let Some((_, held)) = self.done.take() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let shared = self.shared.clone();
        let family = std::mem::take(&mut self.family);
        runtime.spawn(async move {
            shared.reconcile(&family).await;
            drop(held);
        });
    }
}

impl Slots {
    fn get(&self, family: &str) -> Arc<Slot<()>> {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.entry(family.to_owned()).or_default().clone()
    }
    /// Wait until no write is running and the store matches memory.
    pub async fn settle(&self) {
        let slots: Vec<_> = {
            let m = self.0.lock().unwrap_or_else(|e| e.into_inner());
            m.values().cloned().collect()
        };
        for slot in slots {
            let _ = slot.lock().await;
        }
    }
    /// Forget slots of families that no longer exist and that nobody holds.
    pub fn prune(&self, live: impl Fn(&str) -> bool) {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|id, slot| live(id) || Arc::strong_count(slot) > 1);
    }
}

impl Shared {
    pub(crate) async fn hold(&self, family: &str) -> Held {
        self.slots.get(family).lock_owned().await
    }

    /// Write while holding the family's slot. The slot is released when the store
    /// matches memory again.
    pub(crate) async fn write_held(
        self: &Arc<Self>,
        held: Held,
        family: &str,
        op: Op,
    ) -> Result<(), WriteError> {
        self.write_keep(held, family, op).await.map(drop)
    }

    /// As `write_held`, but a successful write hands the slot back, so the caller can
    /// commit in memory before another write of the family starts.
    pub(crate) async fn write_keep(
        self: &Arc<Self>,
        held: Held,
        family: &str,
        op: Op,
    ) -> Result<Held, WriteError> {
        let store = self.store.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let shared = self.clone();
        let id = family.to_owned();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || apply(store.as_ref(), &op))
                .await
                .unwrap_or(Err(WriteError::Failed { marked: false }));
            // Dropped here or in the channel when the request is gone or timed out.
            let _ = tx.send(Landed {
                shared,
                family: id,
                done: Some((result, held)),
            });
        });
        match tokio::time::timeout(self.limits.store_timeout, rx).await {
            Ok(landed) => match landed.ok().and_then(Landed::take) {
                Some((result, held)) => result.map(|()| held),
                None => Err(WriteError::Failed { marked: false }),
            },
            Err(_) => {
                self.broker.notify(Event::StoreFailed {
                    family: family.into(),
                });
                Err(WriteError::TimedOut)
            }
        }
    }

    pub(crate) async fn write(self: &Arc<Self>, family: &str, op: Op) -> Result<(), WriteError> {
        let held = self.hold(family).await;
        self.write_held(held, family, op).await
    }

    /// After a late write, make the store match memory: the committed record of a live
    /// family, or nothing for a family that is revoked or was never committed.
    async fn reconcile(self: &Arc<Self>, family: &str) {
        let op = {
            let s = self.lock();
            match s.families.get(family) {
                Some(f) if !f.persisted => return,
                Some(f) if !f.record.revoked => Op::Save(f.record.clone()),
                Some(f) => Op::Revoke {
                    family: family.into(),
                    marker: Some(f.record.clone()),
                },
                None => Op::Revoke {
                    family: family.into(),
                    marker: None,
                },
            }
        };
        let revoking = matches!(op, Op::Revoke { .. });
        let store = self.store.clone();
        let result = tokio::task::spawn_blocking(move || apply(store.as_ref(), &op))
            .await
            .unwrap_or(Err(WriteError::Failed { marked: false }));
        if revoking {
            self.revocation_written(family, result);
        }
    }

    /// Write the store's revocation mark, without waiting for the family's slot. True
    /// when the store confirms it within the bound.
    async fn mark(self: &Arc<Self>, family: &str) -> bool {
        let store = self.store.clone();
        let id = family.to_owned();
        let task = tokio::task::spawn_blocking(move || store.mark_revoked(&id));
        let marked = matches!(
            tokio::time::timeout(self.limits.store_timeout, task).await,
            Ok(Ok(Ok(())))
        );
        if marked {
            self.lock().not_durable.remove(family);
        }
        marked
    }

    /// Make an in-memory revocation durable. Returns once it is durable (marked, or
    /// written through the slot), failed or exceeded the bound. Waiting for the slot is
    /// bounded too; a revocation that is not yet removed stays queued and is retried by
    /// the sweep.
    pub(crate) async fn persist_revocation(self: &Arc<Self>, family: &str) -> io::Result<()> {
        let needs_mark = self.lock().not_durable.contains(family);
        let marked = needs_mark && self.mark(family).await;
        let Ok(held) = tokio::time::timeout(self.limits.store_timeout, self.hold(family)).await
        else {
            self.revocation_written(family, Err(WriteError::TimedOut));
            return if marked || !self.lock().not_durable.contains(family) {
                Ok(())
            } else {
                Err(io::Error::other("revocation_not_saved"))
            };
        };
        let marker = {
            let s = self.lock();
            match s.families.get(family) {
                Some(f) if f.persisted && f.record.revoked => Some(f.record.clone()),
                // Live again or never stored: nothing to revoke.
                Some(_) => return Ok(()),
                // Gone from memory: remove only if a removal is still owed.
                None if s.unsaved_removals.contains(family) => None,
                None => return Ok(()),
            }
        };
        let result = self
            .write_held(
                held,
                family,
                Op::Revoke {
                    family: family.into(),
                    marker,
                },
            )
            .await;
        let failed = result.is_err();
        if result != Err(WriteError::TimedOut) {
            self.revocation_written(family, result);
        }
        if failed && (marked || !self.lock().not_durable.contains(family)) {
            // Durable already; only the removal is retried.
            return Ok(());
        }
        if failed {
            Err(io::Error::other("revocation_not_saved"))
        } else {
            Ok(())
        }
    }

    fn revocation_written(&self, family: &str, result: Result<(), WriteError>) {
        let mut events = Vec::new();
        {
            let mut s = self.lock();
            s.revoking.remove(family);
            match result {
                Ok(()) => {
                    s.unsaved_removals.remove(family);
                    s.revocation_failures.remove(family);
                    s.not_durable.remove(family);
                    if s.families.get(family).is_none_or(|f| f.record.revoked) {
                        s.families.remove(family);
                    }
                }
                Err(e) => {
                    s.unsaved_removals.insert(family.into());
                    // Once a mark or revoked marker is stored the revocation survives a
                    // restart, even if later attempts fail. Report each failure once, not
                    // on every retry; the family view shows it until a write succeeds.
                    if matches!(e, WriteError::Failed { marked: true }) {
                        s.not_durable.remove(family);
                    }
                    if s.revocation_failures.insert(family.into()) {
                        events.push(Event::StoreFailed {
                            family: family.into(),
                        });
                        if s.not_durable.contains(family) {
                            events.push(Event::RevocationNotDurable {
                                family: family.into(),
                            });
                        }
                    }
                }
            }
        }
        for e in events {
            self.broker.notify(e);
        }
    }

    /// Start durable revocations queued under the lock, unless one is already running.
    pub(crate) fn spawn_revocations(&self, families: Vec<String>) {
        if families.is_empty() {
            return;
        }
        let Some(me) = self.me.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        for family in families {
            if !self.lock().revoking.insert(family.clone()) {
                continue;
            }
            let me = me.clone();
            runtime.spawn(async move {
                let _ = me.persist_revocation(&family).await;
                me.lock().revoking.remove(&family);
            });
        }
    }
}
