use clap::{Args, Parser, Subcommand};
use datastratum_activity::{Actor, Journal};
use datastratum_application::connection::{ConnectionMode, connect_from_environment};
use datastratum_application::{Activity, MetadataSession};
use std::{
    error::Error,
    fs,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};
use uuid::Uuid;

#[derive(Parser)]
#[command(
    version,
    about = "Inspect database metadata using DataStratum's native application services"
)]
struct Cli {
    /// Directory for DataStratum's private local activity database.
    #[arg(long, global = true)]
    state_dir: Option<PathBuf>,
    /// Stable profile identity. An explicit environment connection defaults to a fresh identity.
    #[arg(long, global = true)]
    connection_id: Option<Uuid>,
    /// Permit plaintext only on the dedicated loopback development fixture.
    #[cfg(feature = "fixtures")]
    #[arg(long, global = true)]
    fixture: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Test connectivity and read accessible native metadata.
    Connections {
        #[command(subcommand)]
        command: ConnectionCommand,
    },
    /// Inspect native database objects.
    Schema {
        #[command(subcommand)]
        command: SchemaCommand,
    },
}

#[derive(Subcommand)]
enum ConnectionCommand {
    Test,
}

#[derive(Subcommand)]
enum SchemaCommand {
    Objects(Objects),
}

#[derive(Args)]
struct Objects {
    #[arg(long, default_value = "public")]
    schema: String,
    #[arg(long)]
    after: Option<String>,
    #[arg(long, default_value_t=100,value_parser=clap::value_parser!(u16).range(1..=500))]
    limit: u16,
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), Box<dyn Error>> {
    let directory = cli
        .state_dir
        .or_else(|| dirs::data_local_dir().map(|p| p.join("org.datastratum.desktop")))
        .ok_or("choose a private --state-dir")?;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&directory)?;
    let journal = Journal::open(&directory.join("activity.sqlite"))?;
    #[cfg(feature = "fixtures")]
    let mode = if cli.fixture {
        ConnectionMode::LoopbackFixture
    } else {
        ConnectionMode::VerifiedTls
    };
    #[cfg(not(feature = "fixtures"))]
    let mode = ConnectionMode::VerifiedTls;
    let (native, _endpoint) = connect_from_environment(mode).await?;
    let mut session = MetadataSession::new(
        native,
        cli.connection_id.unwrap_or_else(Uuid::new_v4),
        1,
        Activity::new(journal),
    )
    .await?;
    let operation = metadata(&mut session, cli.command).await;
    let closed = session.close().await;
    let output = operation?;
    closed?;
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &output)?;
    stdout.write_all(b"\n")?;
    Ok(())
}

async fn metadata(
    session: &mut MetadataSession,
    command: Command,
) -> Result<serde_json::Value, Box<dyn Error>> {
    Ok(match command {
        Command::Connections {
            command: ConnectionCommand::Test,
        } => {
            let page = session.list(Actor::Cli, "pg_catalog", None, 1).await?;
            serde_json::json!({"connected":true,"context":page.context})
        }
        Command::Schema {
            command: SchemaCommand::Objects(req),
        } => serde_json::to_value(
            session
                .list(Actor::Cli, &req.schema, req.after.as_deref(), req.limit)
                .await?,
        )?,
    })
}
