//! These faults and native calls are available only to the Rust test executable.
#[cfg(feature = "fixtures")]
use super::*;
#[cfg(feature = "fixtures")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(feature = "fixtures")]
#[derive(Default)]
pub(super) struct Faults {
    pub expire: AtomicBool,
    exit_after_commit: AtomicBool,
    discard_ack: AtomicBool,
}
#[cfg(feature = "fixtures")]
impl Faults {
    pub async fn after_execute(&self, o: driver::Outcome) -> driver::Outcome {
        if self.exit_after_commit.swap(false, Ordering::SeqCst)
            && matches!(o, driver::Outcome::Acknowledged)
        {
            // The next desktop process must recover the journal and consult PostgreSQL.
            std::process::exit(86)
        }
        if self.discard_ack.swap(false, Ordering::SeqCst)
            && matches!(o, driver::Outcome::Acknowledged)
        {
            return driver::Outcome::Unknown;
        }
        o
    }
}

#[cfg(feature = "fixtures")]
fn spec(index: &str) -> driver::Spec {
    driver::Spec {
        schema: "public".into(),
        table: "orders".into(),
        projection: "id".into(),
        equality: "customer_id".into(),
        ordering: "placed_at".into(),
        index: index.into(),
        value: 16,
    }
}

#[cfg(feature = "fixtures")]
async fn production_profile(p: &Profiles) -> Uuid {
    p.run(|r| {
        let mut fields = crate::profile_fixture::fields(false);
        fields.name = "Production policy fixture".into();
        fields.environment = datastratum_core::ProfileEnvironment::Production;
        let draft = Uuid::parse_str(&r.open(None)?.draft_id).unwrap();
        let saved = r.save(draft, fields)?;
        Ok(Uuid::parse_str(saved.profile_id.as_deref().unwrap()).unwrap())
    })
    .await
    .unwrap()
}

#[cfg(feature = "fixtures")]
#[test]
#[ignore = "Run scripts/index_proposal_authority.py against its disposable TLS PostgreSQL fixture"]
fn approved_index_commands() {
    use crate::{editor_commands::test_invoke, profile_fixture::connect_saved_fixture};
    use serde_json::{Value, json};
    use std::{env, fs};
    use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};
    let root = PathBuf::from(env::var_os("DS_INDEX_AUTHORITY_ROOT").unwrap());
    let directory = root.join("state");
    let phase = env::var("DS_INDEX_AUTHORITY_PHASE").unwrap();
    let app = mock_builder()
        .manage(Profiles::with_fixture_ca(
            directory.clone(),
            fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap(),
        ))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            crate::mongo_browser::MongoBrowser::new(None),
        ))
        .manage(crate::LaunchMode {
            smoke_test: false,
            connected_smoke: false,
        })
        .manage(IndexProposals::new(directory))
        .invoke_handler(tauri::generate_handler![
            index_proposal_status,
            index_proposal_list,
            index_proposal_approve,
            index_proposal_decline,
            index_proposal_verify
        ])
        .build(crate::desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let w = app.state::<crate::workspaces::Workspaces>().sole();
    let p = app.state::<Profiles>();
    let proposals = app.state::<IndexProposals>();
    if phase == "create" {
        let (profile, session, review) = block_on(async {
            let profile = production_profile(&p).await;
            let (_, session) = connect_saved_fixture(&w, &p, Some(profile)).await;
            let source = Source::capture(&w, &p, &session).await.unwrap();
            let mut live = source.connect(&p).await.unwrap();
            let review = driver::review(
                &mut live.session,
                &source.native,
                &spec("ix_authority_production"),
            )
            .await
            .unwrap();
            let fingerprint = metadata_authority(&source, &mut live, &review.spec)
                .await
                .unwrap();
            let review = proposals
                .register_guarded(
                    &source,
                    &w,
                    &p,
                    &Uuid::new_v4().to_string(),
                    fingerprint,
                    review,
                    |insert| insert(),
                )
                .await
                .unwrap();
            (profile, session, review)
        });
        assert_eq!(review.phase, IndexPhase::Production);
        assert!(
            test_invoke(
                &window,
                "index_proposal_approve",
                json!({"sessionId":session,"proposalId":review.id,"digest":review.digest})
            )
            .is_err()
        );
        block_on(w.disconnect(profile, Uuid::parse_str(&session).unwrap())).unwrap();
    }
    let prior = if phase == "restart" {
        Some(Uuid::parse_str(&fs::read_to_string(root.join("profile")).unwrap()).unwrap())
    } else {
        None
    };
    let (profile, session) = block_on(connect_saved_fixture(&w, &p, prior));
    let invoke = |name, args| test_invoke(&window, name, args);
    let call = |name, args| invoke(name, args).unwrap_or_else(|e| panic!("{name}: {e}"));
    let source = block_on(Source::capture(&w, &p, &session)).unwrap();
    let args = |id: &str| json!({"sessionId":session,"proposalId":id});
    let decision =
        |r: &IndexProposal| json!({"sessionId":session,"proposalId":r.id,"digest":r.digest});
    if phase == "restart" {
        let pending = fs::read_to_string(root.join("unclaimed")).unwrap();
        assert_eq!(
            call("index_proposal_status", args(&pending))["phase"],
            "expired"
        );
        let receipt_id = fs::read_to_string(root.join("receipt")).unwrap();
        let target = call(
            "index_proposal_list",
            json!({"sessionId":session,"schema":"public","table":"orders"}),
        );
        assert!(
            target
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["id"] == receipt_id)
        );
        let uncertain = call("index_proposal_status", args(&receipt_id));
        assert_eq!(uncertain["phase"], "unknown");
        assert!(
            invoke(
                "index_proposal_approve",
                json!({"sessionId":session,"proposalId":receipt_id,"digest":uncertain["digest"]})
            )
            .is_err()
        );
        // A rename advances the revision. Read-only recovery still pins the original
        // route, login, database and immutable index facts.
        block_on(w.disconnect(profile, Uuid::parse_str(&session).unwrap())).unwrap();
        block_on(p.run(move |r| {
            let draft = r.open(Some(profile))?;
            let mut fields = draft.fields;
            fields.name = "Renamed staging acceptance".into();
            r.save(Uuid::parse_str(&draft.draft_id).unwrap(), fields)?;
            Ok(())
        }))
        .unwrap();
        let (_, renamed_session) = block_on(connect_saved_fixture(&w, &p, Some(profile)));
        let args = |id: &str| json!({"sessionId":renamed_session, "proposalId":id});
        let observed = call("index_proposal_verify", args(&receipt_id));
        assert_eq!(observed["phase"], "observed", "{observed}");
        assert_eq!(
            observed["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e.as_str().unwrap().contains("Approval consumed"))
                .count(),
            1
        );
        return;
    }
    fs::write(root.join("profile"), profile.to_string()).unwrap();
    let make = |index: &str| {
        block_on(async {
            let mut live = source.connect(&p).await.unwrap();
            let review = driver::review(&mut live.session, &source.native, &spec(index))
                .await
                .unwrap();
            let fingerprint = metadata_authority(&source, &mut live, &review.spec)
                .await
                .unwrap();
            let turn = Uuid::new_v4().to_string();
            if index == "ix_authority_ack" {
                assert!(
                    proposals
                        .register_guarded(
                            &source,
                            &w,
                            &p,
                            &turn,
                            [0; 32],
                            review.clone(),
                            |_| panic!("A changed requester scope reached durable registration")
                        )
                        .await
                        .is_err()
                );
            }
            assert!(
                proposals
                    .register_guarded(
                        &source,
                        &w,
                        &p,
                        &turn,
                        fingerprint,
                        review.clone(),
                        |_| Err("Turn stopped.".into())
                    )
                    .await
                    .is_err()
            );
            if index == "ix_authority_expired" {
                proposals.faults.expire.store(true, Ordering::SeqCst);
            }
            let first = proposals
                .register_guarded(
                    &source,
                    &w,
                    &p,
                    &turn,
                    fingerprint,
                    review.clone(),
                    |insert| insert(),
                )
                .await
                .unwrap();
            let second = proposals
                .register_guarded(&source, &w, &p, &turn, fingerprint, review, |insert| {
                    insert()
                })
                .await
                .unwrap();
            assert_eq!(first.id, second.id);
            first
        })
    };
    let declined = make("ix_authority_declined");
    assert_eq!(
        call("index_proposal_decline", decision(&declined))["phase"],
        "declined"
    );
    assert!(invoke("index_proposal_approve", decision(&declined)).is_err());
    let expired = make("ix_authority_expired");
    assert!(invoke("index_proposal_approve", decision(&expired)).is_err());
    assert_eq!(
        call("index_proposal_status", args(&expired.id))["phase"],
        "expired"
    );
    let correct = make("ix_authority_ack");
    assert!(correct.plan.iter().any(|n| n.node == "Limit"));
    assert_eq!(correct.parameter_value, "16");
    let mut altered = decision(&correct);
    altered["digest"] = Value::String("changed".into());
    assert!(invoke("index_proposal_approve", altered).is_err());
    let mut wrong = decision(&correct);
    wrong["sessionId"] = Value::String(Uuid::new_v4().to_string());
    assert!(invoke("index_proposal_approve", wrong).is_err());
    let concurrent = std::thread::scope(|scope| {
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let approvals = (0..2)
            .map(|_| {
                let args = decision(&correct);
                let barrier = barrier.clone();
                let window = &window;
                scope.spawn(move || {
                    barrier.wait();
                    test_invoke(window, "index_proposal_approve", args).is_ok()
                })
            })
            .collect::<Vec<_>>();
        approvals
            .into_iter()
            .map(|t| u8::from(t.join().unwrap()))
            .sum::<u8>()
    });
    assert_eq!(concurrent, 1);
    let settled = |id: &str| {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let r = call("index_proposal_status", args(id));
            if r["phase"] != "running" {
                break r;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Writer did not settle."
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    let acknowledged = settled(&correct.id);
    assert_eq!(acknowledged["phase"], "ack", "{acknowledged}");
    assert_eq!(
        call("index_proposal_verify", args(&correct.id))["phase"],
        "verified"
    );
    assert!(invoke("index_proposal_approve", decision(&correct)).is_err());
    let fixture_change = |name: &str| {
        fs::write(root.join(format!("{name}-requested")), []).unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !root.join(format!("{name}-complete")).exists() {
            assert!(
                std::time::Instant::now() < until,
                "Fixture change {name} did not finish."
            );
            std::thread::sleep(Duration::from_millis(15));
        }
    };
    let original = make("ix_authority_pending");
    let queued = make("ix_authority_pending");
    proposals.faults.discard_ack.store(true, Ordering::SeqCst);
    call("index_proposal_approve", decision(&original));
    assert_eq!(settled(&original.id)["phase"], "unknown");
    fixture_change("remove-pending");
    assert!(invoke("index_proposal_approve", decision(&queued)).is_err());
    assert_eq!(
        call("index_proposal_status", args(&queued.id))["phase"],
        "stale"
    );
    assert_eq!(make("ix_authority_pending").phase, IndexPhase::Stale);
    {
        let mut other = proposals.read(&original.id).unwrap().intent;
        let original_oid = other.native.database_oid;
        other.id = Uuid::new_v4().to_string();
        other.profile = Uuid::new_v4().to_string();
        other.native.server_start = "a different boot".into();
        other.native.database_oid = original_oid.wrapping_add(1);
        assert!(
            proposals.with_store(|s| s.pending_index(&other)).unwrap(),
            "same saved endpoint after restart"
        );
        other.endpoint = "a previously unknown route".into();
        assert!(!proposals.with_store(|s| s.pending_index(&other)).unwrap());
        other.native.database_oid = original_oid;
        assert!(
            proposals.with_store(|s| s.pending_index(&other)).unwrap(),
            "ambiguous database OID after restart"
        );
    }
    block_on(async {
        let mut live = source.connect(&p).await.unwrap();
        let review = driver::review(
            &mut live.session,
            &source.native,
            &spec("ix_authority_pending"),
        )
        .await
        .unwrap();
        let scope = metadata_authority(&source, &mut live, &review.spec)
            .await
            .unwrap();
        for _ in 0..33 {
            let stale = proposals
                .register_guarded(
                    &source,
                    &w,
                    &p,
                    &Uuid::new_v4().to_string(),
                    scope,
                    review.clone(),
                    |insert| insert(),
                )
                .await
                .unwrap();
            assert_eq!(stale.phase, IndexPhase::Stale);
        }
    });
    let recovery = call(
        "index_proposal_list",
        json!({"sessionId":session,"schema":"public","table":"orders"}),
    );
    assert_eq!(recovery.as_array().unwrap().len(), 32);
    assert_eq!(recovery[0]["id"], original.id);
    // A second saved account profile resolves to the same native PostgreSQL database.
    block_on(async {
        let alias = Workbench::new(None);
        let (owner, session) = connect_saved_fixture(&alias, &p, None).await;
        assert_ne!(owner, profile);
        let connection = Source::capture(&alias, &p, &session).await.unwrap();
        let mut live = connection.connect(&p).await.unwrap();
        let review = driver::review(
            &mut live.session,
            &connection.native,
            &spec("ix_authority_pending"),
        )
        .await
        .unwrap();
        let scope = metadata_authority(&connection, &mut live, &review.spec)
            .await
            .unwrap();
        let receipt = proposals
            .register_guarded(
                &connection,
                &alias,
                &p,
                &Uuid::new_v4().to_string(),
                scope,
                review,
                |insert| insert(),
            )
            .await
            .unwrap();
        assert_eq!(receipt.phase, IndexPhase::Stale);
    });
    assert_eq!(
        call("index_proposal_verify", args(&original.id))["phase"],
        "absent"
    );
    let fresh = make("ix_authority_pending");
    assert_eq!(fresh.phase, IndexPhase::Review);
    call("index_proposal_approve", decision(&fresh));
    assert_eq!(settled(&fresh.id)["phase"], "ack");
    assert_eq!(
        call("index_proposal_verify", args(&fresh.id))["phase"],
        "verified"
    );
    let stale = make("ix_authority_stale");
    fixture_change("drift");
    call("index_proposal_approve", decision(&stale));
    assert_eq!(settled(&stale.id)["phase"], "stale");
    let revoked = make("ix_authority_revoked");
    fixture_change("revoke");
    call("index_proposal_approve", decision(&revoked));
    assert_eq!(settled(&revoked.id)["phase"], "stale");
    fixture_change("regrant");
    assert!(invoke("index_proposal_approve", decision(&revoked)).is_err());
    let metadata = make("ix_authority_metadata");
    fixture_change("hide-column");
    call("index_proposal_approve", decision(&metadata));
    assert_eq!(settled(&metadata.id)["phase"], "stale");
    fixture_change("restore-column");
    let pending = make("ix_authority_unclaimed");
    fs::write(root.join("unclaimed"), &pending.id).unwrap();
    let interrupted = make("ix_authority_crash");
    fs::write(root.join("receipt"), &interrupted.id).unwrap();
    proposals
        .faults
        .exit_after_commit
        .store(true, Ordering::SeqCst);
    call("index_proposal_approve", decision(&interrupted));
    let result = settled(&interrupted.id);
    panic!(
        "Expected fixture process exit after the committed index, saw {}",
        result["phase"]
    );
}
