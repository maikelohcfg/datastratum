use super::*;
use crate::workbench::snapshots::designer::{baseline, designer};
use datastratum_core::{
    DesignerColumnDraft, DesignerDraft, DesignerSource, DesignerTableDraft, DesignerType,
};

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
    let draft = DesignerDraft::add_column("Carrier", DesignerType::Text, None);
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

/// A reviewed creation of `table` in the schema `review` uses.
fn creation(table: &str) -> (Plan, DesignerView) {
    let (mut plan, mut view) = review(11);
    plan.baseline.table = table.into();
    plan.baseline.table_oid = 0;
    plan.baseline.fingerprint = designer::ABSENT.into();
    plan.draft = DesignerDraft {
        create: Some(DesignerTableDraft {
            columns: vec![DesignerColumnDraft {
                name: "id".into(),
                data_type: DesignerType::Integer,
                length: None,
                precision: None,
                scale: None,
                nullable: true,
                default: None,
                identity: None,
            }],
            primary_key: None,
            uniques: Vec::new(),
            comment: None,
        }),
        ..DesignerDraft::add_column("", DesignerType::Text, None)
    };
    plan.sql = designer::preview(&plan.baseline, &plan.draft).unwrap();
    view.source.table = table.into();
    view.baseline = baseline(&plan.baseline);
    view.draft = Some(plan.draft.clone());
    view.sql = plan.sql.clone();
    (plan, view)
}

#[tokio::test]
async fn an_unsettled_creation_holds_back_only_its_own_name() {
    let dir = tempfile::tempdir().unwrap();
    let app = Snapshots::open(dir.path());
    let owner = "connection/schema";
    let (parcels, view) = creation("parcels");
    let first = view.review_id.clone().unwrap();
    let _writing = lock(&app.designer, Uuid::parse_str(&first).unwrap()).unwrap();
    claim(&app, owner.into(), None, parcels.clone(), view)
        .await
        .unwrap();

    // Another name in the same schema has no receipt and can start its own review.
    let (routes, view) = creation("routes");
    assert!(
        latest(&app, owner.into(), &routes.baseline)
            .await
            .unwrap()
            .is_none()
    );
    let second = view.review_id.clone().unwrap();
    let _also_writing = lock(&app.designer, Uuid::parse_str(&second).unwrap()).unwrap();
    claim(&app, owner.into(), None, routes.clone(), view)
        .await
        .unwrap();

    // The same name is still held by its unsettled receipt.
    let (again, view) = creation("parcels");
    assert!(
        claim(&app, owner.into(), None, again, view.clone())
            .await
            .is_err()
    );
    assert!(
        claim(
            &app,
            owner.into(),
            Some(first.clone()),
            parcels.clone(),
            view
        )
        .await
        .is_err()
    );
    for (plan, id) in [(&parcels, &first), (&routes, &second)] {
        let held = latest(&app, owner.into(), &plan.baseline)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(held.view.review_id.as_ref(), Some(id));
        assert_eq!(held.view.phase, Phase::Applying);
    }
}
