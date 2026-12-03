use super::*;
use datastratum_application::comparison::migration::{
    MigrationPlan, ObservedTransaction, VerificationSection, VerifiedState,
};
use datastratum_core::{ComparisonKind, ComparisonObject, SnapshotContent};

fn step_label(step: &MigrationStep) -> String {
    match step.kind {
        MigrationStepKind::AddColumn => "Add column",
        MigrationStepKind::CreateIndex => "Create index",
        MigrationStepKind::SetDefault => "Set default",
        MigrationStepKind::DropDefault => "Drop default",
        MigrationStepKind::DropColumn => "Drop column",
        MigrationStepKind::BuildReplacementIndex => "Build replacement index",
        MigrationStepKind::DropIndex => "Drop index",
        MigrationStepKind::RenameIndex => "Rename replacement index",
        MigrationStepKind::AddCheck => "Add CHECK constraint (NOT VALID)",
        MigrationStepKind::ValidateCheck => "Validate CHECK constraint",
        MigrationStepKind::DropCheck => "Drop CHECK constraint",
    }
    .into()
}
fn truncate(mut text: String) -> String {
    if text.len() > 4096 {
        let mut end = 4096;
        while !text.is_char_boundary(end) {
            end -= 1
        }
        text.truncate(end);
        text.push('…');
    }
    text
}
struct Definitions<'a> {
    tables: std::collections::BTreeMap<&'a str, &'a datastratum_core::SnapshotTable>,
    members: std::collections::BTreeMap<(&'a str, ComparisonKind, &'a str), String>,
}
impl<'a> Definitions<'a> {
    fn new(content: &'a SnapshotContent) -> Self {
        let mut this = Self {
            tables: Default::default(),
            members: Default::default(),
        };
        for table in &content.tables {
            let name = table.name.as_str();
            this.tables.insert(name, table);
            for col in &table.columns {
                let mut value = format!(
                    "{} · {}",
                    col.native_type,
                    if col.nullable { "NULL" } else { "NOT NULL" }
                );
                if let Some(e) = &col.default_expression {
                    value.push_str(" · ");
                    value.push_str(e)
                }
                this.members
                    .insert((name, ComparisonKind::Column, &col.name), truncate(value));
            }
            for key in &table.keys {
                this.members.insert(
                    (name, ComparisonKind::Key, &key.name),
                    truncate(
                        key.definition
                            .clone()
                            .unwrap_or_else(|| "Definition unavailable".into()),
                    ),
                );
            }
            for index in &table.indexes {
                this.members.insert(
                    (name, ComparisonKind::Index, &index.name),
                    truncate(index.definition.clone()),
                );
            }
        }
        this
    }
    fn describe(&self, o: &ComparisonObject) -> String {
        if o.kind == ComparisonKind::Table {
            return self.tables.get(o.table.as_str()).map_or_else(
                || "Absent".into(),
                |t| {
                    format!(
                        "Present · {} columns, {} keys, {} indexes",
                        t.columns.len(),
                        t.keys.len(),
                        t.indexes.len()
                    )
                },
            );
        }
        self.members
            .get(&(o.table.as_str(), o.kind, o.name.as_str()))
            .cloned()
            .unwrap_or_else(|| "Absent".into())
    }
}

type Observation = (Verification, Vec<(Section, Item)>, Vec<ObservedTransaction>);
async fn evidence(
    snaps: &Snapshots,
    p: Arc<Reviewed>,
    observed: SnapshotContent,
) -> Result<Observation> {
    snaps
        .with_saved_pair(
            p.reference.id.clone(),
            p.target.id.clone(),
            move |pair, _| {
                let plan = MigrationPlan {
                    steps: p.steps.clone(),
                    omissions: p.omissions.clone(),
                    sql: p.sql.clone(),
                };
                let report = pair
                    .comparison
                    .migration_verification(&plan, &observed)
                    .ok_or_else(stale)?;
                let expected = pair
                    .comparison
                    .expected_migration_target(&plan)
                    .ok_or_else(stale)?;
                let transactions = pair
                    .comparison
                    .observed_transactions(&plan, &observed)
                    .ok_or_else(stale)?;
                let expected = Definitions::new(&expected);
                let actual = Definitions::new(&observed);
                // A replacement uses several steps on one object. Its verified row names them all.
                let mut labels = std::collections::BTreeMap::<_, String>::new();
                for s in &p.steps {
                    labels
                        .entry(&s.object)
                        .and_modify(|l| {
                            l.push_str(" · ");
                            l.push_str(&step_label(s));
                        })
                        .or_insert_with(|| step_label(s));
                }
                let result = if report.expected {
                    Verification::Expected
                } else if report.original {
                    Verification::Baseline
                } else {
                    Verification::Different
                };
                let records = report
                    .rows
                    .into_iter()
                    .map(|row| {
                        let (section, label) = match row.section {
                            VerificationSection::Planned => (
                                Section::Steps,
                                labels
                                    .get(&row.object)
                                    .cloned()
                                    .unwrap_or_else(|| "Planned change".into()),
                            ),
                            VerificationSection::Omitted => {
                                (Section::Omissions, "Omitted difference".into())
                            }
                            VerificationSection::Additional => {
                                (Section::Unexpected, "Additional difference".into())
                            }
                        };
                        (
                            section,
                            Item {
                                label,
                                expected: expected.describe(&row.object),
                                observed: Some(actual.describe(&row.object)),
                                matches: Some(matches!(
                                    row.state,
                                    VerifiedState::Expected | VerifiedState::Unchanged
                                )),
                                object: row.object,
                            },
                        )
                    })
                    .collect();
                Ok((result, records, transactions))
            },
        )
        .await
}

/// Only an unknown COMMIT outcome is resolved by a fresh observation.
/// Acknowledged outcomes and the original phase stay as recorded.
pub(super) fn resolve(transactions: &mut [Tx], observed: &[ObservedTransaction]) {
    for (known, seen) in transactions.iter_mut().zip(observed) {
        if *known == Tx::Unknown {
            *known = match seen {
                ObservedTransaction::Committed => Tx::Committed,
                ObservedTransaction::NotCommitted => Tx::NotCommitted,
                ObservedTransaction::Undetermined => Tx::Unknown,
            };
        }
    }
}

pub(super) async fn verify(
    snaps: &Snapshots,
    profiles: &Profiles,
    key: Pair,
    run: String,
) -> Result<Status> {
    uuid(&run)?;
    let s = journal::recover(snaps, key.clone())
        .await?
        .ok_or_else(stale)?;
    if s.run_id.as_ref() != Some(&run) {
        return Err(stale());
    }
    if matches!(
        s.phase,
        Phase::Running | Phase::Cancelling | Phase::Committing | Phase::Validating
    ) {
        return Ok(s);
    }
    if matches!(
        s.verification,
        Verification::Expected | Verification::Baseline | Verification::Different
    ) {
        return Ok(s);
    }
    let (plan, writer) = journal::payload(snaps, key.clone())
        .await?
        .ok_or_else(stale)?;
    let plan = Arc::new(plan);
    let result = async {
        let verifying = plan.verification_profile(profiles).await?;
        let (mut live, _, _) = verifying.open(profiles, false).await?;
        let capture = migration::verify(&mut live.session, &plan.native, &writer)
            .await
            .map_err(failure)?;
        let Some(capture) = capture else {
            return Ok::<_, Error>(None);
        };
        let data = capture.content.clone();
        let receipt = save_capture(snaps, profiles, &verifying, capture).await?;
        let (outcome, rows, observed) = evidence(snaps, plan, data).await?;
        Ok(Some((receipt, outcome, rows, observed)))
    }
    .await;
    let id = run.clone();
    journal::update(snaps, key, run, move |db, s| {
        if matches!(s.verification, Verification::Expected | Verification::Baseline | Verification::Different) {
            return Ok(());
        }
        let original: String = db.query_row("SELECT outcome_message FROM migration_runs WHERE id=?1", [&id], |r| r.get(0))
            .map_err(|_| storage())?;
        let observation = match result {
            Ok(Some((receipt, outcome, rows, observed))) => {
                s.unexpected_count = rows.iter().filter(|(section,_)| *section == Section::Unexpected).count() as u32;
                journal::put_proof(db, &id, &rows)?;
                s.fresh_target = Some(receipt);
                s.verification = outcome;
                resolve(&mut s.transactions, &observed);
                match outcome {
                    Verification::Expected => "A fresh session observed the planned effects.",
                    Verification::Baseline => "A fresh session observed the original target definitions.",
                    _ => "A fresh session observed additional or changed definitions. Review the resulting comparison.",
                }.to_owned()
            }
            Ok(None) => {
                s.verification = Verification::WriterActive;
                "The original writer is still present. Verify again after it ends.".into()
            }
            Err(e) => {
                s.verification = Verification::Unavailable;
                format!("Verification unavailable. {}", e.message)
            }
        };
        let summary = transaction_summary(&s.transactions);
        s.message = [original.as_str(), observation.as_str(), summary.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        Ok(())
    }).await
}

pub(super) async fn page(
    snaps: &Snapshots,
    key: Pair,
    section: Section,
    offset: u32,
) -> Result<EvidencePage> {
    let state = journal::recover(snaps, key.clone()).await?;
    let hash;
    let items;
    let next;
    if let Some(s) = state.as_ref().filter(|s| {
        matches!(
            s.verification,
            Verification::Expected | Verification::Baseline | Verification::Different
        )
    }) {
        hash = s.plan_fingerprint.clone();
        (items, next) = journal::proof_page(
            snaps,
            s.run_id.clone().ok_or_else(storage)?,
            section,
            offset,
        )
        .await?;
    } else {
        let p = selected(snaps, key.clone()).await?;
        hash = p.fingerprint.clone();
        let start = offset as usize;
        let len = match section {
            Section::Steps => p.steps.len(),
            Section::Omissions => p.omissions.len(),
            Section::Unexpected => 0,
        };
        if start > len {
            return Err(error(
                Kind::Invalid,
                "The requested evidence page is outside this review.",
            ));
        }
        let end = (start + 32).min(len);
        next = (end < len).then_some(end as u32);
        items = match section {
            Section::Steps => p.steps[start..end]
                .iter()
                .map(|step| Item {
                    object: step.object.clone(),
                    label: step_label(step),
                    expected: step.effect.clone(),
                    observed: None,
                    matches: None,
                })
                .collect(),
            Section::Omissions => p.omissions[start..end]
                .iter()
                .map(|o| Item {
                    object: o.observation.object.clone(),
                    label: "Omitted difference".into(),
                    expected: o.reason.clone(),
                    observed: None,
                    matches: None,
                })
                .collect(),
            Section::Unexpected => Vec::new(),
        };
    }
    Ok(EvidencePage {
        reference_id: key.0,
        target_id: key.1,
        plan_fingerprint: hash,
        section,
        offset,
        items,
        next_offset: next,
    })
}
