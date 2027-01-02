//! Shows a streaming worker whether its client is still accepting the response, so that
//! [`stream_pin`](crate::stream_pin) can tell a slow client from a paused one.
//!
//! The pieces of a body that the connection has taken are not enough: a taken piece waits in
//! the connection's buffer, and the kernel reports a socket writable again only once a large
//! part of its send buffer has drained, which can be minutes apart for a slow client. So
//! [`serve`](crate::serve) counts the bytes each socket accepts, and an observer makes the
//! connection offer its waiting bytes to the kernel directly, which takes them as soon as the
//! client has acknowledged any.

use std::io::{self, IoSlice};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::task::{ready, Context, Poll};

use axum::response::Response;
use futures_util::task::AtomicWaker;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

/// What the client of one streamed response has accepted so far.
#[derive(Default)]
pub(crate) struct ClientProgress {
    /// Pieces of the body the connection has taken: all there is to see over HTTP/3 and when an
    /// embedder serves the router without [`serve`](crate::serve).
    pieces: AtomicUsize,
    socket: OnceLock<Arc<SocketProgress>>,
}

impl ClientProgress {
    pub(crate) fn piece_taken(&self) {
        self.pieces.fetch_add(1, Relaxed);
    }

    /// A number that changes whenever the client has accepted more. It covers the whole
    /// connection, so another response on the same HTTP/2 connection counts too.
    pub(crate) fn observe(&self) -> usize {
        let socket = self.socket.get().map_or(0, |socket| socket.observe());
        self.pieces.load(Relaxed).wrapping_add(socket)
    }

    /// Connects the progress a streamed response carries to the socket it is sent over.
    pub(crate) fn attach(mut response: Response, socket: &Arc<SocketProgress>) -> Response {
        if let Some(progress) = response.extensions_mut().remove::<Arc<ClientProgress>>() {
            let _ = progress.socket.set(Arc::clone(socket));
        }
        response
    }
}

/// The bytes one socket has accepted.
#[derive(Default)]
pub(crate) struct SocketProgress {
    written: AtomicUsize,
    /// Set by an observer: the next write that would wait is tried on the socket itself.
    probe: AtomicBool,
    writer: AtomicWaker,
}

impl SocketProgress {
    fn observe(&self) -> usize {
        self.probe.store(true, Relaxed);
        self.writer.wake();
        self.written.load(Relaxed)
    }
}

/// An accepted connection that records what its socket accepts.
pub(crate) struct ObservedStream {
    stream: TcpStream,
    progress: Arc<SocketProgress>,
}

impl ObservedStream {
    pub(crate) fn new(stream: TcpStream) -> (Self, Arc<SocketProgress>) {
        let progress = Arc::<SocketProgress>::default();
        let observed = Self {
            stream,
            progress: Arc::clone(&progress),
        };
        (observed, progress)
    }

    /// Counts what a write was able to send, after trying again for a waiting observer.
    fn record(
        &self,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
        mut sent: Poll<io::Result<usize>>,
    ) -> Poll<io::Result<usize>> {
        if sent.is_pending() {
            self.progress.writer.register(cx.waker());
            if self.progress.probe.swap(false, Relaxed) {
                sent = send_now(&self.stream, bufs);
            }
        }
        let sent = ready!(sent)?;
        self.progress.written.fetch_add(sent, Relaxed);
        Poll::Ready(Ok(sent))
    }
}

/// Writes to the socket without waiting for tokio to see it become writable. The kernel accepts
/// bytes as soon as its send buffer has any room, long before it signals that.
#[cfg(unix)]
fn send_now(stream: &TcpStream, bufs: &[IoSlice<'_>]) -> Poll<io::Result<usize>> {
    use std::os::fd::AsFd;
    let Ok(socket) = stream.as_fd().try_clone_to_owned() else {
        return Poll::Pending; // Out of descriptors: tokio still reports the usual signal.
    };
    match io::Write::write_vectored(&mut std::net::TcpStream::from(socket), bufs) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Poll::Pending
        }
        sent => Poll::Ready(sent),
    }
}

/// Without this, progress is seen when the socket signals that it is writable.
#[cfg(not(unix))]
fn send_now(_: &TcpStream, _: &[IoSlice<'_>]) -> Poll<io::Result<usize>> {
    Poll::Pending
}

impl AsyncWrite for ObservedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let sent = Pin::new(&mut self.stream).poll_write(cx, buf);
        self.record(cx, &[IoSlice::new(buf)], sent)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let sent = Pin::new(&mut self.stream).poll_write_vectored(cx, bufs);
        self.record(cx, bufs, sent)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

impl AsyncRead for ObservedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn connected() -> (TcpStream, ObservedStream, Arc<SocketProgress>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let connect = TcpStream::connect(listener.local_addr().unwrap());
        let (client, accepted) = tokio::join!(connect, listener.accept());
        let (stream, progress) = ObservedStream::new(accepted.unwrap().0);
        (client.unwrap(), stream, progress)
    }

    /// The observed connection is an ordinary one, and what it accepts is counted to the byte.
    #[tokio::test]
    async fn an_observed_connection_carries_and_counts_what_is_written() {
        let (mut client, mut stream, progress) = connected().await;
        assert!(stream.is_write_vectored());
        assert_eq!(stream.write(b"ab").await.unwrap(), 2);
        assert_eq!(progress.observe(), 2);
        let parts = [IoSlice::new(b"cde"), IoSlice::new(b"fghi")];
        assert_eq!(stream.write_vectored(&parts).await.unwrap(), 7);
        assert_eq!(progress.observe(), 9);
        stream.flush().await.unwrap();

        // Ended in one direction only: the client sees the end, and can still send.
        stream.shutdown().await.unwrap();
        let mut received = String::new();
        client.read_to_string(&mut received).await.unwrap();
        assert_eq!(received, "abcdefghi");
        client.write_all(b"back").await.unwrap();
        let mut back = [0; 4];
        stream.read_exact(&mut back).await.unwrap();
        assert_eq!(&back, b"back");
        assert_eq!(progress.observe(), 9, "reading is not progress of the client");
    }

    /// A write to a full socket waits, and one to a client that is gone fails, also when an
    /// observer has asked for a direct attempt.
    #[tokio::test]
    async fn a_direct_attempt_waits_on_a_full_socket_and_reports_a_lost_client() {
        let (client, mut stream, progress) = connected().await;
        let data = vec![0; 1 << 20];
        let write = |stream: &mut ObservedStream, cx: &mut Context<'_>| {
            Pin::new(stream).poll_write(cx, &data)
        };
        std::future::poll_fn(|cx| {
            // Until the socket is full. Then ask for the direct attempt, which finds it full too.
            while write(&mut stream, cx).is_ready() {}
            progress.observe();
            assert!(progress.probe.load(Relaxed));
            while let Poll::Ready(sent) = write(&mut stream, cx) {
                sent.unwrap();
                progress.observe();
            }
            assert!(!progress.probe.load(Relaxed), "an attempt answers the observer");
            Poll::Ready(())
        })
        .await;
        drop(client);
        let failed = tokio::time::timeout(Duration::from_secs(10), async {
            while stream.write(&data).await.is_ok() {}
        });
        failed.await.expect("a write to a lost client fails");
        let direct = send_now(&stream.stream, &[IoSlice::new(b"x")]);
        assert!(matches!(direct, Poll::Ready(Err(_))), "{direct:?}");
    }

    #[test]
    fn progress_adds_the_pieces_taken_to_the_bytes_of_the_socket() {
        let client = Arc::new(ClientProgress::default());
        assert_eq!(client.observe(), 0);
        client.piece_taken();
        client.piece_taken();
        assert_eq!(client.observe(), 2);
        let socket = Arc::<SocketProgress>::default();
        socket.written.store(40, Relaxed);
        let mut response = Response::new(axum::body::Body::empty());
        response.extensions_mut().insert(Arc::clone(&client));
        let response = ClientProgress::attach(response, &socket);
        assert!(response.extensions().is_empty());
        assert_eq!(client.observe(), 42);
    }

    /// A client that reads only a little, far less than frees enough of the send buffer for the
    /// kernel to report the socket writable, is still seen to make progress.
    #[tokio::test]
    async fn a_small_read_is_visible_progress() {
        let small = tokio::net::TcpSocket::new_v4().unwrap();
        small.set_recv_buffer_size(16 * 1024).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let connect = small.connect(listener.local_addr().unwrap());
        let (client, accepted) = tokio::join!(connect, listener.accept());
        let (mut client, server) = (client.unwrap(), accepted.unwrap().0);
        let (mut stream, progress) = ObservedStream::new(server);
        tokio::spawn(async move {
            let data = vec![0; 1 << 20];
            loop {
                let sent = std::future::poll_fn(|cx| Pin::new(&mut stream).poll_write(cx, &data));
                sent.await.unwrap();
            }
        });

        // Until the client reads, the count settles.
        let settled = || async {
            let mut before = progress.observe();
            loop {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let now = progress.observe();
                if now == before && now > 0 {
                    return now;
                }
                before = now;
            }
        };
        let full = settled().await;
        let mut read = 0;
        while settled().await == full {
            read += client.read(&mut [0; 4096]).await.unwrap();
        }
        assert!(
            read < full / 8,
            "progress shows after {read} of {full} buffered bytes"
        );
    }
}
