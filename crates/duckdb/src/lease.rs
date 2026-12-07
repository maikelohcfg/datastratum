//! Track native DuckDB connections sharing this process independently of POSIX record locks.
use crate::{Kind, Result};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

type Identity = (u64, u128);
static ACTIVE: LazyLock<Mutex<HashMap<Identity, Active>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

enum Active {
    Readers(usize),
    Writer,
}

/// Holds a same-process admission until the native connection or helper has ended.
pub struct FileLease(Identity);

impl FileLease {
    pub(crate) fn reserve(identity: Identity, write: bool) -> Result<Self> {
        let mut active = ACTIVE.lock().map_err(|_| Kind::Unavailable)?;
        match active.get_mut(&identity) {
            Some(Active::Readers(count)) if !write => *count += 1,
            Some(_) => return Err(Kind::Locked.into()),
            None => {
                active.insert(
                    identity,
                    if write {
                        Active::Writer
                    } else {
                        Active::Readers(1)
                    },
                );
            }
        }
        Ok(Self(identity))
    }
}
impl Drop for FileLease {
    fn drop(&mut self) {
        let mut active = ACTIVE.lock().unwrap_or_else(|error| error.into_inner());
        match active.get_mut(&self.0) {
            Some(Active::Readers(n)) if *n > 1 => *n -= 1,
            _ => {
                active.remove(&self.0);
            }
        }
    }
}
