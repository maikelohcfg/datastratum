use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// The fixture drops only the COMMIT acknowledgement. A separate session
/// observes the actual stored row after the writer loses its connection.
pub async fn drop_commit_reply(listener: TcpListener, fixture_port: u16) -> std::io::Result<()> {
    let (client, _) = listener.accept().await?;
    let upstream = TcpStream::connect(("127.0.0.1", fixture_port)).await?;
    let (mut requests, mut replies) = client.into_split();
    let (mut source, mut destination) = upstream.into_split();
    let forward_requests = tokio::io::copy(&mut requests, &mut destination);
    let reply_until_commit = async {
        loop {
            let mut header = [0; 5];
            source.read_exact(&mut header).await?;
            let len = u32::from_be_bytes(header[1..5].try_into().unwrap()) as usize;
            assert!((4..=8 * 1024 * 1024).contains(&len));
            let mut body = vec![0; len - 4];
            source.read_exact(&mut body).await?;
            if header[0] == b'C' && body == b"COMMIT\0" {
                return Ok(());
            }
            replies.write_all(&header).await?;
            replies.write_all(&body).await?;
        }
    };
    tokio::select! {
        result = reply_until_commit => result,
        result = forward_requests => { result?; Err(std::io::Error::other("client closed before the fixture observed COMMIT")) }
    }
}
