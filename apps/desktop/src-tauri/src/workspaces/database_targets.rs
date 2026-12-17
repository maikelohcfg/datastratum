use super::{CLOSED, CLOSING, MAX_WORKSPACES, Outcome, Workspace, Workspaces, full};
use std::sync::Arc;
use tokio::sync::watch;
use uuid::Uuid;

pub(crate) struct DatabaseTarget {
    pub(super) parent: Uuid,
    owner: (Uuid, u32),
    name: String,
}

impl Workspace {
    /// An explicit database target belongs to the root session that admitted it.
    pub(crate) fn is_database_target(&self) -> bool {
        self.database.is_some()
    }

    pub(crate) fn is_database_child_of(
        &self,
        parent: Uuid,
        owner: (Uuid, u32),
        database: &str,
    ) -> bool {
        self.database.as_ref().is_some_and(|target| {
            target.parent == parent && target.owner == owner && target.name == database
        })
    }

    /// Reuse a live session only. This lookup never connects or resolves a credential.
    pub(crate) fn matching_session(
        &self,
        profile: &str,
        revision: u32,
        database: Option<&str>,
    ) -> Option<String> {
        self.held()
            .into_iter()
            .find(|held| {
                held.saved
                    && held
                        .profile
                        .as_ref()
                        .is_some_and(|(id, rev)| id == profile && *rev == revision)
                    && database
                        .is_none_or(|db| held.database.as_deref().is_none_or(|actual| actual == db))
            })?
            .session
    }

    pub(crate) fn saved_session(&self, session: &str) -> Option<(Uuid, u32)> {
        let held = self
            .held()
            .into_iter()
            .find(|held| held.saved && held.owns(session))?;
        let (profile, revision) = held.profile?;
        Some((profile.parse().ok()?, revision))
    }
}

impl Workspaces {
    pub(crate) fn database_session_current(
        &self,
        workspace: &Workspace,
        session: &str,
        owner: (Uuid, u32),
    ) -> bool {
        self.get_for(workspace.owner(), workspace.key())
            .is_some_and(|current| {
                !current.is_closing() && current.saved_session(session) == Some(owner)
            })
    }

    /// A lost root session can reconnect to its original saved profile while database
    /// documents remain active. Reusing its pane for another profile or revision would
    /// misrepresent the database targets already associated with it.
    pub(crate) fn check_database_owner(
        &self,
        parent: Uuid,
        owner: (Uuid, u32),
    ) -> Result<(), String> {
        let entries = self.entries.lock().expect("workspace registry");
        if entries.iter().any(|entry| {
            entry
                .database
                .as_ref()
                .is_some_and(|target| target.parent == parent && target.owner != owner)
        }) {
            return Err(
                "Close this server's database workspaces before switching profiles or revisions."
                    .into(),
            );
        }
        Ok(())
    }

    /// Register the child before connecting so repeated opens use one slot and one route.
    pub(crate) fn database_target(
        &self,
        parent: &Workspace,
        owner: (Uuid, u32),
        name: &str,
    ) -> Result<Arc<Workspace>, String> {
        self.open_for_with(parent.owner(), |entries| {
            if !entries.iter().any(|entry| entry.key == parent.key) {
                return Err(CLOSED.into());
            }
            if parent.is_closing() {
                return Err(CLOSING.into());
            }
            if let Some(child) = entries
                .iter()
                .find(|entry| entry.is_database_child_of(parent.key, owner, name))
            {
                if child.is_closing() {
                    return Err(CLOSING.into());
                }
                return Ok(child.clone());
            }
            if entries
                .iter()
                .filter(|entry| entry.owner() == parent.owner())
                .count()
                >= MAX_WORKSPACES
            {
                return Err(full());
            }
            let mut child = self.empty_for(parent.owner());
            Arc::get_mut(&mut child).expect("new workspace").database = Some(DatabaseTarget {
                parent: parent.key,
                owner,
                name: name.into(),
            });
            entries.push(child.clone());
            Ok(child)
        })
    }

    /// Begin closing the server workspace and every workspace it admitted. Holding the
    /// registry lock across both operations prevents a database from joining this tree
    /// after its parent started to close.
    pub(super) fn begin_workspace_close(
        &self,
        workspace: &Arc<Workspace>,
    ) -> watch::Receiver<Outcome> {
        let entries = self.entries.lock().expect("workspace registry");
        let (keys, children) = self.begin_child_closes(workspace.key, &entries);
        let result = workspace.begin_close(self.retirement(workspace), children);
        drop(entries);
        for key in keys {
            self.disconnected(key);
        }
        self.disconnected(workspace.key);
        result
    }

    /// Refuse further invokes before the opener drops the child's connection lock.
    pub(crate) fn retire_database_target(&self, workspace: &Arc<Workspace>) {
        debug_assert!(workspace.is_database_target());
        self.begin_workspace_close(workspace);
    }

    pub(crate) async fn disconnect_children(&self, parent: Uuid) -> Result<(), String> {
        let (keys, children) = {
            let entries = self.entries.lock().expect("workspace registry");
            self.begin_child_closes(parent, &entries)
        };
        for key in keys {
            self.disconnected(key);
        }
        self.disconnected(parent);
        wait_for(children).await
    }

    fn begin_child_closes(
        &self,
        parent: Uuid,
        entries: &[Arc<Workspace>],
    ) -> (Vec<Uuid>, Vec<watch::Receiver<Outcome>>) {
        entries
            .iter()
            .filter(|entry| {
                entry
                    .database
                    .as_ref()
                    .is_some_and(|target| target.parent == parent)
            })
            .map(|entry| {
                (
                    entry.key,
                    entry.begin_close(self.retirement(entry), Vec::new()),
                )
            })
            .unzip()
    }
}

pub(super) async fn wait_for(children: Vec<watch::Receiver<Outcome>>) -> Result<(), String> {
    let mut errors = Vec::new();
    for mut child in children {
        match child.wait_for(Option::is_some).await {
            Ok(outcome) => errors.extend(
                outcome
                    .as_ref()
                    .and_then(|result| result.as_ref().err())
                    .cloned(),
            ),
            Err(_) => errors.push("A database session did not confirm closure.".into()),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(" "))
    }
}

pub(crate) fn combine(first: Result<(), String>, second: Result<(), String>) -> Result<(), String> {
    match (first, second) {
        (Ok(()), result) | (result, Ok(())) => result,
        (Err(first), Err(second)) => Err(format!("{first} {second}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{workbench::Workbench, workspaces::held::Held};

    #[tokio::test]
    async fn database_targets_share_capacity_and_close_with_their_parent() {
        let workspaces = Workspaces::single(Workbench::new(None));
        let root = workspaces.sole();
        let owner = (Uuid::new_v4(), 7);
        let publish_root = |session: &str| {
            root.mongo.publish_for_test(Held::connection(
                owner.0.to_string(),
                owner.1,
                session.into(),
                true,
            ))
        };
        publish_root("original server session");
        assert!(workspaces.database_session_current(&root, "original server session", owner));
        let a = workspaces
            .database_target(&root, owner, "database_a")
            .unwrap();
        let b = workspaces
            .database_target(&root, owner, "database_b")
            .unwrap();
        let other = workspaces.register_window("test-other-window").unwrap();
        let other_a = workspaces
            .database_target(&other, owner, "database_a")
            .unwrap();
        assert_ne!(a.key(), b.key());
        assert_ne!(a.key(), other_a.key());
        assert!(workspaces.get_for(other.owner(), a.key()).is_none());
        let list = workspaces.list_for(root.owner());
        assert_eq!(list.database_parents.len(), 2);
        assert_eq!(
            list.database_parents.get(&a.key().to_string()),
            Some(&root.key().to_string())
        );
        assert_eq!(
            list.database_parents.get(&b.key().to_string()),
            Some(&root.key().to_string())
        );
        assert!(!list.keys.contains(&other_a.key().to_string()));

        for _ in 3..MAX_WORKSPACES {
            workspaces.open_for(root.owner()).unwrap();
        }
        assert_eq!(
            workspaces
                .database_target(&root, owner, "database_a")
                .unwrap()
                .key(),
            a.key()
        );
        assert_eq!(
            workspaces.database_target(&root, owner, "database_c").err(),
            Some(full())
        );

        for child in [&a, &b, &other_a] {
            child.mongo.publish_for_test(Held::connection(
                owner.0.to_string(),
                owner.1,
                child.key().to_string(),
                true,
            ));
            assert_eq!(
                workspaces.for_session(&child.key().to_string()).await.key(),
                child.key()
            );
        }
        assert!(!workspaces.open_elsewhere(owner.0, root.key()).await);
        assert!(workspaces.check_database_owner(root.key(), owner).is_ok());
        assert!(
            workspaces
                .check_database_owner(root.key(), (owner.0, owner.1 + 1))
                .is_err()
        );
        workspaces.close_for(root.owner(), a.key()).await.unwrap();
        assert!(workspaces.get(root.key()).is_some());
        assert_eq!(
            workspaces.for_session(&b.key().to_string()).await.key(),
            b.key()
        );

        let opening = b.mongo.route.lock().await;
        publish_root("replacement server session");
        assert!(!workspaces.database_session_current(&root, "original server session", owner));
        assert!(workspaces.database_session_current(&root, "replacement server session", owner));
        let pending = workspaces.begin_workspace_close(&root);
        assert!(pending.borrow().is_none());
        assert!(!workspaces.database_session_current(&root, "replacement server session", owner));
        assert!(b.is_closing());
        assert!(
            workspaces
                .for_session(&b.key().to_string())
                .await
                .key()
                .is_nil()
        );
        assert_eq!(
            workspaces.database_target(&root, owner, "database_b").err(),
            Some(CLOSING.into())
        );
        drop(opening);
        workspaces
            .close_for(root.owner(), root.key())
            .await
            .unwrap();
        assert!(workspaces.get(b.key()).is_none());
        assert!(
            workspaces
                .for_session(&b.key().to_string())
                .await
                .key()
                .is_nil()
        );
        assert_eq!(
            workspaces
                .for_session(&other_a.key().to_string())
                .await
                .key(),
            other_a.key()
        );
    }
}
