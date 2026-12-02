use crate::artifacts::{Result, print};
use clap::Subcommand;
use datastratum_sqlserver::{Connect, Limits, Session};
use std::path::PathBuf;
use tokio::sync::watch;

#[derive(Subcommand)]
pub enum Command {
    /// Inspect authenticated session identity and SQL Server version.
    Test,
    /// Browse visible tables and views by native object ID.
    Objects {
        #[arg(long, default_value_t = 0)]
        after: i32,
        #[arg(long, default_value_t = 100)]
        limit: u16,
    },
    /// Read native column types of a catalog object.
    Columns {
        #[arg(long)]
        object: i32,
    },
    /// Execute the selected file, including GO-delimited batches, on one fresh session.
    Query {
        #[arg(long)]
        file: PathBuf,
    },
}

pub async fn run(command: Command) -> Result<()> {
    let result = execute(command).await;
    if let Err(error) = &result
        && let Some(native) = error.downcast_ref::<datastratum_sqlserver::Error>()
    {
        print(native)?;
    }
    result
}

async fn execute(command: Command) -> Result<()> {
    let mut session = Session::connect(Connect::from_environment()?).await?;
    match command {
        Command::Test => print(session.identity()),
        Command::Objects { after, limit } => print(&session.objects(after, limit).await?),
        Command::Columns { object } => print(&session.columns(object).await?),
        Command::Query { file } => {
            let bytes = crate::artifacts::read_regular(&file, datastratum_sql_text::MAX_SQL_BYTES)?;
            let sql = std::str::from_utf8(&bytes)?;
            let sql = sql.strip_prefix('\u{feff}').unwrap_or(sql);
            let (cancel, signal) = watch::channel(false);
            let interrupt = tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    let _ = cancel.send(true);
                }
            });
            let batch = session.execute(sql, Limits::default(), signal).await;
            interrupt.abort();
            match batch {
                Ok(batch) => {
                    print(&batch)?;
                    if batch.transaction.depth != 0 {
                        return Err(
                            "The file ended with an open transaction. Disconnecting rolls it back."
                                .into(),
                        );
                    }
                    Ok(())
                }
                Err(error) => Err(error.into()),
            }
        }
    }
}
