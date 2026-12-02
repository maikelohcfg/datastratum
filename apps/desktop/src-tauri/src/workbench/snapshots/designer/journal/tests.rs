use super::*;
use crate::workbench::snapshots::designer::{baseline, designer};
use datastratum_core::{DesignerDraft, DesignerSource, DesignerType};

fn review(oid: u32) -> (Plan, DesignerView) {
    let b = Baseline {
        database: "inventory".into(),
        schema: "dispatch".into(),
        table: "Shipment Items".into(),
        login: "operator".into(),
        role: "operator".into(),
        server: "[127.0.0.1]:5432".into(),
        server_start: "a".into(),
        cluster: Some("cluster".into()),
        server_version: "16".into(),
        database_oid: 1,
        schema_oid: 2,
        table_oid: oid,
        login_oid: 3,
        role_oid: 3,
        max_identifier_bytes: 63,
        can_alter: true,
        columns: vec![],
        definitions: vec![],
        fingerprint: "before".into(),
    };
    let draft = DesignerDraft {
        column: "Carrier".into(),
        data_type: DesignerType::Text,
        unique_name: None,
    };
    let sql = designer::preview(&b, &draft).unwrap();
    let view = DesignerView {
        source: DesignerSource {
            connection_id: "saved".into(),
            connection_revision: 1,
            session_id: "session".into(),
            database: b.database.clone(),
            schema: b.schema.clone(),
            table: b.table.clone(),
        },
        baseline_id: Uuid::new_v4().to_string(),
        review_id: Some(Uuid::new_v4().to_string()),
        phase: Phase::Applying,
        draft: Some(draft.clone()),
        sql: sql.clone(),
        baseline: baseline(&b),
        verification: Verification::Unchecked,
        observed: None,
        error: None,
    };
    (
        Plan {
            baseline: b,
            draft,
            sql,
            writer: designer::Writer {
                pid: 42,
                backend_start: "epoch".into(),
            },
        },
        view,
    )
}

#[tokio::test]
async fn a_replaced_table_has_its_own_history_and_a_lost_writer_never_reopens_admission() {
    let dir = tempfile::tempdir().unwrap();
    let app = Snapshots::open(dir.path());
    let other = Snapshots::open(dir.path());
    let owner = "connection/table";
    let (plan, view) = review(11);
    let original = view.review_id.clone().unwrap();
    let lease = lock(&app.designer, Uuid::parse_str(&original).unwrap()).unwrap();
    claim(&app, owner.into(), None, plan.clone(), view.clone())
        .await
        .unwrap();
    let (competing, another) = review(11);
    assert!(
        claim(&other, owner.into(), None, competing, another)
            .await
            .is_err()
    );
    assert_eq!(
        latest(&other, owner.into(), &plan.baseline)
            .await
            .unwrap()
            .unwrap()
            .view
            .phase,
        Phase::Applying
    );
    change(&app, owner.into(), original.clone(), |r| {
        r.view.phase = Phase::Committing;
        r.after_hash = Some("after".into());
        Ok(())
    })
    .await
    .unwrap();
    drop(lease);
    let recovered = latest(&other, owner.into(), &plan.baseline)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.view.phase, Phase::Unknown);
    assert!(!may_start(&recovered.view));
    assert!(
        claim(
            &other,
            owner.into(),
            Some(original.clone()),
            plan.clone(),
            view
        )
        .await
        .is_err()
    );

    let (replacement, new_review) = review(12);
    assert!(
        latest(&other, owner.into(), &replacement.baseline)
            .await
            .unwrap()
            .is_none()
    );
    claim(&other, owner.into(), None, replacement.clone(), new_review)
        .await
        .unwrap();
    assert_eq!(
        latest(&app, owner.into(), &replacement.baseline)
            .await
            .unwrap()
            .unwrap()
            .view
            .phase,
        Phase::Failed
    );
    let original_again = read(&app, owner.into(), original).await.unwrap().unwrap();
    assert_eq!(original_again.plan.baseline.table_oid, 11);
    assert_eq!(original_again.view.phase, Phase::Unknown);
    assert_eq!(original_again.after_hash.as_deref(), Some("after"));
}
