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
    Released(Option<String>),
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
            let State::Open {
                stamp: original,
                editor,
            } = &record.state
            else {
                return Err("This SQL draft request was released. Open a new draft.".into());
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

    pub async fn release_builder_editor(&self, catalog: Uuid, request: Uuid) -> Result<(), String> {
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
            return Ok(());
        };
        let editor = match &record.state {
            State::Released(notice) => return notice.clone().map_or(Ok(()), Err),
            State::Open { editor, .. } => *editor,
        };
        let result = match self.editor_adopted(catalog, editor) {
            Some(true) => return Ok(()),
            None => Ok(()),
            Some(false) => self
                .close_editor(catalog, editor)
                .await
                .map_err(|e| match e {
                    EditorCloseError::Released { message }
                    | EditorCloseError::Unconfirmed { message } => message,
                }),
        };
        record.state = State::Released(result.as_ref().err().cloned());
        result
    }

    fn remember_builder(&self, records: &mut VecDeque<Record>, record: Record) {
        if records.len() >= 256
            && let Some(index) = records.iter().position(|r| match r.state {
                State::Released(_) => true,
                State::Open { editor, .. } => self.attached_editor(r.catalog, editor).is_err(),
            })
        {
            records.remove(index);
        }
        records.push_back(record);
    }
}
