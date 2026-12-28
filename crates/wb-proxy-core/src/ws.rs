//! 极简纯 Rust WebSocket 客户端传输层（RFC 6455，仅支持二进制帧，零额外依赖）。

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STD};
use bytes::{Buf, BytesMut};
use rand::Rng;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

use crate::vendor::async_stream::{AsyncPing, AsyncStream};

const MAX_WS_FRAME_LEN: usize = 16 * 1024 * 1024;
const MAX_WS_RAW_BUF: usize = MAX_WS_FRAME_LEN + 64;
const WS_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity((data.len() + 9 + 63) & !63);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }
    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn has_ctrl_chars(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7f)
}

pub struct WsClientStream {
    inner: Box<dyn AsyncStream>,
    read_raw: BytesMut,
    read_plain: BytesMut,
    write_buf: BytesMut,
    eof: bool,
    close_code: Option<u16>,
    close_sent: bool,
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
        if !req_path.starts_with('/') || has_ctrl_chars(req_path) || has_ctrl_chars(host_header) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid ws host or path"));
        }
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
        if !head.ends_with(b"\r\n\r\n") {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "ws handshake headers incomplete or too large"));
        }
        let head_str = String::from_utf8_lossy(&head);
        let status_ok = head_str.starts_with("HTTP/1.1 101 ")
            || head_str.starts_with("HTTP/1.1 101\r\n")
            || head_str.starts_with("HTTP/1.0 101 ")
            || head_str.starts_with("HTTP/1.0 101\r\n");
        if !status_ok {
            return Err(io::Error::other(format!(
                "ws upgrade rejected: {}",
                head_str.lines().next().unwrap_or("")
            )));
        }
        let mut accept_in = Vec::with_capacity(ws_key.len() + WS_GUID.len());
        accept_in.extend_from_slice(ws_key.as_bytes());
        accept_in.extend_from_slice(WS_GUID);
        let expected_accept = BASE64_STD.encode(sha1_digest(&accept_in));
        let got_accept = head_str.lines().skip(1).find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("sec-websocket-accept") {
                Some(v.trim())
            } else {
                None
            }
        });
        if got_accept != Some(expected_accept.as_str()) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "ws invalid Sec-WebSocket-Accept"));
        }

        Ok(Box::new(Self {
            inner,
            read_raw: BytesMut::with_capacity(8192),
            read_plain: BytesMut::with_capacity(8192),
            write_buf: BytesMut::with_capacity(8192),
            eof: false,
            close_code: None,
            close_sent: false,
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
                let raw_len = u64::from_be_bytes(arr);
                if (raw_len & (1u64 << 63)) != 0 || raw_len > MAX_WS_FRAME_LEN as u64 {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "ws frame exceeds limit"));
                }
                len = usize::try_from(raw_len)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "ws frame length overflow"))?;
                off = 10;
            }
            if len > MAX_WS_FRAME_LEN {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "ws frame exceeds limit"));
            }
            let mask_len = if masked { 4 } else { 0 };
            let total = off
                .checked_add(mask_len)
                .and_then(|v| v.checked_add(len))
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "ws frame offset overflow"))?;
            if self.read_raw.len() < total {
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
                0x00 | 0x01 | 0x02 => {
                    if self.read_plain.len().saturating_add(payload.len()) > MAX_WS_FRAME_LEN {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "ws read buffer overflow"));
                    }
                    self.read_plain.extend_from_slice(&payload);
                }
                0x08 => {
                    if payload.len() >= 2 {
                        self.close_code = Some(u16::from_be_bytes([payload[0], payload[1]]));
                    }
                    if !self.close_sent && self.write_buf.len() < 4096 {
                        let code_bytes = self
                            .close_code
                            .unwrap_or(1000)
                            .to_be_bytes();
                        let mut cm = [0u8; 4];
                        rand::rng().fill_bytes(&mut cm);
                        self.write_buf.extend_from_slice(&[0x88, 0x80 | 2]);
                        self.write_buf.extend_from_slice(&cm);
                        self.write_buf.extend_from_slice(&[
                            code_bytes[0] ^ cm[0],
                            code_bytes[1] ^ cm[1],
                        ]);
                        self.close_sent = true;
                    }
                    self.eof = true;
                    return Ok(());
                }
                0x09 => {
                    if self.write_buf.len() < 4096 {
                        let p = &payload[..payload.len().min(125)];
                        let mut pm = [0u8; 4];
                        rand::rng().fill_bytes(&mut pm);
                        self.write_buf.extend_from_slice(&[0x8a, 0x80 | (p.len() as u8)]);
                        self.write_buf.extend_from_slice(&pm);
                        for (i, &byte) in p.iter().enumerate() {
                            self.write_buf.extend_from_slice(&[byte ^ pm[i & 3]]);
                        }
                    }
                }
                0x0a => {}
                _ => {}
            }
        }
    }
    fn flush_pending_writes(&mut self, cx: &mut Context<'_>) {
        let mut wrote = false;
        while !self.write_buf.is_empty() {
            match Pin::new(&mut self.inner).poll_write(cx, &self.write_buf) {
                Poll::Ready(Ok(w)) if w > 0 => {
                    self.write_buf.advance(w);
                    wrote = true;
                }
                _ => break,
            }
        }
        if wrote {
            let _ = Pin::new(&mut self.inner).poll_flush(cx);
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
            if !this.write_buf.is_empty() {
                this.flush_pending_writes(cx);
            }
            if !this.read_plain.is_empty() {
                let n = buf.remaining().min(this.read_plain.len());
                buf.put_slice(&this.read_plain.split_to(n));
                return Poll::Ready(Ok(()));
            }
            if this.eof {
                if let Some(code) = this.close_code {
                    if !matches!(code, 1000 | 1005) {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::ConnectionAborted,
                            format!("ws close code={code}"),
                        )));
                    }
                }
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
                    if this.read_raw.len().saturating_add(n) > MAX_WS_RAW_BUF {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "ws raw buffer exceeded limit",
                        )));
                    }
                    this.read_raw.extend_from_slice(rbuf.filled());
                    if let Err(e) = this.decode_frames() {
                        return Poll::Ready(Err(e));
                    }
                    if !this.write_buf.is_empty() {
                        this.flush_pending_writes(cx);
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
        match self.as_mut().poll_flush(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
            Poll::Ready(Ok(())) => {}
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct MockState {
        written: Vec<u8>,
        flushes: usize,
    }

    struct MockStream {
        read_data: BytesMut,
        state: Arc<Mutex<MockState>>,
    }

    impl AsyncRead for MockStream {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            if this.read_data.is_empty() {
                return Poll::Ready(Ok(()));
            }
            let n = buf.remaining().min(this.read_data.len());
            buf.put_slice(&this.read_data.split_to(n));
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncWrite for MockStream {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.state.lock().unwrap().written.extend_from_slice(buf);
            Poll::Ready(Ok(buf.len()))
        }
        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.state.lock().unwrap().flushes += 1;
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncPing for MockStream {
        fn supports_ping(&self) -> bool {
            false
        }
        fn poll_write_ping(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<bool>> {
            Poll::Ready(Ok(false))
        }
    }

    impl AsyncStream for MockStream {}

    fn make_ws(bytes: Vec<u8>) -> (WsClientStream, Arc<Mutex<MockState>>) {
        let state = Arc::new(Mutex::new(MockState {
            written: Vec::new(),
            flushes: 0,
        }));
        let inner = Box::new(MockStream {
            read_data: BytesMut::from(bytes.as_slice()),
            state: state.clone(),
        });
        (
            WsClientStream {
                inner,
                read_raw: BytesMut::new(),
                read_plain: BytesMut::new(),
                write_buf: BytesMut::new(),
                eof: false,
                close_code: None,
                close_sent: false,
            },
            state,
        )
    }

    #[tokio::test]
    async fn ping_frame_replies_masked_pong_and_flushes_during_read() {
        let wire = vec![0x89, 0x02, b'h', b'i', 0x82, 0x02, b'o', b'k'];
        let (mut ws, state) = make_ws(wire);
        let mut out = [0u8; 8];
        let n = ws.read(&mut out).await.unwrap();
        assert_eq!(&out[..n], b"ok");
        let st = state.lock().unwrap();
        assert!(st.flushes >= 1, "expected poll_flush after Pong");
        assert_eq!(st.written.len(), 8);
        assert_eq!(st.written[0], 0x8a);
        assert_eq!(st.written[1], 0x82);
    }

    #[tokio::test]
    async fn abnormal_close_drains_payload_echoes_close_and_surfaces_code() {
        let wire = vec![0x82, 0x02, b'a', b'b', 0x88, 0x02, 0x03, 0xf3]; // 1011
        let (mut ws, state) = make_ws(wire);
        let mut out = [0u8; 8];
        let n = ws.read(&mut out).await.unwrap();
        assert_eq!(&out[..n], b"ab");
        let err = ws.read(&mut out).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionAborted);
        assert_eq!(err.to_string(), "ws close code=1011");
        let st = state.lock().unwrap();
        assert!(st.flushes >= 1);
        assert_eq!(st.written[0], 0x88);
        assert_eq!(st.written[1], 0x82);
    }

    #[tokio::test]
    async fn normal_close_1000_returns_clean_eof() {
        let wire = vec![0x82, 0x02, b'x', b'y', 0x88, 0x02, 0x03, 0xe8]; // 1000
        let (mut ws, _state) = make_ws(wire);
        let mut out = [0u8; 8];
        let n = ws.read(&mut out).await.unwrap();
        assert_eq!(&out[..n], b"xy");
        assert_eq!(ws.read(&mut out).await.unwrap(), 0);
    }
}
