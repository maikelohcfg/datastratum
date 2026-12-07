use super::{
    KeyBrowserError, KeyErrorKind, OperationState, Session, Workbench, audit_fault, fault,
};
use datastratum_activity::Action;
use datastratum_core::{
    KeyGridQuery, KeyHashPage, KeyHashRead, KeyHashSource, KeyHashValue, KeyObservation, KeyScanEnd,
};
use datastratum_keyvalue::{Error, HashValue, KeyScan, ScanBatch};
use uuid::Uuid;

fn stale() -> KeyBrowserError {
    fault(
        KeyErrorKind::Stale,
        "This hash source or field batch is no longer current.",
    )
}

#[derive(Clone)]
struct KeyHandle {
    id: String,
    key: Vec<u8>,
}

struct Page {
    from: Option<String>,
    receipt: KeyHashPage,
}

struct Pin {
    handle: KeyHandle,
    opened_from: String,
    resumed: bool,
    generation: u32,
    query: KeyGridQuery,
    scan: Option<KeyScan>,
    page: Option<Page>,
}

#[derive(Default)]
pub(super) struct HashBrowser {
    capture: Option<KeyHandle>,
    // Only an explicit reopen of this exact session and revision transfers the binary key.
    previous: Option<KeyHandle>,
    pin: Option<Pin>,
}

impl HashBrowser {
    pub(super) fn grid_key(&self, hash_id: &str) -> Result<&[u8], KeyBrowserError> {
        self.pin
            .as_ref()
            .filter(|pin| pin.handle.id == hash_id)
            .map(|pin| pin.handle.key.as_slice())
            .ok_or_else(stale)
    }

    pub(super) fn grid_fields(
        &self,
        hash_id: &str,
        page_id: &str,
    ) -> Result<&[Vec<u8>], KeyBrowserError> {
        self.pin
            .as_ref()
            .filter(|pin| pin.handle.id == hash_id)
            .and_then(|pin| pin.page.as_ref())
            .filter(|page| page.receipt.page_id == page_id)
            .map(|page| page.receipt.fields.as_slice())
            .ok_or_else(stale)
    }
    pub(super) fn clear_capture(&mut self) {
        self.capture = None;
    }

    pub(super) fn capture(&mut self, key: &[u8], kind: &KeyObservation) -> Option<String> {
        if !matches!(kind, KeyObservation::Value { value } if value == "hash") {
            return None;
        }
        let id = Uuid::new_v4().to_string();
        self.capture = Some(KeyHandle {
            id: id.clone(),
            key: key.to_vec(),
        });
        Some(id)
    }

    pub(super) fn retire(&mut self) {
        if let Some(pin) = &mut self.pin {
            pin.scan = None;
            pin.page = None;
        }
    }

    pub(super) fn inherit(&mut self, old: &Self) {
        self.previous = old.pin.as_ref().map(|pin| pin.handle.clone());
    }

    fn open(&mut self, id: String, resume: bool) -> Result<&Pin, KeyBrowserError> {
        if !self
            .pin
            .as_ref()
            .is_some_and(|p| p.opened_from == id && p.resumed == resume)
        {
            let source = if resume {
                &self.previous
            } else {
                &self.capture
            };
            let source = source.as_ref().filter(|s| s.id == id).ok_or_else(stale)?;
            self.pin = Some(Pin {
                handle: KeyHandle {
                    id: Uuid::new_v4().to_string(),
                    key: source.key.clone(),
                },
                opened_from: id,
                resumed: resume,
                generation: 0,
                query: KeyGridQuery::default(),
                scan: None,
                page: None,
            });
            self.previous = None;
        }
        Ok(self
            .pin
            .as_ref()
            .expect("a validated hash source is pinned"))
    }
}

impl Session {
    fn open_hash(&mut self, id: String, resume: bool) -> Result<KeyHashSource, KeyBrowserError> {
        let pin = self.hash.open(id, resume)?;
        Ok(KeyHashSource {
            hash_id: pin.handle.id.clone(),
            key: pin.handle.key.clone(),
            target: self.target.clone(),
            verified_tls: self.client.verified_tls(),
            dedicated_reads: self.client.run_id().is_some(),
        })
    }

    async fn hash_fault(&mut self, cause: Error) -> KeyBrowserError {
        let changed = matches!(cause, Error::IdentityChanged | Error::EngineMismatch);
        let mut err = self.native_error(cause);
        if changed {
            err.code = Some("IDENTITY_CHANGED".into());
        }
        if self.audit.finish(OperationState::Failed).await.is_err() {
            err.message
                .push_str(" The activity journal could not record this outcome.");
        }
        err
    }

    async fn hash_page(
        &mut self,
        hash_id: String,
        generation: u32,
        from: Option<String>,
        query: KeyGridQuery,
    ) -> Result<KeyHashPage, KeyBrowserError> {
        self.audit.flush().await.map_err(audit_fault)?;
        let pin = self
            .hash
            .pin
            .as_mut()
            .filter(|p| p.handle.id == hash_id)
            .ok_or_else(stale)?;
        if generation == 0 || generation < pin.generation {
            return Err(stale());
        }
        if generation == pin.generation
            && let Some(page) = &pin.page
            && page.from == from
        {
            return if from.is_some() || pin.query == query {
                Ok(page.receipt.clone())
            } else {
                Err(stale())
            };
        }
        let batch = match &from {
            None if generation > pin.generation => 1,
            Some(id) if generation == pin.generation => {
                let page = pin
                    .page
                    .as_ref()
                    .filter(|p| {
                        &p.receipt.page_id == id
                            && p.receipt.end == KeyScanEnd::More
                            && pin.scan.is_some()
                    })
                    .ok_or_else(stale)?;
                page.receipt.batch.checked_add(1).ok_or_else(stale)?
            }
            _ => return Err(stale()),
        };
        self.source
            .begin(&mut self.audit, Action::KeyHashScan)
            .await?;
        pin.generation = generation;
        if from.is_none() {
            pin.query = query;
        }
        pin.page = None;
        let cursor = pin.scan.take().filter(|_| from.is_some());
        let result = async {
            if let Some(exact) = &pin.query.exact {
                let found = self.client.grid_exact(&pin.handle.key, Some(exact)).await?;
                return Ok(ScanBatch {
                    keys: found.then(|| exact.clone()).into_iter().collect(),
                    end: KeyScanEnd::Complete,
                });
            }
            let mut scan = match cursor {
                Some(scan) => scan,
                None => self
                    .client
                    .hash_scan(&pin.handle.key)
                    .await?
                    .with_pattern(pin.query.pattern.clone())?,
            };
            let reply = scan.next().await?;
            if reply.end == KeyScanEnd::More {
                pin.scan = Some(scan);
            }
            Ok::<_, Error>(reply)
        }
        .await;
        let reply = match result {
            Ok(reply) => reply,
            Err(cause) => return Err(self.hash_fault(cause).await),
        };
        let receipt = KeyHashPage {
            session_id: self.target.session_id.clone(),
            hash_id,
            generation,
            page_id: Uuid::new_v4().to_string(),
            batch,
            fields: reply.keys,
            end: reply.end,
            session_ended: self.client.is_ended(),
        };
        let complete = matches!(receipt.end, KeyScanEnd::More | KeyScanEnd::Complete);
        pin.page = Some(Page {
            from,
            receipt: receipt.clone(),
        });
        if receipt.session_ended {
            self.retire();
        }
        self.audit
            .finish(if complete {
                OperationState::Completed
            } else {
                OperationState::Failed
            })
            .await
            .map_err(audit_fault)?;
        Ok(receipt)
    }

    async fn hash_read(
        &mut self,
        hash_id: String,
        page_id: String,
        index: u16,
    ) -> Result<KeyHashRead, KeyBrowserError> {
        let pin = self
            .hash
            .pin
            .as_ref()
            .filter(|p| p.handle.id == hash_id)
            .ok_or_else(stale)?;
        let field = pin
            .page
            .as_ref()
            .filter(|p| p.receipt.page_id == page_id)
            .and_then(|p| p.receipt.fields.get(usize::from(index)))
            .ok_or_else(stale)?;
        self.source
            .begin(&mut self.audit, Action::KeyHashRead)
            .await?;
        let value = match self.client.hash_value(&pin.handle.key, field).await {
            Ok(HashValue::Bytes(bytes)) => KeyHashValue::Bytes { bytes },
            Ok(HashValue::Nil) => KeyHashValue::Nil,
            Ok(HashValue::Oversize(length)) => KeyHashValue::Oversize {
                length: length.to_string(),
            },
            Err(cause) => return Err(self.hash_fault(cause).await),
        };
        if self.client.is_ended() {
            self.retire();
        }
        let state = if matches!(value, KeyHashValue::Oversize { .. }) {
            OperationState::Failed
        } else {
            OperationState::Completed
        };
        self.audit.finish(state).await.map_err(audit_fault)?;
        Ok(KeyHashRead {
            session_id: self.target.session_id.clone(),
            hash_id,
            page_id,
            index,
            value,
            session_ended: self.client.is_ended(),
        })
    }
}

#[tauri::command]
pub async fn key_hash_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    capture_id: String,
) -> Result<KeyHashSource, KeyBrowserError> {
    workbench
        .keys
        .current(&session_id)
        .await?
        .open_hash(capture_id, false)
}

#[tauri::command]
pub async fn key_hash_resume(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    hash_id: String,
) -> Result<KeyHashSource, KeyBrowserError> {
    workbench
        .keys
        .current(&session_id)
        .await?
        .open_hash(hash_id, true)
}

#[tauri::command]
pub async fn key_hash_start(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    hash_id: String,
    generation: u32,
    query: Option<KeyGridQuery>,
) -> Result<KeyHashPage, KeyBrowserError> {
    let mut session = workbench.keys.current(&session_id).await?;
    let result = session
        .hash_page(hash_id, generation, None, super::grid::query(query)?)
        .await;
    session.source.verify().await?;
    result
}

#[tauri::command]
pub async fn key_hash_next(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    hash_id: String,
    generation: u32,
    page_id: String,
) -> Result<KeyHashPage, KeyBrowserError> {
    let mut session = workbench.keys.current(&session_id).await?;
    let result = session
        .hash_page(hash_id, generation, Some(page_id), KeyGridQuery::default())
        .await;
    session.source.verify().await?;
    result
}

#[tauri::command]
pub async fn key_hash_read(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    hash_id: String,
    page_id: String,
    index: u16,
) -> Result<KeyHashRead, KeyBrowserError> {
    let mut session = workbench.keys.current(&session_id).await?;
    let result = session.hash_read(hash_id, page_id, index).await;
    session.source.verify().await?;
    result
}
