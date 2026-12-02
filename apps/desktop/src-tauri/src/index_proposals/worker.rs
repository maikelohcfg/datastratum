//! If a worker stops after a journal claim, the next status read recovers its outstanding intent.
use super::{DECIDED, Result, UNAVAILABLE};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

#[derive(Clone, Default)]
pub(super) struct Workers(Arc<Mutex<HashSet<String>>>);
pub(super) struct Owned(Workers, String);
impl Workers {
    pub fn take(&self, id: &str) -> Result<Owned> {
        if !self.0.lock().map_err(|_| UNAVAILABLE)?.insert(id.into()) {
            return Err(DECIDED.into());
        }
        Ok(Owned(self.clone(), id.into()))
    }
    pub fn has(&self, id: &str) -> Result<bool> {
        Ok(self.0.lock().map_err(|_| UNAVAILABLE)?.contains(id))
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        if let Ok(mut active) = self.0.0.lock() {
            active.remove(&self.1);
        }
    }
}
