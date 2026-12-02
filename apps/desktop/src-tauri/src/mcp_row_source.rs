//! Bind an Explorer table and each observed row window to the current saved connection.
use crate::{ai_context::source::Source, profiles::Profiles, workbench::Workbench};
use datastratum_core::{AiColumn, McpRowScope};
use datastratum_postgres::row_read;
use std::time::Duration;

type Result<T> = std::result::Result<T, String>;
const CHANGED: &str =
    "The selected PostgreSQL table or its reader privileges changed. Review a fresh row window.";
const WINDOW: &str =
    "Choose one, three or five rows, the bigint primary key and up to two other supported columns.";
const DEADLINE: Duration = Duration::from_secs(5);

pub(crate) struct RowSource {
    pub profile_id: String,
    pub revision: u32,
    source: Source,
    schema: String,
    table: String,
    options: row_read::Options,
}

#[derive(PartialEq, Eq)]
pub(crate) struct BoundPage {
    pub result_json: String,
    pub row_count: u32,
    binding: row_read::Page,
}

pub(crate) type BoundEstimate = row_read::Estimate;

impl RowSource {
    pub(crate) fn identity(&self) -> &datastratum_postgres::administration::Identity {
        &self.source.native
    }

    pub(crate) async fn capture(
        workbench: &Workbench,
        profiles: &Profiles,
        session_id: &str,
        schema: &str,
        table: &str,
        scope_id: &str,
    ) -> Result<(Self, McpRowScope)> {
        if [schema, table]
            .iter()
            .any(|s| s.is_empty() || s.len() > 63 || s.contains('\0'))
        {
            return Err(CHANGED.into());
        }
        let (source, options) = tokio::time::timeout(DEADLINE, async {
            let source = Source::capture(workbench, profiles, session_id).await?;
            let mut live = source.connect(profiles).await?;
            let options =
                row_read::options(&mut live.session, &source.native, schema, table).await?;
            source.check(workbench, profiles).await?;
            Ok::<_, String>((source, options))
        })
        .await
        .map_err(|_| "Reviewing the PostgreSQL row scope exceeded five seconds.")??;
        let view = McpRowScope {
            id: scope_id.to_owned(),
            connection_name: source.target.connection_name.clone(),
            connection_revision: source.target.connection_revision.to_string(),
            database: source.native.database.clone(),
            schema: schema.to_owned(),
            table: table.to_owned(),
            role: row_read::ROLE.to_owned(),
            primary_key: options.key.clone(),
            columns: options
                .columns
                .iter()
                .map(|c| AiColumn {
                    name: c.name.clone(),
                    native_type: c.native_type.clone(),
                    nullable: c.nullable,
                })
                .collect(),
        };
        Ok((
            Self {
                profile_id: source.owner.to_string(),
                revision: source.target.connection_revision,
                source,
                schema: schema.to_owned(),
                table: table.to_owned(),
                options,
            },
            view,
        ))
    }

    pub(crate) async fn page(
        &self,
        workbench: &Workbench,
        profiles: &Profiles,
        columns: &[String],
        after_key: Option<&str>,
        limit: u32,
    ) -> Result<BoundPage> {
        if !matches!(limit, 1 | 3 | 5)
            || !(1..=3).contains(&columns.len())
            || columns[0] != self.options.key
            || columns.iter().enumerate().any(|(i, c)| {
                columns[..i].contains(c)
                    || !self
                        .options
                        .columns
                        .iter()
                        .any(|available| available.name == *c)
            })
        {
            return Err(WINDOW.into());
        }
        let after = after_key
            .map(|s| {
                if s.is_empty() || s.len() > 20 {
                    return Err(WINDOW.to_owned());
                }
                s.parse::<i64>().map_err(|_| WINDOW.to_owned())
            })
            .transpose()?;

        tokio::time::timeout(DEADLINE, async {
            self.source.check(workbench, profiles).await?;
            let mut live = self.source.connect(profiles).await?;
            let mut binding = row_read::page(
                &mut live.session,
                &self.source.native,
                &self.schema,
                &self.table,
                columns,
                after,
                limit as u8,
            )
            .await?;
            if self.options != binding.options {
                return Err(CHANGED.into());
            }
            self.source.check(workbench, profiles).await?;
            Ok(BoundPage {
                result_json: std::mem::take(&mut binding.result_json),
                row_count: u32::from(binding.row_count),
                binding,
            })
        })
        .await
        .map_err(|_| "Reading the PostgreSQL row window exceeded five seconds.")?
    }

    pub(crate) fn session_id(&self) -> &str {
        &self.source.target.session_id
    }

    pub(crate) async fn estimate(
        &self,
        workbench: &Workbench,
        profiles: &Profiles,
        columns: &[String],
        after_key: &str,
    ) -> Result<BoundEstimate> {
        if !(1..=20).contains(&after_key.len()) {
            return Err("Enter a signed bigint boundary.".into());
        }
        let after = after_key
            .parse::<i64>()
            .map_err(|_| "Enter a signed bigint boundary.")?;
        tokio::time::timeout(DEADLINE, async {
            self.source.check(workbench, profiles).await?;
            let mut live = self.source.connect(profiles).await?;
            let estimate = row_read::estimate(
                &mut live.session,
                &self.source.native,
                &self.schema,
                &self.table,
                columns,
                after,
            )
            .await?;
            if self.options != estimate.options {
                return Err(CHANGED.into());
            }
            self.source.check(workbench, profiles).await?;
            Ok(estimate)
        })
        .await
        .map_err(|_| "Estimating the PostgreSQL query exceeded five seconds.")?
    }

    pub(crate) async fn with_authority<T>(
        &self,
        workbench: &Workbench,
        profiles: &Profiles,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.source
            .with_authority(workbench, profiles, action)
            .await
    }
}
