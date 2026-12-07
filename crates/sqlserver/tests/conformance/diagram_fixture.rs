use super::{Session, fixture, run};
use datastratum_core::{DiagramObjectRef, DiagramPage};

#[tokio::test]
#[ignore = "requires a project-owned TLS SQL Server on a supported x64 host"]
async fn live_diagram_reads_isolated_tables_and_ordered_composite_keys() {
    let mut session = Session::connect(fixture()).await.unwrap();
    let identity = session.identity().clone();
    let prefix = format!("ds_diagram_{}", identity.spid);
    let parent = format!("{prefix}_parent");
    let child = format!("{prefix}_child");
    let isolated = format!("{prefix}_isolated");
    let foreign_key = format!("{prefix}_fk");
    run(&mut session, &format!("CREATE TABLE dbo.{parent}(b bigint NOT NULL,a bigint NOT NULL,PRIMARY KEY(a,b));
         CREATE TABLE dbo.{child}(v bigint NULL,u bigint NULL,CONSTRAINT {foreign_key} FOREIGN KEY(v,u) REFERENCES dbo.{parent}(a,b));
         CREATE TABLE dbo.{isolated}(n nvarchar(37) NULL);")).await;
    let observed = session
        .live_diagram(&DiagramPage {
            search: prefix,
            ..Default::default()
        })
        .await;
    let related = session
        .live_diagram(&DiagramPage {
            related_to: Some(DiagramObjectRef::new("dbo", &parent)),
            ..Default::default()
        })
        .await;
    let lookup = session
        .live_diagram(&DiagramPage {
            search: isolated.clone(),
            names_only: Some(true),
            ..Default::default()
        })
        .await;
    run(
        &mut session,
        &format!("DROP TABLE dbo.{child}; DROP TABLE dbo.{parent}; DROP TABLE dbo.{isolated};"),
    )
    .await;
    let model = observed.unwrap();
    assert_eq!(model.database, identity.database);
    assert_eq!(model.objects.len(), 3);
    let independent = model
        .objects
        .iter()
        .find(|table| table.name == isolated)
        .unwrap();
    assert_eq!(independent.columns[0].native_type, "nvarchar(37)");
    let primary = model
        .objects
        .iter()
        .find(|table| table.name == parent)
        .unwrap();
    assert_eq!(primary.columns[0].primary_key_position, Some(2));
    assert_eq!(primary.columns[1].primary_key_position, Some(1));
    assert_eq!(model.relationships.len(), 1);
    let related = related.unwrap();
    assert_eq!(related.objects.len(), 2);
    assert_eq!(related.relationships, model.relationships);
    let lookup = lookup.unwrap();
    assert_eq!(lookup.objects[0].name, isolated);
    assert!(lookup.objects[0].columns.is_empty());
    let edge = &model.relationships[0];
    assert_eq!(edge.name, foreign_key);
    assert_eq!(edge.target.as_ref().unwrap().name, parent);
    let pairs: Vec<_> = edge
        .pairs
        .iter()
        .map(|pair| (pair.source.as_deref(), pair.target.as_deref()))
        .collect();
    assert_eq!(pairs, [(Some("v"), Some("a")), (Some("u"), Some("b"))]);
}
