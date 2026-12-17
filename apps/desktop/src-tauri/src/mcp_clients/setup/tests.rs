use super::*;
use std::fs;

struct Fixture {
    _keep: tempfile::TempDir,
    root: PathBuf,
    clock: Clock,
    reviews: Previews,
    recipe: Entry,
}

impl Fixture {
    fn new() -> Self {
        let keep = tempfile::tempdir().unwrap();
        let root = keep.path().canonicalize().unwrap();
        let mut clients = McpClients::new(root.join("state"));
        let companion = root.join(format!("datastratum-mcp{}", std::env::consts::EXE_SUFFIX));
        fs::write(&companion, b"disposable companion placeholder").unwrap();
        clients.bridge = Some(companion);
        let recipe = Entry::installed(&clients, Assistant::Codex).unwrap();
        Self {
            _keep: keep,
            root,
            clock: Clock::new(),
            reviews: Previews::default(),
            recipe,
        }
    }

    fn preview(&mut self, assistant: Assistant, path: &Path, remove: bool) -> McpSetupPreview {
        self.reviews
            .preview(
                (&self.clock, self.clock.now().unwrap()),
                "main",
                assistant,
                path.to_owned(),
                self.recipe.clone(),
                remove,
            )
            .unwrap()
    }

    fn take(&mut self, preview: &McpSetupPreview, window: &str, consent: bool) -> Result<Review> {
        self.reviews.take(
            &self.clock,
            self.clock.now().unwrap(),
            window,
            &preview.id,
            consent,
        )
    }
}

#[test]
fn preview_does_not_create_directories_and_only_the_reviewing_window_can_apply() {
    let mut f = Fixture::new();
    let codex_home = f.root.join("custom").join("codex");
    let path = Assistant::Codex
        .file(&f.root, Some(codex_home.clone().into_os_string()), None)
        .unwrap();
    assert_eq!(path, codex_home.join("config.toml"));
    let preview = f.preview(Assistant::Codex, &path, false);
    assert!(preview.can_apply, "{}", preview.notice);
    assert!(!codex_home.exists());
    assert!(f.take(&preview, "main", false).is_err());
    assert!(f.take(&preview, "second", true).is_err());
    assert!(!codex_home.exists());
    let approved = f.take(&preview, "main", true).unwrap();
    assert_eq!(
        apply(approved, &path, &f.recipe, &f.clock).unwrap(),
        COMPLETE
    );
    assert!(f.take(&preview, "main", true).is_err());
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("[mcp_servers.datastratum]"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&codex_home).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    assert!(!f.preview(Assistant::Codex, &path, false).can_apply);
    let remove = f.preview(Assistant::Codex, &path, true);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        assert!(remove.can_apply);
        assert_eq!(
            apply(
                f.take(&remove, "main", true).unwrap(),
                &path,
                &f.recipe,
                &f.clock
            )
            .unwrap(),
            REMOVED
        );
        assert!(path.exists());
        assert!(
            !fs::read_to_string(&path)
                .unwrap()
                .contains("datastratum-mcp")
        );
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        assert!(!remove.can_apply);
        assert_eq!(remove.notice, REFUSED);
        assert!(f.take(&remove, "main", true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
}

#[test]
fn changed_and_expired_previews_never_overwrite_settings() {
    let mut f = Fixture::new();
    let path = f.root.join("mcp.json");
    let preview = f.preview(Assistant::Cursor, &path, false);
    fs::write(&path, "{\"persist\":false}").unwrap();
    assert_eq!(
        apply(
            f.take(&preview, "main", true).unwrap(),
            &path,
            &f.recipe,
            &f.clock
        ),
        Err(STALE.into())
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "{\"persist\":false}");
    fs::remove_file(&path).unwrap();
    let preview = f.preview(Assistant::Cursor, &path, false);
    let now = f.clock.now().unwrap();
    let expired = Now {
        wall: now.wall + 301_000,
        ticks: now.ticks + 301_000,
    };
    assert!(
        f.reviews
            .take(&f.clock, expired, "main", &preview.id, true)
            .is_err()
    );
    assert!(!path.exists());
}

#[test]
fn json_preserves_large_and_precise_numbers_and_does_not_preview_another_entry() {
    for assistant in [Assistant::Cursor, Assistant::ClaudeDesktop] {
        let mut f = Fixture::new();
        let path = f.root.join("mcp.json");
        let huge = "12345678901234567890123456789012345678901234567890";
        let decimal = "0.123456789012345678901234567891234567890123456789";
        let original = format!(
            r#"{{"feature":{{"big":{huge},"dec":{decimal}}},"mcpServers":{{"other":{{"command":"private-companion","env":{{"KEY":"fixture-secret-value"}}}}}}}}"#
        );
        fs::write(&path, &original).unwrap();
        let preview = f.preview(assistant, &path, false);
        assert!(!preview.configuration.contains("fixture-secret-value"));
        assert!(!preview.configuration.contains("private-companion"));
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            assert!(preview.can_apply, "{}", preview.notice);
            apply(
                f.take(&preview, "main", true).unwrap(),
                &path,
                &f.recipe,
                &f.clock,
            )
            .unwrap();
            let after = fs::read_to_string(&path).unwrap();
            assert!(after.contains("datastratum-mcp"));
            assert!(
                after.contains(huge)
                    && after.contains(decimal)
                    && after.contains("fixture-secret-value")
            );
            let preview = f.preview(assistant, &path, true);
            apply(
                f.take(&preview, "main", true).unwrap(),
                &path,
                &f.recipe,
                &f.clock,
            )
            .unwrap();
            let after = fs::read_to_string(&path).unwrap();
            assert!(
                after.contains(huge)
                    && after.contains(decimal)
                    && after.contains("fixture-secret-value")
            );
            assert!(!after.contains("datastratum-mcp"));
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            assert!(!preview.can_apply);
            assert_eq!(preview.notice, REFUSED);
            assert!(f.take(&preview, "main", true).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
        }
    }
}

#[test]
fn malformed_duplicate_conflicting_and_oversized_configurations_are_read_only() {
    let mut f = Fixture::new();
    let path = f.root.join("mcp.json");
    for invalid in [
        r#"{"mcpServers":{"other":{"a":true,"\u0061":false}}}"#,
        r#"{"mcpServers":{},"mcpServers":{"x":{}}}"#,
        r#"{"mcpServers":{"datastratum":{"command":"somebody else","args":[]}}}"#,
        r#"{"mcpServers":{"Datastratum":{"command":"somebody else","args":[]}}}"#,
        r#"{"mcpServers":42}"#,
        r#"{"truncated":"#,
    ] {
        fs::write(&path, invalid).unwrap();
        for remove in [false, true] {
            let preview = f.preview(Assistant::Cursor, &path, remove);
            assert!(!preview.can_apply);
            assert!(f.take(&preview, "main", true).is_err());
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
    }
    let long = " ".repeat(MAX_FILE + 1);
    fs::write(&path, &long).unwrap();
    assert!(!f.preview(Assistant::Cursor, &path, false).can_apply);
    assert_eq!(fs::metadata(&path).unwrap().len(), long.len() as u64);
}

#[test]
fn toml_preserves_unrelated_sections_and_rejects_conflicting_or_malformed_entries() {
    let f = Fixture::new();
    let input = "# keep this comment\nmodel = 'example'\n\n[mcp_servers.other]\nurl = 'https://example.invalid/mcp'\n";
    let installed = format::patch(Assistant::Codex, Some(input), &f.recipe, false)
        .unwrap()
        .unwrap();
    assert!(installed.starts_with(input));
    let removed = format::patch(Assistant::Codex, Some(&installed), &f.recipe, true)
        .unwrap()
        .unwrap();
    assert_eq!(removed.trim(), input.trim());
    let inline = "[user]\nkey = 'fixture'\n";
    let installed = format::patch(Assistant::Codex, Some(inline), &f.recipe, false)
        .unwrap()
        .unwrap();
    assert!(installed.contains(inline));
    for conflicting in [
        "mcp_servers = 23",
        "[mcp_servers.datastratum]\ncommand = 'another'\nargs = []",
        "[mcp_servers.datastratum]\ncommand = 'duplicate'\ncommand = 'another'\n",
    ] {
        assert!(format::patch(Assistant::Codex, Some(conflicting), &f.recipe, false).is_err());
        assert!(format::patch(Assistant::Codex, Some(conflicting), &f.recipe, true).is_err());
    }
}

#[cfg(unix)]
#[test]
fn file_directory_and_post_preview_symlinks_are_refused_without_following() {
    use std::os::unix::fs::symlink;
    let mut f = Fixture::new();
    let target = f.root.join("private");
    fs::create_dir(&target).unwrap();
    let protected = target.join("mcp.json");
    fs::write(&protected, "{}").unwrap();

    let alias = f.root.join("link");
    symlink(&target, &alias).unwrap();
    assert!(
        !f.preview(Assistant::Cursor, &alias.join("mcp.json"), false)
            .can_apply
    );
    let file_alias = f.root.join("mcp.json");
    symlink(&protected, &file_alias).unwrap();
    assert!(!f.preview(Assistant::Cursor, &file_alias, false).can_apply);
    fs::remove_file(&file_alias).unwrap();

    let preview = f.preview(Assistant::Cursor, &file_alias, false);
    assert!(preview.can_apply);
    symlink(&protected, &file_alias).unwrap();
    assert!(
        apply(
            f.take(&preview, "main", true).unwrap(),
            &file_alias,
            &f.recipe,
            &f.clock,
        )
        .is_err()
    );
    assert_eq!(fs::read_to_string(protected).unwrap(), "{}");
    assert!(fs::symlink_metadata(&file_alias).unwrap().is_symlink());
}

fn recovery_entries(parent: &Path) -> Vec<PathBuf> {
    fs::read_dir(parent)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(".datastratum-")
        })
        .collect()
}

fn publish_with_race(
    path: &Path,
    action: impl FnOnce() -> std::result::Result<(), &'static str>,
) -> Result<()> {
    let mut after_staging = false;
    let mut action = Some(action);
    disk::publish(
        path,
        disk::read(path).unwrap(),
        b"new configuration",
        || {
            if std::mem::replace(&mut after_staging, true) {
                action.take().unwrap()()?;
            }
            Ok(())
        },
    )
}

#[test]
fn late_expiry_and_first_install_race_do_not_publish() {
    let f = Fixture::new();
    let path = f.root.join("mcp.json");
    assert_eq!(publish_with_race(&path, || Err(STALE)), Err(STALE.into()));
    assert!(!path.exists());
    assert!(recovery_entries(&f.root).is_empty());
    assert_eq!(
        publish_with_race(&path, || {
            fs::write(&path, "first setup by another process").unwrap();
            Ok(())
        }),
        Err(STALE.into())
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "first setup by another process"
    );
    assert!(recovery_entries(&f.root).is_empty());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn existing_file_races_restore_the_concurrent_version() {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::new();
    let path = f.root.join("mcp.json");
    fs::write(&path, "reviewed configuration").unwrap();
    assert_eq!(
        publish_with_race(&path, || {
            fs::write(&path, "in-place configuration change").unwrap();
            Ok(())
        }),
        Err(STALE.into())
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "in-place configuration change"
    );
    assert!(recovery_entries(&f.root).is_empty());

    let next = f.root.join("another.tmp");
    fs::copy(&path, &next).unwrap();
    let racing_inode = fs::metadata(&next).unwrap().ino();
    assert_ne!(fs::metadata(&path).unwrap().ino(), racing_inode);
    assert_eq!(
        publish_with_race(&path, || {
            fs::rename(&next, &path).unwrap();
            Ok(())
        }),
        Err(STALE.into())
    );
    assert_eq!(fs::metadata(&path).unwrap().ino(), racing_inode);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "in-place configuration change"
    );
    assert!(recovery_entries(&f.root).is_empty());

    let racing_bytes = [0xff, 0x37, 0x42];
    assert_eq!(
        publish_with_race(&path, || {
            fs::write(&path, racing_bytes).unwrap();
            Ok(())
        }),
        Err(STALE.into())
    );
    assert_eq!(fs::read(&path).unwrap(), racing_bytes);
    assert!(recovery_entries(&f.root).is_empty());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn an_unverifiable_displaced_file_stays_available_for_recovery() {
    let f = Fixture::new();
    let path = f.root.join("mcp.json");
    fs::write(&path, "reviewed configuration").unwrap();
    let racing_bytes = vec![0xff; MAX_FILE + 1];
    let error = publish_with_race(&path, || {
        fs::write(&path, &racing_bytes).unwrap();
        Ok(())
    })
    .unwrap_err();
    let entries = recovery_entries(&f.root);
    assert_eq!(entries.len(), 1);
    assert!(error.contains(entries[0].file_name().unwrap().to_str().unwrap()));
    assert!(!error.contains("reviewed configuration"));
    assert_eq!(fs::read(&entries[0]).unwrap(), racing_bytes);
    assert_eq!(fs::read(&path).unwrap(), b"new configuration");
}
