//! Desktop-wide admission for independently running database and file jobs.
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(crate) const FULL: &str = "Three background jobs are running. Wait for a job to finish or cancel one before starting another.";
const LIMIT: usize = 3;

#[derive(Clone)]
pub(crate) struct Jobs(Arc<Semaphore>);

impl Default for Jobs {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(LIMIT)))
    }
}

impl Jobs {
    pub(crate) fn admit(&self) -> Result<OwnedSemaphorePermit, &'static str> {
        self.0.clone().try_acquire_owned().map_err(|_| FULL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn concurrent_admission_has_three_slots_until_workers_finish() {
        let jobs = Jobs::default();
        let contenders = 8;
        let ready = Barrier::new(contenders);
        let can_finish = Barrier::new(contenders + 1);
        let (send, results) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            for _ in 0..contenders {
                let (pool, send) = (jobs.clone(), send.clone());
                let (ready, can_finish) = (&ready, &can_finish);
                scope.spawn(move || {
                    ready.wait();
                    let held = pool.admit();
                    send.send(held.is_ok()).unwrap();
                    can_finish.wait();
                    drop(held);
                });
            }
            let accepted = (0..contenders).filter(|_| results.recv().unwrap()).count();
            assert_eq!(accepted, 3);
            assert_eq!(jobs.admit().unwrap_err(), FULL);
            can_finish.wait();
        });
        let _slots: Vec<_> = (0..3).map(|_| jobs.admit().unwrap()).collect();
        assert_eq!(jobs.admit().unwrap_err(), FULL);
    }
}
