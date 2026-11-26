use crate::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use zeroize::Zeroizing;

pub(super) trait Socket: AsyncRead + AsyncWrite + Send + Sync + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Sync + Unpin> Socket for T {}

pub(super) struct Wire(BufReader<Box<dyn Socket>>);
pub(super) type SharedWire = std::sync::Arc<tokio::sync::Mutex<Option<Wire>>>;

pub(super) enum Header {
    Array(u64),
    Bulk(u64),
    NullArray,
    NullBulk,
    Text(Vec<u8>),
    Integer(i64),
    Failure(String),
}

impl Wire {
    pub(super) fn new(socket: impl Socket + 'static) -> Self {
        Self(BufReader::with_capacity(4096, Box::new(socket)))
    }

    pub(super) async fn send(&mut self, args: &[&[u8]]) -> Result<(), Error> {
        // A single bounded frame preserves every key/password byte. Wipe the
        // temporary command even when writing AUTH is interrupted.
        let capacity = 24 + args.iter().map(|arg| arg.len() + 24).sum::<usize>();
        let mut frame = Zeroizing::new(Vec::with_capacity(capacity));
        frame.extend_from_slice(format!("*{}\r\n", args.len()).as_bytes());
        for arg in args {
            frame.extend_from_slice(format!("${}\r\n", arg.len()).as_bytes());
            frame.extend_from_slice(arg);
            frame.extend_from_slice(b"\r\n");
        }
        let out = self.0.get_mut();
        out.write_all(&frame).await.map_err(|_| Error::Connection)?;
        out.flush().await.map_err(|_| Error::Connection)
    }

    // read_until() grows until a terminator arrives. Enforce the limit on the
    // bytes actually read, including on errors and before allocating a body.
    async fn line(&mut self, limit: usize) -> Result<Vec<u8>, Error> {
        let mut line = Vec::new();
        loop {
            let buffer = self.0.fill_buf().await.map_err(|_| Error::Connection)?;
            if buffer.is_empty() {
                return Err(Error::Connection);
            }
            let end = buffer.iter().position(|b| *b == b'\n');
            let length = end.unwrap_or(buffer.len());
            if line.len() + length > limit + 1 {
                return Err(Error::Protocol);
            }
            line.extend_from_slice(&buffer[..length]);
            self.0.consume(length + usize::from(end.is_some()));
            if end.is_some() {
                if line.pop() != Some(b'\r') || line.contains(&b'\r') {
                    return Err(Error::Protocol);
                }
                return Ok(line);
            }
        }
    }

    pub(super) async fn header(&mut self) -> Result<Header, Error> {
        let kind = self.0.read_u8().await.map_err(|_| Error::Connection)?;
        let limit = match kind {
            b'*' | b'$' | b':' => 20,
            b'+' => 128,
            b'-' => 2048,
            _ => return Err(Error::Protocol),
        };
        let line = self.line(limit).await?;
        match kind {
            b'*' if line == b"-1" => Ok(Header::NullArray),
            b'$' if line == b"-1" => Ok(Header::NullBulk),
            b'*' => Ok(Header::Array(unsigned(&line)?)),
            b'$' => Ok(Header::Bulk(unsigned(&line)?)),
            b':' => {
                let literal = std::str::from_utf8(&line).map_err(|_| Error::Protocol)?;
                let integer = literal.parse::<i64>().map_err(|_| Error::Protocol)?;
                if integer.to_string() != literal {
                    return Err(Error::Protocol);
                }
                Ok(Header::Integer(integer))
            }
            b'+' => Ok(Header::Text(line)),
            b'-' => {
                let code = line.split(|b| *b == b' ').next().ok_or(Error::Protocol)?;
                if code.is_empty()
                    || code.len() > 32
                    || !code[0].is_ascii_uppercase()
                    || !code
                        .iter()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
                {
                    return Err(Error::Protocol);
                }
                Ok(Header::Failure(
                    String::from_utf8(code.to_vec()).map_err(|_| Error::Protocol)?,
                ))
            }
            _ => unreachable!(),
        }
    }

    pub(super) async fn body(&mut self, length: u64, limit: usize) -> Result<Vec<u8>, Error> {
        let length = usize::try_from(length)
            .ok()
            .filter(|n| *n <= limit)
            .ok_or(Error::Protocol)?;
        let mut data = vec![0; length];
        self.0
            .read_exact(&mut data)
            .await
            .map_err(|_| Error::Connection)?;
        self.bulk_end().await?;
        Ok(data)
    }

    pub(super) async fn discard_body(&mut self, mut length: usize) -> Result<(), Error> {
        while length > 0 {
            let available = self.0.fill_buf().await.map_err(|_| Error::Connection)?;
            if available.is_empty() {
                return Err(Error::Connection);
            }
            let take = length.min(available.len());
            self.0.consume(take);
            length -= take;
        }
        self.bulk_end().await
    }

    async fn bulk_end(&mut self) -> Result<(), Error> {
        let mut end = [0; 2];
        self.0
            .read_exact(&mut end)
            .await
            .map_err(|_| Error::Connection)?;
        if end != *b"\r\n" {
            return Err(Error::Protocol);
        }
        Ok(())
    }

    pub(super) async fn reply(
        &mut self,
        name: &'static str,
        args: &[&[u8]],
    ) -> Result<Header, Error> {
        self.send(args).await?;
        match self.header().await? {
            Header::Failure(code) => Err(Error::Server {
                command: name,
                code,
            }),
            value => Ok(value),
        }
    }
}

pub(super) fn unsigned(bytes: &[u8]) -> Result<u64, Error> {
    if bytes.is_empty() || bytes.len() > 20 || !bytes.iter().all(u8::is_ascii_digit) {
        return Err(Error::Protocol);
    }
    std::str::from_utf8(bytes)
        .map_err(|_| Error::Protocol)?
        .parse()
        .map_err(|_| Error::Protocol)
}
