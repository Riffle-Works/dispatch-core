//! The WebSocket binding: the same method table, one message per text frame.
//!
//! This is a library for the server (phase 7), which adds sign-in and TLS in
//! front of it. The core does not open a WebSocket in this phase, because
//! nothing here checks who is calling.

use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::Kernel;
use crate::conn::Connection;
use crate::methods::{Caller, Transport};

/// Frames a connection may have queued before the core waits; see
/// `conn::OUTBOX`.
const OUTBOX: usize = 256;

/// Accept WebSocket clients on `listener` until it fails.
pub async fn serve(listener: TcpListener, kernel: Arc<Kernel>) -> std::io::Result<()> {
    loop {
        let (stream, _) = listener.accept().await?;
        tokio::spawn(serve_stream(stream, kernel.clone()));
    }
}

/// Upgrade one accepted stream and serve it until the client leaves.
pub async fn serve_stream<S>(stream: S, kernel: Arc<Kernel>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Ok(socket) = tokio_tungstenite::accept_async(stream).await else {
        return;
    };
    let (mut sink, mut source) = socket.split();
    let (out, mut rx) = mpsc::channel::<String>(OUTBOX);
    let writer = tokio::spawn(async move {
        while let Some(text) = rx.recv().await {
            if sink.send(Message::text(text)).await.is_err() {
                return;
            }
        }
        let _ = sink.close().await;
    });

    let mut conn = Connection::new(kernel, Caller::new(Transport::WebSocket), out);
    while let Some(Ok(frame)) = source.next().await {
        let keep_going = match frame {
            Message::Text(text) => conn.receive(text.as_str()).await,
            Message::Binary(bytes) => match std::str::from_utf8(&bytes) {
                Ok(text) => conn.receive(text).await,
                Err(_) => conn.refuse_unreadable().await,
            },
            Message::Close(_) => false,
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => true,
        };
        if !keep_going {
            break;
        }
    }
    drop(conn);
    let _ = writer.await;
}
