use super::{
    Error, Header, IO_DEADLINE, KEY_BYTES, KeyConnection, KeyScan, VALUE_BYTES, Wire, timeout,
};

#[derive(Debug, Eq, PartialEq)]
pub enum HashValue {
    Bytes(Vec<u8>),
    Nil,
    Oversize(u64),
}

impl KeyConnection {
    /// A field-only cursor for one binary hash key. Each next() issues one
    /// HSCAN NOVALUES. Rejection ends this iteration without a fallback.
    pub async fn hash_scan(&self, key: &[u8]) -> Result<KeyScan, Error> {
        if key.len() > KEY_BYTES {
            return Err(Error::InvalidKey);
        }
        Ok(self.scan().await?.for_hash(key))
    }

    /// Read exactly one field. A nil bulk cannot distinguish a missing field
    /// from a missing parent. An oversized bulk exposes just its declared size.
    pub async fn hash_value(&self, key: &[u8], field: &[u8]) -> Result<HashValue, Error> {
        if key.len() > KEY_BYTES || field.len() > KEY_BYTES {
            return Err(Error::InvalidKey);
        }
        let flight = self.session.start()?;
        let shared = !self.identity_verified();
        let result = timeout(IO_DEADLINE, async {
            if !shared {
                let mut wire = self.same_server_socket().await?;
                return read(&mut wire, key, field).await;
            }
            let mut socket = self.inspector.lock().await;
            let mut wire = socket.take().ok_or(Error::SessionEnded)?;
            let result = read(&mut wire, key, field).await;
            let aligned = match &result {
                Ok(HashValue::Oversize(_)) => false,
                Ok(_) => true,
                Err(error) => !error.session_lost(),
            };
            if aligned {
                *socket = Some(wire);
            }
            result
        })
        .await
        .unwrap_or(Err(Error::TimedOut));
        let value = flight.finish(result)?;
        if shared && matches!(value, HashValue::Oversize(_)) {
            self.session.end();
        }
        Ok(value)
    }
}

async fn read(wire: &mut Wire, key: &[u8], field: &[u8]) -> Result<HashValue, Error> {
    match wire.reply("HGET", &[b"HGET", key, field]).await? {
        Header::NullBulk => Ok(HashValue::Nil),
        Header::Bulk(size) if size > VALUE_BYTES as u64 => Ok(HashValue::Oversize(size)),
        Header::Bulk(size) => Ok(HashValue::Bytes(wire.body(size, VALUE_BYTES).await?)),
        _ => Err(Error::Protocol),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn read_keeps_the_full_bulk_length_without_waiting_for_any_body_bytes() {
        let (client, mut server) = tokio::io::duplex(512);
        let driver =
            tokio::spawn(async move { read(&mut Wire::new(client), b"\x00\xff", b"").await });
        let expected = b"*3\r\n$4\r\nHGET\r\n$2\r\n\x00\xff\r\n$0\r\n\r\n";
        let mut frame = vec![0; expected.len()];
        server.read_exact(&mut frame).await.unwrap();
        assert_eq!(frame, expected);
        server
            .write_all(b"$18446744073709551615\r\n")
            .await
            .unwrap();
        assert_eq!(
            timeout(std::time::Duration::from_secs(1), driver)
                .await
                .unwrap()
                .unwrap(),
            Ok(HashValue::Oversize(u64::MAX))
        );
        assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
    }
}
