use crate::{Column, Describe, Endpoint, Pairing, crypto, invalid, local::ClientSocket, wire::*};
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
        timeout(Duration::from_secs(5), async {
            let socket = endpoint.connect().await?;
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
        if let Some(code) = &self.retired {
            return Ok(Err(code.clone()));
        }
        let request = request.map(Request::Describe).unwrap_or(Request::Denied);
        let reply = match write(&self.socket, &request).await {
            Ok(()) => timeout(Duration::from_secs(20), recv(&self.socket)).await??,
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
            Reply::Columns(cols) if cols.len() <= 3 => Ok(Ok(cols)),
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
