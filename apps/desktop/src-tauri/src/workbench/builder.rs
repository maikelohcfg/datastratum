use super::Workbench;
use datastratum_core::{BuilderEditor, BuilderQuery, EditorCloseError};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use tokio::sync::Mutex;
use uuid::Uuid;

// One admission at a time. Ordinary SQL, table reads, cancellation, and disconnect
// do not take this gate. Only IDs and a fingerprint survive delivery of a draft.
#[derive(Default)]
pub(super) struct Handoffs(Mutex<VecDeque<Record>>);

struct Record {
    catalog: Uuid,
    request: Uuid,
    state: State,
}

enum State {
    Open { stamp: Stamp, editor: Uuid },
    Releasing { editor: Uuid },
    Released(Option<String>),
}

impl Record {
    fn finish_release(
        &mut self,
        observed: Result<(), EditorCloseError>,
    ) -> Result<Option<String>, String> {
        let notice = match observed {
            Ok(()) => None,
            Err(EditorCloseError::Released { message }) => Some(message),
            Err(EditorCloseError::Unconfirmed { message }) => return Err(message),
        };
        self.state = State::Released(notice.clone());
        Ok(notice)
    }
}

#[derive(PartialEq, Eq)]
struct Stamp {
    tab: Uuid,
    descriptor: Uuid,
    digest: [u8; 32],
}

impl Workbench {
    pub async fn open_builder_editor(
        &self,
        catalog: Uuid,
        request: Uuid,
        tab: Uuid,
        descriptor: Uuid,
        query: BuilderQuery,
    ) -> Result<BuilderEditor, String> {
        let mut digest = Sha256::new();
        serde_json::to_writer(&mut digest, &query).map_err(|_| "Invalid query builder draft.")?;
        let stamp = Stamp {
            tab,
            descriptor,
            digest: digest.finalize().into(),
        };
        let mut records = self.builder_handoffs.0.lock().await;
        if let Some(record) = records
            .iter()
            .find(|r| r.catalog == catalog && r.request == request)
        {
            let (original, editor) = match &record.state {
                State::Open { stamp, editor } => (stamp, editor),
                State::Releasing { .. } => {
                    return Err("This SQL draft request is being released.".into());
                }
                State::Released(_) => {
                    return Err("This SQL draft request was released. Open a new draft.".into());
                }
            };
            if original != &stamp {
                return Err(
                    "This request already belongs to a different query builder draft.".into(),
                );
            }
            return self.recover_builder_editor(catalog, *editor, &query).await;
        }
        let table = self.table(catalog, tab).await?;
        let opening = self.reserve_tab(catalog).await?;
        let mut live = opening.source.open().await?;
        let (session, captured, sql) = table
            .builder_handoff(descriptor, query, live.session)
            .await
            .map_err(|e| e.to_string())?;
        live.session = session;
        let editor = self
            .register_editor(catalog, opening, live, Some((&table, captured)))
            .await?;
        let id = Uuid::parse_str(&editor.editor_id).expect("native editor UUID");
        self.remember_builder(
            &mut records,
            Record {
                catalog,
                request,
                state: State::Open { stamp, editor: id },
            },
        );
        Ok(BuilderEditor { editor, sql })
    }

    /// Acknowledge delivery before exposing the editable tab. A delayed cleanup
    /// of the original request can never close an adopted SQL session.
    pub async fn adopt_builder_editor(
        &self,
        catalog: Uuid,
        request: Uuid,
        editor: Uuid,
    ) -> Result<(), String> {
        let records = self.builder_handoffs.0.lock().await;
        if !records.iter().any(|r| {
            r.catalog == catalog
                && r.request == request
                && matches!(r.state, State::Open {editor: id, ..} if id == editor)
        }) {
            return Err("This SQL draft request is closed or belongs to another editor.".into());
        }
        self.adopt_editor(catalog, editor).await
    }

    pub async fn release_builder_editor(
        &self,
        catalog: Uuid,
        request: Uuid,
    ) -> Result<Option<String>, String> {
        let mut records = self.builder_handoffs.0.lock().await;
        let Some(record) = records
            .iter_mut()
            .find(|r| r.catalog == catalog && r.request == request)
        else {
            // A close may reach native before the corresponding open.
            self.remember_builder(
                &mut records,
                Record {
                    catalog,
                    request,
                    state: State::Released(None),
                },
            );
            return Ok(None);
        };
        let editor = match &record.state {
            State::Released(notice) => return Ok(notice.clone()),
            State::Open { editor, .. } | State::Releasing { editor } => *editor,
        };
        match self.editor_adopted(catalog, editor) {
            Some(true) => Ok(None),
            None => record.finish_release(Ok(())),
            Some(false) => {
                // Preserve release intent if the caller disappears or native
                // close cannot confirm its outcome. A late open cannot adopt it.
                record.state = State::Releasing { editor };
                record.finish_release(self.close_editor(catalog, editor).await)
            }
        }
    }

    fn remember_builder(&self, records: &mut VecDeque<Record>, record: Record) {
        if records.len() >= 256
            && let Some(index) = records.iter().position(|r| match r.state {
                State::Released(_) => true,
                State::Releasing { .. } => false,
                State::Open { editor, .. } => self.attached_editor(r.catalog, editor).is_err(),
            })
        {
            records.remove(index);
        }
        records.push_back(record);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unconfirmed_close_retains_the_exact_editor_until_release_is_observed() {
        let editor = Uuid::new_v4();
        let mut record = Record {
            catalog: Uuid::new_v4(),
            request: Uuid::new_v4(),
            state: State::Releasing { editor },
        };
        let error = EditorCloseError::Unconfirmed {
            message: "No close acknowledgement.".into(),
        };
        assert!(record.finish_release(Err(error)).is_err());
        assert!(matches!(record.state, State::Releasing { editor: id } if id == editor));
        assert_eq!(record.finish_release(Ok(())).unwrap(), None);
        assert!(matches!(record.state, State::Released(None)));
    }
}
