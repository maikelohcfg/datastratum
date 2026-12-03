//! The workbench state lock, which publishes what the workbench holds when released.
//!
//! The lock may be held across network I/O. Its guards update the workbench's
//! [`Ledger`] when they are dropped, so the registry can answer which session and
//! profile a workspace holds without waiting for that I/O.
use super::State;
use crate::workspaces::held::{Held, Ledger};
use std::{
    ops::{Deref, DerefMut},
    sync::{Arc, Weak},
};
use tokio::sync::{Mutex, MutexGuard, OwnedMutexGuard};

#[derive(Clone)]
pub(super) struct StateCell {
    state: Arc<Mutex<State>>,
    held: Arc<Ledger>,
}

/// A handle that does not keep the workbench state alive.
pub(super) struct WeakStateCell {
    state: Weak<Mutex<State>>,
    held: Arc<Ledger>,
}

impl StateCell {
    pub(super) fn new(state: State) -> Self {
        let held = Arc::new(Ledger::default());
        held.set(super::held(&state));
        Self {
            state: Arc::new(Mutex::new(state)),
            held,
        }
    }

    pub(super) async fn lock(&self) -> StateGuard<'_> {
        StateGuard {
            guard: self.state.lock().await,
            held: &self.held,
        }
    }

    pub(super) async fn lock_owned(self) -> OwnedStateGuard {
        OwnedStateGuard {
            guard: self.state.lock_owned().await,
            held: self.held,
        }
    }

    pub(super) fn downgrade(&self) -> WeakStateCell {
        WeakStateCell {
            state: Arc::downgrade(&self.state),
            held: self.held.clone(),
        }
    }

    /// What the workbench held when its state lock was last released.
    pub(super) fn held(&self) -> Held {
        self.held.get()
    }

    /// Wait until the state lock is free, without keeping it.
    pub(super) async fn wait_free(&self) {
        drop(self.state.lock().await);
    }

    /// Whether the state lock is free right now.
    pub(super) fn is_free(&self) -> bool {
        self.state.try_lock().is_ok()
    }
}

impl WeakStateCell {
    pub(super) fn upgrade(&self) -> Option<StateCell> {
        Some(StateCell {
            state: self.state.upgrade()?,
            held: self.held.clone(),
        })
    }
}

pub(super) struct StateGuard<'a> {
    guard: MutexGuard<'a, State>,
    held: &'a Ledger,
}

impl Drop for StateGuard<'_> {
    fn drop(&mut self) {
        self.held.set(super::held(&self.guard));
    }
}

impl Deref for StateGuard<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        &self.guard
    }
}

impl DerefMut for StateGuard<'_> {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.guard
    }
}

pub(super) struct OwnedStateGuard {
    guard: OwnedMutexGuard<State>,
    held: Arc<Ledger>,
}

impl Drop for OwnedStateGuard {
    fn drop(&mut self) {
        self.held.set(super::held(&self.guard));
    }
}

impl Deref for OwnedStateGuard {
    type Target = State;
    fn deref(&self) -> &State {
        &self.guard
    }
}

impl DerefMut for OwnedStateGuard {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.guard
    }
}
