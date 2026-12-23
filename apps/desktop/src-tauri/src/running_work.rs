//! The database writes that run outside the exit's stops: transfers, migration applies,
//! PostgreSQL designer applies, index proposals and approved assistant changes. Quitting
//! asks about them but does not stop or wait for them; each records its own outcome for
//! the next start. A service lists each job here, with the window that started it, before
//! its first write, and a [`Listed`] guard owned by the job unlists it when the job ends,
//! however it ends.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

#[derive(Clone, Default)]
pub(crate) struct Registry(Arc<Mutex<HashMap<Uuid, String>>>);

impl Registry {
    /// List job `id`, started in window `owner`, until the returned guard drops. A job
    /// already listed, by a repeated start of the same id, keeps its own entry.
    pub(crate) fn list(&self, id: Uuid, owner: &str) -> Listed {
        let listed = self.0.lock().ok().and_then(|mut jobs| {
            (!jobs.contains_key(&id)).then(|| {
                jobs.insert(id, owner.to_owned());
                id
            })
        });
        Listed(self.clone(), listed)
    }

    /// The id and starting window of each listed job.
    pub(crate) fn jobs(&self) -> Vec<(Uuid, String)> {
        self.0
            .lock()
            .map(|jobs| {
                jobs.iter()
                    .map(|(id, owner)| (*id, owner.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Keeps a job listed in its [`Registry`] until it drops.
pub(crate) struct Listed(Registry, Option<Uuid>);

impl Drop for Listed {
    fn drop(&mut self) {
        if let Some(id) = self.1
            && let Ok(mut jobs) = self.0.0.lock()
        {
            jobs.remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_is_listed_until_its_guard_drops_and_a_repeat_keeps_the_first() {
        let registry = Registry::default();
        let id = Uuid::new_v4();
        let first = registry.list(id, "main");
        drop(registry.list(id, "other"));
        assert_eq!(registry.jobs(), vec![(id, "main".to_owned())]);
        drop(first);
        assert!(registry.jobs().is_empty());
    }
}
