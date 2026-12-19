//! Handshake I/O uses the same input owner as post-handshake reads.

use futures::future::poll_fn;
use std::io;
use tokio::io::AsyncWriteExt;

use super::CryptoTlsStream;
use crate::vendor::async_stream::AsyncStream;

pub(super) async fn perform_crypto_handshake<IO: AsyncStream>(
    stream: &mut CryptoTlsStream<IO>,
) -> io::Result<()> {
    while stream.session.is_handshaking() {
        stream.flush().await?;
        if !stream.session.is_handshaking() {
            break;
        }
        if !stream.session.wants_read() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "TLS handshake stalled: neither wants_read nor wants_write",
            ));
        }

        // Any successfully consumed record is progress, regardless of fragmentation.
        // The caller's setup deadline bounds the handshake, not a record count.
        match poll_fn(|cx| stream.poll_receive_tls(cx)).await {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "EOF during TLS handshake",
                ));
            }
            Ok(_) => {}
            Err(error) => {
                let _ = stream.flush().await;
                return Err(error);
            }
        }
    }
    stream.flush().await
}

