use clap::{Args, Subcommand};
use datastratum_activity::Actor;
use datastratum_application::{
    Activity,
    connection::ConnectionMode,
    mongo::{BrowseRequest, BrowseSession, connection_from_environment},
};
use datastratum_core::{
    MONGO_MAX_FILTER_BYTES, MONGO_MAX_PAGE_ROWS, MongoEqualityFilter, MongoPageEnd, MongoReadPage,
};
use std::{
    error::Error,
    io::{self, Read, Write},
};
use uuid::Uuid;

#[derive(Subcommand)]
pub enum Command {
    /// List ordinary collections visible to this account.
    Collections(Paging),
    /// Browse one collection in ascending _id order.
    Find {
        collection: String,
        #[command(flatten)]
        paging: Paging,
        /// Literal top-level BSON field name for an exact typed equality filter.
        #[arg(long, requires = "value_stdin")]
        field: Option<String>,
        /// Read the filter's canonical Extended JSON scalar from standard input.
        #[arg(long, requires = "field")]
        value_stdin: bool,
    },
}

#[derive(Args)]
pub struct Paging {
    /// Maximum entries in one page. The byte limit may end a page earlier.
    #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u16).range(1..=i64::from(MONGO_MAX_PAGE_ROWS)))]
    limit: u16,
    /// Maximum number of pages to emit on this live cursor.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u16).range(1..))]
    pages: u16,
}

fn filter_from_stdin(field: String) -> Result<MongoEqualityFilter, Box<dyn Error>> {
    let mut bytes = Vec::new();
    io::stdin()
        .take(MONGO_MAX_FILTER_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MONGO_MAX_FILTER_BYTES {
        return Err("MongoDB filter exceeds 8 KiB".into());
    }
    let value_ejson = String::from_utf8(bytes).map_err(|_| "MongoDB filter requires UTF-8 text")?;
    Ok(MongoEqualityFilter { field, value_ejson })
}

pub async fn run(
    command: Command,
    mode: ConnectionMode,
    identity: Uuid,
    activity: Activity,
) -> Result<(), Box<dyn Error>> {
    let (request, paging) = match command {
        Command::Collections(paging) => (BrowseRequest::Collections, paging),
        Command::Find {
            collection,
            field,
            paging,
            ..
        } => {
            let filter = field.map(filter_from_stdin).transpose()?;
            (BrowseRequest::Documents { collection, filter }, paging)
        }
    };
    let connection = connection_from_environment(mode, identity)?;
    let result = match connection.browse(request, activity).await {
        Ok(mut session) => {
            let result = write_pages(&mut session, paging).await;
            let closed = session.close().await;
            result.and(closed.map_err(Into::into))
        }
        Err(error) => Err(error.into()),
    };
    let closed = connection.close().await;
    result?;
    Ok(closed?)
}

async fn write_pages(session: &mut BrowseSession, paging: Paging) -> Result<(), Box<dyn Error>> {
    for _ in 0..paging.pages {
        let response = session.page(Actor::Cli, paging.limit).await?;
        {
            let mut out = io::stdout().lock();
            serde_json::to_writer(&mut out, &response)?;
            out.write_all(b"\n")?;
            out.flush()?;
        }
        match response.page {
            MongoReadPage::Collections(page) if !page.has_more => break,
            MongoReadPage::Documents(page) => match page.end {
                MongoPageEnd::Exhausted => break,
                MongoPageEnd::More => (),
                MongoPageEnd::DocumentTooLarge => {
                    return Err("browsing stopped at a document that exceeds the read limit".into());
                }
                MongoPageEnd::Unrepresentable => {
                    return Err(
                        "browsing stopped at a document that could not be represented exactly"
                            .into(),
                    );
                }
            },
            MongoReadPage::Collections(_) => (),
        }
    }
    Ok(())
}
