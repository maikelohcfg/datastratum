use super::{
    Workbench,
    editors::{DraftSource, EditorRegistry},
};
use datastratum_core::{BuilderEditor, BuilderQuery, DraftTicketKind as Kind, EditorCloseError};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use tokio::sync::Mutex;
use uuid::Uuid;

// One admission at a time. Ordinary SQL, table reads, cancellation, and disconnect
// do not take this gate. Only IDs and a fingerprint survive delivery of a draft.
#[derive(Default)]
pub(super) struct Handoffs(Mutex<VecDeque<Record>>);

struct Record {
    owner: Request,
    state: State,
}

const EXPIRED: &str = "This SQL draft ticket expired. Request a new ticket.";

#[derive(Clone, Copy)]
struct Request {
    catalog: Uuid,
    id: Uuid,
    kind: Kind,
}

impl Request {
    fn index(self, records: &VecDeque<Record>) -> Result<Option<usize>, String> {
        let result = records
            .iter()
            .position(|r| r.owner.catalog == self.catalog && r.owner.id == self.id);
        if result.is_some_and(|i| records[i].owner.kind != self.kind) {
            return Err("This request belongs to a different kind of SQL draft.".into());
        }
        Ok(result)
    }

    fn issued(self, records: &VecDeque<Record>) -> Result<usize, String> {
        self.index(records)?.ok_or_else(|| EXPIRED.to_owned())
    }
}

enum State {
    Issued,
    Open { stamp: Stamp, editor: Uuid },
    Releasing { editor: Uuid },
    Released(Option<String>),
}

impl Record {
    fn open(&self) -> Result<(&Stamp, Uuid), String> {
        match &self.state {
            State::Issued => Err("This draft has no editor to adopt.".into()),
            State::Open { stamp, editor } => Ok((stamp, *editor)),
            State::Releasing { .. } => Err("This SQL draft request is being released.".into()),
            State::Released(_) => {
                Err("This SQL draft request was released. Open a new draft.".into())
            }
        }
    }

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
enum Stamp {
    Builder {
        tab: Uuid,
        descriptor: Uuid,
        digest: [u8; 32],
    },
    Library(LibraryStamp),
}

#[derive(PartialEq, Eq)]
pub(super) struct LibraryStamp {
    entry: LibraryEntry,
    digest: [u8; 32],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LibraryEntry {
    History(Uuid),
    Private { id: Uuid, version: u32 },
}

impl LibraryEntry {
    async fn read(self, registry: &EditorRegistry) -> Result<String, String> {
        match self {
            Self::History(id) => registry
                .history()
                .detail(id)
                .await?
                .and_then(|detail| detail.template)
                .filter(|sql| !sql.is_empty())
                .ok_or_else(|| {
                    "This history entry expired, was removed or has no reusable template.".into()
                }),
            Self::Private { id, version } => registry
                .private_drafts()
                .map_err(|e| e.to_string())?
                .source_for_editor(id, version)
                .await
                .map_err(|e| e.to_string()),
        }
    }
}

impl LibraryStamp {
    fn capture(entry: LibraryEntry, sql: &str) -> Self {
        Self {
            entry,
            digest: Sha256::digest(sql.as_bytes()).into(),
        }
    }

    fn check(&self, sql: &str) -> Result<(), String> {
        if *self != Self::capture(self.entry, sql) {
            return Err("The saved SQL changed. Review the current entry.".into());
        }
        Ok(())
    }

    pub(super) async fn verify(&self, registry: &EditorRegistry) -> Result<(), String> {
        self.check(&self.entry.read(registry).await?)
    }
}

impl Workbench {
    /// An unopened ticket owns no database session. Only this method inserts a
    /// ticket, so delayed opens for released or evicted IDs cannot create one.
    pub async fn draft_ticket(&self, catalog: Uuid, kind: Kind) -> Result<Uuid, String> {
        let mut records = self.draft_handoffs.0.lock().await;
        let mut state = self.state.lock().await;
        let registry = self.current_editors(&mut state, catalog).await?;
        if kind == Kind::Private {
            registry.private_drafts().map_err(|e| e.to_string())?;
        }
        let vacant = self.vacant_handoff(&records)?;
        if let Some(index) = vacant {
            records.remove(index);
        }
        let id = Uuid::new_v4();
        records.push_back(Record {
            owner: Request { catalog, id, kind },
            state: State::Issued,
        });
        Ok(id)
    }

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
        let stamp = Stamp::Builder {
            tab,
            descriptor,
            digest: digest.finalize().into(),
        };
        let mut records = self.draft_handoffs.0.lock().await;
        let owner = Request {
            catalog,
            id: request,
            kind: Kind::Builder,
        };
        let index = owner.issued(&records)?;
        if !matches!(records[index].state, State::Issued) {
            let (original, editor) = records[index].open()?;
            if original != &stamp {
                return Err(
                    "This request already belongs to a different query builder draft.".into(),
                );
            }
            return self.recover_builder_editor(catalog, editor, &query).await;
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
            .register_editor(
                catalog,
                opening,
                live,
                Some(DraftSource::Builder(&table, captured)),
            )
            .await?;
        let id = Uuid::parse_str(&editor.editor_id).expect("native editor UUID");
        records[index].state = State::Open { stamp, editor: id };
        Ok(BuilderEditor { editor, sql })
    }

    pub async fn open_history_draft(
        &self,
        catalog: Uuid,
        entry: Uuid,
        request: Uuid,
    ) -> Result<BuilderEditor, String> {
        self.open_library_draft(catalog, LibraryEntry::History(entry), request)
            .await
    }

    pub async fn open_private_draft(
        &self,
        catalog: Uuid,
        id: Uuid,
        version: u32,
        request: Uuid,
    ) -> Result<BuilderEditor, String> {
        self.open_library_draft(catalog, LibraryEntry::Private { id, version }, request)
            .await
    }

    async fn with_library_source<T>(
        &self,
        catalog: Uuid,
        entry: LibraryEntry,
        task: impl FnOnce(String) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut state = self.state.lock().await;
        let sql = entry
            .read(self.current_editors(&mut state, catalog).await?)
            .await?;
        self.current_editors(&mut state, catalog).await?;
        task(sql)
    }

    async fn open_library_draft(
        &self,
        catalog: Uuid,
        entry: LibraryEntry,
        request: Uuid,
    ) -> Result<BuilderEditor, String> {
        let owner = Request {
            catalog,
            id: request,
            kind: match entry {
                LibraryEntry::History(_) => Kind::History,
                LibraryEntry::Private { .. } => Kind::Private,
            },
        };
        let mut records = self.draft_handoffs.0.lock().await;
        let index = owner.issued(&records)?;
        if !matches!(records[index].state, State::Issued) {
            let (stamp, editor) = records[index].open()?;
            let Stamp::Library(stamp) = stamp else {
                unreachable!("typed request");
            };
            if stamp.entry != entry {
                return Err("This request already belongs to a different saved SQL entry.".into());
            }
            return self
                .with_library_source(catalog, entry, |sql| {
                    stamp.check(&sql)?;
                    Ok(BuilderEditor {
                        editor: self.attached_editor(catalog, editor)?.peek(),
                        sql,
                    })
                })
                .await;
        }
        let sql = self.with_library_source(catalog, entry, Ok).await?;
        let stamp = LibraryStamp::capture(entry, &sql);
        let opening = self.reserve_tab(catalog).await?;
        let live = opening.source.open().await?;
        let editor = self
            .register_editor(catalog, opening, live, Some(DraftSource::Library(&stamp)))
            .await?;
        let id = Uuid::parse_str(&editor.editor_id).expect("native editor UUID");
        records[index].state = State::Open {
            stamp: Stamp::Library(stamp),
            editor: id,
        };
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
        self.adopt_draft(
            Request {
                catalog,
                id: request,
                kind: Kind::Builder,
            },
            editor,
        )
        .await
    }

    pub async fn adopt_history_draft(
        &self,
        catalog: Uuid,
        request: Uuid,
        editor: Uuid,
    ) -> Result<(), String> {
        self.adopt_draft(
            Request {
                catalog,
                id: request,
                kind: Kind::History,
            },
            editor,
        )
        .await
    }

    async fn adopt_draft(&self, owner: Request, editor: Uuid) -> Result<(), String> {
        let records = self.draft_handoffs.0.lock().await;
        let index = owner.issued(&records)?;
        let (stamp, original_editor) = records[index].open()?;
        if original_editor != editor {
            return Err("This SQL draft request is closed or belongs to another editor.".into());
        }
        if let Stamp::Library(stamp) = stamp {
            return self
                .with_library_source(owner.catalog, stamp.entry, |sql| {
                    stamp.check(&sql)?;
                    self.mark_editor_adopted(owner.catalog, editor)
                })
                .await;
        }
        self.adopt_editor(owner.catalog, editor).await
    }

    pub async fn adopt_private_draft(
        &self,
        catalog: Uuid,
        request: Uuid,
        editor: Uuid,
    ) -> Result<(), String> {
        self.adopt_draft(
            Request {
                catalog,
                id: request,
                kind: Kind::Private,
            },
            editor,
        )
        .await
    }

    pub async fn release_private_draft(
        &self,
        catalog: Uuid,
        request: Uuid,
    ) -> Result<Option<String>, String> {
        self.release_draft(Request {
            catalog,
            id: request,
            kind: Kind::Private,
        })
        .await
    }

    pub async fn release_builder_editor(
        &self,
        catalog: Uuid,
        request: Uuid,
    ) -> Result<Option<String>, String> {
        self.release_draft(Request {
            catalog,
            id: request,
            kind: Kind::Builder,
        })
        .await
    }

    pub async fn release_history_draft(
        &self,
        catalog: Uuid,
        request: Uuid,
    ) -> Result<Option<String>, String> {
        self.release_draft(Request {
            catalog,
            id: request,
            kind: Kind::History,
        })
        .await
    }

    async fn release_draft(&self, owner: Request) -> Result<Option<String>, String> {
        let mut records = self.draft_handoffs.0.lock().await;
        let Some(index) = owner.index(&records)? else {
            return Ok(None);
        };
        let record = &mut records[index];
        let editor = match &record.state {
            State::Issued => return record.finish_release(Ok(())),
            State::Released(notice) => return Ok(notice.clone()),
            State::Open { editor, .. } | State::Releasing { editor } => *editor,
        };
        match self.editor_adopted(owner.catalog, editor) {
            Some(true) => Ok(None),
            None => record.finish_release(Ok(())),
            Some(false) => {
                // Preserve release intent if the caller disappears or native
                // close cannot confirm its outcome. A late open cannot adopt it.
                record.state = State::Releasing { editor };
                record.finish_release(self.close_editor(owner.catalog, editor).await)
            }
        }
    }

    fn vacant_handoff(&self, records: &VecDeque<Record>) -> Result<Option<usize>, String> {
        if records.len() < 256 {
            return Ok(None);
        }
        records
            .iter()
            .position(|r| match r.state {
                State::Issued | State::Released(_) => true,
                State::Releasing { editor } | State::Open { editor, .. } => {
                    self.editor_adopted(r.owner.catalog, editor).is_none()
                }
            })
            .map(Some)
            .ok_or_else(|| "Close an existing SQL draft before opening another.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unconfirmed_close_retains_the_exact_editor_until_release_is_observed() {
        let editor = Uuid::new_v4();
        let mut record = Record {
            owner: Request {
                catalog: Uuid::new_v4(),
                id: Uuid::new_v4(),
                kind: Kind::Builder,
            },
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
