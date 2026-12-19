use tokio::io::AsyncWriteExt;

use crate::vendor::async_stream::AsyncShutdownMessageExt;

pub(crate) const SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
pub(crate) const STREAM_SETUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

pub(crate) async fn shutdown_stream<T: AsyncWriteExt + Unpin + ?Sized>(stream: &mut T) {
    let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, stream.shutdown()).await;
}

pub(crate) async fn shutdown_stream_pair<
    A: crate::vendor::async_stream::AsyncStream + ?Sized,
    B: crate::vendor::async_stream::AsyncStream + ?Sized,
>(
    a: &mut A,
    b: &mut B,
) {
    let a_flow = a.flow().cloned();
    let b_flow = b.flow().cloned();
    crate::vendor::control::tracked_stream::finish_shutdown(a_flow.as_deref(), b_flow.as_deref(), async {
        futures::join!(shutdown_stream(a), shutdown_stream(b));
    })
    .await;
}

pub(crate) async fn shutdown_message_stream<T: AsyncShutdownMessageExt + Unpin + ?Sized>(
    stream: &mut T,
) {
    let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, stream.shutdown_message()).await;
}

pub(crate) async fn timeout_stream_setup<T>(
    future: impl std::future::Future<Output = std::io::Result<T>>,
) -> std::io::Result<T> {
    tokio::time::timeout(STREAM_SETUP_TIMEOUT, future)
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "stream setup timed out"))?
}

#[inline]
pub fn allocate_vec(len: usize) -> Vec<u8> {
    vec![0; len]
}

// a cancellable alternative to AsyncWriteExt::write_all
#[inline]
pub async fn write_all<T: AsyncWriteExt + Unpin>(
    stream: &mut T,
    buf: &[u8],
) -> std::io::Result<()> {
    let mut i = 0;
    let n = buf.len();
    while i < n {
        let n = stream.write(&buf[i..]).await?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        i += n;
    }
    Ok(())
}

