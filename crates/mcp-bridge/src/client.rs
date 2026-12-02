use crate::{Column, Describe, Endpoint, Pairing, crypto, invalid, local::ClientSocket, wire::*};
use std::{io, time::Duration};
use tokio::time::timeout;

pub struct Client(ClientSocket);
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
                Reply::Opened(pairing) => Ok((Client(self.socket), pairing)),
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
        write(&self.0, &request).await?;
        match timeout(Duration::from_secs(20), recv(&self.0)).await?? {
            Reply::Columns(cols) if cols.len() <= 3 => Ok(Ok(cols)),
            Reply::Denied(code)
                if code.len() <= 64
                    && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') =>
            {
                Ok(Err(code))
            }
            _ => Err(invalid()),
        }
    }
}
