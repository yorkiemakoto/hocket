//! One HTTP/1.1 exchange per connection. No pool, redirects, proxy or retry.
use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll};

use axum::{body::Bytes, http::Request};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::provider::{Edge, Outcome};

const MAX_BODY: usize = 8192;

// Count the fixed Content-Length body after the HTTP/1 header terminator.
// Remember only the delimiter prefix length, never a copy of the headers.
#[derive(Default)]
struct Written {
    prefix: usize,
    body: usize,
}

impl Written {
    fn advance(&mut self, bytes: &[u8]) {
        const END: &[u8] = b"\r\n\r\n";
        for &byte in bytes {
            if self.prefix == END.len() {
                self.body += 1;
            } else if byte == END[self.prefix] {
                self.prefix += 1;
            } else {
                self.prefix = usize::from(byte == END[0]);
            }
        }
    }
}

struct Observed<'a, T> {
    io: T,
    started: bool,
    written: Written,
    len: usize,
    notify: Option<&'a (dyn Fn(Edge) + Sync)>,
}

impl<T: AsyncRead + Unpin> AsyncRead for Observed<'_, T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Observed<'_, T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let n = ready!(Pin::new(&mut self.io).poll_write(cx, bytes))?;
        if n > 0 && !self.started {
            self.started = true;
            self.notify.unwrap()(Edge::WriteStarted);
        }
        self.written.advance(&bytes[..n]);
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(Pin::new(&mut self.io).poll_flush(cx))?;
        if self.written.body == self.len {
            if let Some(notify) = self.notify.take() {
                notify(Edge::Flushed);
            }
        }
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

pub async fn exchange<T: AsyncRead + AsyncWrite + Unpin>(
    io: T,
    request: Request<Full<Bytes>>,
    len: usize,
    notify: &(dyn Fn(Edge) + Sync),
) -> Outcome<Vec<u8>> {
    let io = Observed {
        io,
        started: false,
        written: Written::default(),
        len,
        notify: Some(notify),
    };
    let (mut sender, connection) = http1::handshake(TokioIo::new(io))
        .await
        .map_err(|_| "handshake")?;
    let read = async {
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| "transport")?;
        let status = response.status().as_u16();
        notify(Edge::Headers(status));
        match status {
            200 => (),
            429 => return Err("provider HTTP 429"),
            _ => return Err("provider HTTP error"),
        }
        let mut body = response.into_body();
        let mut bytes = Vec::new();
        while let Some(frame) = body.frame().await {
            if let Ok(chunk) = frame.map_err(|_| "read")?.into_data() {
                if chunk.len() > MAX_BODY - bytes.len() {
                    return Err("response too long");
                }
                bytes.extend_from_slice(&chunk);
            }
        }
        notify(Edge::Eof);
        Ok(bytes)
    };
    // Driving the connection inline drops the socket on cancellation or timeout.
    tokio::pin!(read);
    tokio::select! {
        result = &mut read => result,
        _ = connection => read.await,
    }
}

#[test]
fn partial_headers_do_not_count_as_body_bytes() {
    let mut written = Written::default();
    for part in [b"POST / HTTP/1.1\r\n".as_slice(), b"Host: local\r", b"\n\r"] {
        written.advance(part);
        assert_eq!(written.body, 0);
    }
    written.advance(b"\n123");
    written.advance(b"45");
    assert_eq!(written.body, 5);
}
