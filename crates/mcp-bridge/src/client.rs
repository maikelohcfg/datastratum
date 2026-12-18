use crate::{
    CatalogTool, ChangeTool, Column, ComparisonTool, Describe, Endpoint, FlushReceipt, Link,
    Notice, Pairing, QueryTool, RowTool, SqlTool, crypto, invalid, local::ClientSocket, wire::*,
};
use std::{io, time::Duration};
use tokio::time::timeout;

pub struct Client {
    socket: ClientSocket,
    retired: Option<String>,
}
pub struct Challenge {
    socket: ClientSocket,
    offer: Offer,
    proof: String,
}
impl Challenge {
    pub async fn begin(
        endpoint: &Endpoint,
        label: String,
        client: Option<String>,
    ) -> io::Result<Self> {
        Self::begin_with(&Link::from(endpoint.clone()), label, client).await
    }
    /// As `begin`, over any link to the desktop.
    pub async fn begin_with(
        link: &Link,
        label: String,
        client: Option<String>,
    ) -> io::Result<Self> {
        timeout(Duration::from_secs(5), async {
            let socket = link.connect().await?;
            let key = crypto::key()?;
            let hello = Hello {
                label,
                client,
                key: crypto::pubkey(&key),
                nonce: crypto::nonce::<32>()?,
            };
            write(&socket, &hello).await?;
            let offer: Offer = recv(&socket).await?;
            crypto::verify_host(&offer, &hello)?;
            let proof = crypto::sign(&key, "bridge", &offer.challenge);
            Ok(Self {
                socket,
                offer,
                proof,
            })
        })
        .await?
    }
    pub fn message(&self) -> &str {
        &self.offer.challenge
    }
    pub async fn prove(self, client: Option<String>) -> io::Result<(Client, Pairing)> {
        timeout(Duration::from_secs(5), async {
            write(
                &self.socket,
                &Proof {
                    bridge: self.proof,
                    client,
                },
            )
            .await?;
            match recv(&self.socket).await? {
                Reply::Opened(pairing) => Ok((
                    Client {
                        socket: self.socket,
                        retired: None,
                    },
                    pairing,
                )),
                _ => Err(crate::private()),
            }
        })
        .await?
    }
}
impl Client {
    pub async fn call(
        &mut self,
        request: Option<Describe>,
    ) -> io::Result<Result<Vec<Column>, String>> {
        let request = request.map(Request::Describe).unwrap_or(Request::Denied);
        match self.exchange(request).await? {
            Ok(Reply::Columns(cols)) if cols.len() <= 3 => Ok(Ok(cols)),
            Err(code) => Ok(Err(code)),
            _ => Err(invalid()),
        }
    }

    pub async fn comparison(
        &mut self,
        request: ComparisonTool,
    ) -> io::Result<Result<String, String>> {
        match self.exchange(Request::Comparison(request)).await? {
            Ok(Reply::Comparison(result)) if result.get().len() <= 4096 => {
                Ok(Ok(result.get().to_owned()))
            }
            Err(code) => Ok(Err(code)),
            _ => Err(invalid()),
        }
    }

    pub async fn assistant(
        &mut self,
        request: crate::AssistantTool,
    ) -> io::Result<Result<String, String>> {
        match self.exchange(Request::Assistant(request)).await? {
            Ok(Reply::Assistant(raw)) if raw.get().len() <= crate::MAX_ASSISTANT_RESPONSE => {
                Ok(Ok(raw.get().to_owned()))
            }
            Err(code) => Ok(Err(code)),
            _ => Err(invalid()),
        }
    }

    pub async fn catalog(&mut self, request: CatalogTool) -> io::Result<Result<String, String>> {
        match self.exchange(Request::Catalog(request)).await? {
            Ok(Reply::Catalog(raw)) if raw.get().len() <= crate::MAX_ASSISTANT_RESPONSE => {
                Ok(Ok(raw.get().to_owned()))
            }
            Err(code) => Ok(Err(code)),
            _ => Err(invalid()),
        }
    }
    pub async fn row(&mut self, request: RowTool) -> io::Result<Result<String, String>> {
        match self.exchange(Request::Row(request)).await? {
            Ok(Reply::Row(raw)) if raw.get().len() <= 4096 => Ok(Ok(raw.get().to_owned())),
            Err(code) => Ok(Err(code)),
            _ => Err(invalid()),
        }
    }
    pub async fn change(&mut self, request: ChangeTool) -> io::Result<Result<String, String>> {
        match self.exchange(Request::Change(request)).await? {
            Ok(Reply::Change(raw)) if raw.get().len() <= 4096 => Ok(Ok(raw.get().to_owned())),
            Err(code) => Ok(Err(code)),
            _ => Err(invalid()),
        }
    }
    pub async fn query(&mut self, request: QueryTool) -> io::Result<Result<String, String>> {
        match self.exchange(Request::Query(request)).await? {
            Ok(Reply::Query(raw)) if raw.get().len() <= 4096 => Ok(Ok(raw.get().to_owned())),
            Err(code) => Ok(Err(code)),
            _ => Err(invalid()),
        }
    }
    /// Submitted SQL, its reviewed result or the client's own grant list.
    pub async fn sql(&mut self, request: SqlTool) -> io::Result<Result<String, String>> {
        match self.exchange(Request::Sql(request)).await? {
            Ok(Reply::Sql(raw)) if raw.get().starts_with('{') => Ok(Ok(raw.get().to_owned())),
            Err(code) => Ok(Err(code)),
            _ => Err(invalid()),
        }
    }
    /// Ask for, or keep, this session's single pending pairing request. It
    /// returns at once; the decision arrives later through `notice`.
    pub async fn request_pairing(&mut self) -> io::Result<Result<(), String>> {
        match self.exchange(Request::Pair).await? {
            Ok(Reply::PairingPending) => Ok(Ok(())),
            Err(code) => Ok(Err(code)),
            _ => Err(invalid()),
        }
    }
    /// Wait for the desktop's next instruction about the pending request. Only
    /// valid while a request is pending and nothing else is sent.
    pub async fn notice(&mut self) -> io::Result<Notice> {
        if self.retired.is_some() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        match recv(&self.socket).await? {
            Reply::Notice(Notice::Show(code))
                if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) =>
            {
                Ok(Notice::Show(code))
            }
            Reply::Notice(Notice::Ended(reason)) if valid_reason(&reason) => {
                Ok(Notice::Ended(reason))
            }
            Reply::Notice(notice @ (Notice::Hide | Notice::Approved)) => Ok(notice),
            Reply::Retired(code) if valid_reason(&code) => {
                self.retired = Some(code);
                Err(io::ErrorKind::ConnectionAborted.into())
            }
            _ => Err(invalid()),
        }
    }
    pub async fn confirm_row_stdout(&mut self, grant: String) -> io::Result<()> {
        self.confirm_stdout(FlushReceipt::Row(grant)).await
    }
    pub async fn confirm_stdout(&mut self, receipt: FlushReceipt) -> io::Result<()> {
        let request = match receipt {
            FlushReceipt::Row(grant) => Request::RowFlushed(grant),
            other => Request::Flushed(other),
        };
        match self.exchange(request).await? {
            Ok(Reply::RowRecorded) | Err(_) => Ok(()),
            _ => Err(invalid()),
        }
    }
    async fn exchange(&mut self, request: Request) -> io::Result<Result<Reply, String>> {
        if let Some(code) = &self.retired {
            return Ok(Err(code.clone()));
        }
        let wait = match &request {
            Request::Assistant(_)
            | Request::Comparison(_)
            | Request::Query(QueryTool::Open { .. }) => 65,
            Request::Sql(SqlTool::Execute { .. } | SqlTool::Explain { .. }) => 80,
            Request::Sql(SqlTool::Result { .. }) => crate::delivery::SQL_RESULT_FETCH_SECONDS + 5,
            _ => 20,
        };
        let reply = match write_within(&self.socket, &request, MAX_SESSION_FRAME).await {
            Ok(()) => {
                timeout(
                    Duration::from_secs(wait),
                    recv_within(&self.socket, MAX_SESSION_FRAME),
                )
                .await??
            }
            Err(write_error) => {
                // An idle peer may already have sent its terminal reason and closed the
                // stream. Recover only that terminal frame, never an uncorrelated result.
                match timeout(Duration::from_millis(250), recv(&self.socket)).await {
                    Ok(Ok(terminal @ Reply::Retired(_))) => terminal,
                    _ => return Err(write_error),
                }
            }
        };
        match reply {
            value @ (Reply::Columns(_)
            | Reply::Catalog(_)
            | Reply::Assistant(_)
            | Reply::Comparison(_)
            | Reply::Row(_)
            | Reply::Query(_)
            | Reply::Change(_)
            | Reply::Sql(_)
            | Reply::PairingPending
            | Reply::RowRecorded) => Ok(Ok(value)),
            Reply::Denied(code) if valid_reason(&code) => Ok(Err(code)),
            Reply::Retired(code) if valid_reason(&code) => {
                self.retired = Some(code.clone());
                Ok(Err(code))
            }
            _ => Err(invalid()),
        }
    }
}
fn valid_reason(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}
