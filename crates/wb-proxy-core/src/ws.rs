//! 极简纯 Rust WebSocket 客户端传输层（RFC 6455，仅支持二进制帧，零额外依赖）。

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STD};
use bytes::{Buf, BytesMut};
use rand::Rng;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

use crate::vendor::async_stream::{AsyncPing, AsyncStream};

pub struct WsClientStream {
    inner: Box<dyn AsyncStream>,
    read_raw: BytesMut,
    read_plain: BytesMut,
    write_buf: BytesMut,
    eof: bool,
}

impl WsClientStream {
    pub async fn connect(
        mut inner: Box<dyn AsyncStream>,
        host_header: &str,
        path: &str,
    ) -> io::Result<Box<dyn AsyncStream>> {
        let mut key_raw = [0u8; 16];
        rand::rng().fill_bytes(&mut key_raw);
        let ws_key = BASE64_STD.encode(key_raw);
        let req_path = if path.is_empty() { "/" } else { path };
        let req = format!(
            "GET {req_path} HTTP/1.1\r\nHost: {host_header}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {ws_key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        inner.write_all(req.as_bytes()).await?;
        inner.flush().await?;

        let mut head = Vec::with_capacity(512);
        let mut b = [0u8; 1];
        while head.len() < 8192 {
            let n = inner.read(&mut b).await?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "ws handshake EOF"));
            }
            head.push(b[0]);
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let first_line = String::from_utf8_lossy(&head);
        if !first_line.starts_with("HTTP/1.1 101") && !first_line.starts_with("HTTP/1.0 101") {
            return Err(io::Error::other(format!(
                "ws upgrade rejected: {}",
                first_line.lines().next().unwrap_or("")
            )));
        }

        Ok(Box::new(Self {
            inner,
            read_raw: BytesMut::with_capacity(8192),
            read_plain: BytesMut::with_capacity(8192),
            write_buf: BytesMut::with_capacity(8192),
            eof: false,
        }))
    }

    fn decode_frames(&mut self) -> io::Result<()> {
        loop {
            if self.read_raw.len() < 2 {
                return Ok(());
            }
            let b0 = self.read_raw[0];
            let b1 = self.read_raw[1];
            let opcode = b0 & 0x0f;
            let masked = (b1 & 0x80) != 0;
            let mut len = (b1 & 0x7f) as usize;
            let mut off = 2usize;
            if len == 126 {
                if self.read_raw.len() < 4 {
                    return Ok(());
                }
                len = u16::from_be_bytes([self.read_raw[2], self.read_raw[3]]) as usize;
                off = 4;
            } else if len == 127 {
                if self.read_raw.len() < 10 {
                    return Ok(());
                }
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&self.read_raw[2..10]);
                len = u64::from_be_bytes(arr) as usize;
                off = 10;
            }
            let mask_len = if masked { 4 } else { 0 };
            if self.read_raw.len() < off + mask_len + len {
                return Ok(());
            }
            let mut mask = [0u8; 4];
            if masked {
                mask.copy_from_slice(&self.read_raw[off..off + 4]);
            }
            self.read_raw.advance(off + mask_len);
            let mut payload = self.read_raw.split_to(len);
            if masked {
                for (i, byte) in payload.iter_mut().enumerate() {
                    *byte ^= mask[i & 3];
                }
            }
            match opcode {
                0x00 | 0x01 | 0x02 => self.read_plain.extend_from_slice(&payload),
                0x08 => {
                    self.eof = true;
                    return Ok(());
                }
                0x09 | 0x0a => {}
                _ => {}
            }
        }
    }
}

impl AsyncRead for WsClientStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if !this.read_plain.is_empty() {
                let n = buf.remaining().min(this.read_plain.len());
                buf.put_slice(&this.read_plain.split_to(n));
                return Poll::Ready(Ok(()));
            }
            if this.eof {
                return Poll::Ready(Ok(()));
            }
            let mut tmp = [0u8; 4096];
            let mut rbuf = ReadBuf::new(&mut tmp);
            match Pin::new(&mut this.inner).poll_read(cx, &mut rbuf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {
                    let n = rbuf.filled().len();
                    if n == 0 {
                        this.eof = true;
                        return Poll::Ready(Ok(()));
                    }
                    this.read_raw.extend_from_slice(rbuf.filled());
                    if let Err(e) = this.decode_frames() {
                        return Poll::Ready(Err(e));
                    }
                }
            }
        }
    }
}

impl AsyncWrite for WsClientStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        while !this.write_buf.is_empty() {
            match Pin::new(&mut this.inner).poll_write(cx, &this.write_buf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "ws write zero",
                    )));
                }
                Poll::Ready(Ok(n)) => this.write_buf.advance(n),
            }
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let chunk = &buf[..buf.len().min(16384)];
        let mut mask = [0u8; 4];
        rand::rng().fill_bytes(&mut mask);
        this.write_buf.reserve(14 + chunk.len());
        this.write_buf.extend_from_slice(&[0x82]);
        if chunk.len() < 126 {
            this.write_buf.extend_from_slice(&[0x80 | (chunk.len() as u8)]);
        } else {
            this.write_buf.extend_from_slice(&[0x80 | 126]);
            this.write_buf.extend_from_slice(&(chunk.len() as u16).to_be_bytes());
        }
        this.write_buf.extend_from_slice(&mask);
        for (i, &b) in chunk.iter().enumerate() {
            this.write_buf.extend_from_slice(&[b ^ mask[i & 3]]);
        }
        while !this.write_buf.is_empty() {
            match Pin::new(&mut this.inner).poll_write(cx, &this.write_buf) {
                Poll::Pending => break,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(0)) => break,
                Poll::Ready(Ok(n)) => this.write_buf.advance(n),
            }
        }
        Poll::Ready(Ok(chunk.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        while !this.write_buf.is_empty() {
            match Pin::new(&mut this.inner).poll_write(cx, &this.write_buf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "ws flush zero",
                    )));
                }
                Poll::Ready(Ok(n)) => this.write_buf.advance(n),
            }
        }
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

impl AsyncPing for WsClientStream {
    fn supports_ping(&self) -> bool {
        false
    }
    fn poll_write_ping(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<bool>> {
        Poll::Ready(Ok(false))
    }
}

impl AsyncStream for WsClientStream {}
