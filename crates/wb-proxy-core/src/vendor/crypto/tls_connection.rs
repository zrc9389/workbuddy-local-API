use std::io::{self, Read, Write};

use bytes::Bytes;

use super::tls_reader_writer::{TlsReader, TlsWriter};

/// A rustls connection with REALITY plaintext gating and staged-output handling.
#[derive(Debug)]
pub struct TlsConnection {
    inner: Option<rustls::Connection>,
    server: bool,
    reality: bool,
    prefix: Bytes,
    failed: Option<io::ErrorKind>,
}

impl TlsConnection {
    pub fn new(connection: impl Into<rustls::Connection>) -> Self {
        let connection = connection.into();
        Self {
            server: matches!(connection, rustls::Connection::Server(_)),
            inner: Some(connection),
            reality: false,
            prefix: Bytes::new(),
            failed: None,
        }
    }

    pub(crate) fn new_reality(connection: impl Into<rustls::Connection>) -> Self {
        let mut connection = Self::new(connection);
        connection.reality = true;
        connection
    }

    pub(crate) fn set_staged_output(&mut self, wire: Bytes) {
        self.prefix = wire;
    }

    pub fn is_server(&self) -> bool {
        self.server
    }

    pub fn is_client(&self) -> bool {
        !self.server
    }

    pub fn is_reality(&self) -> bool {
        self.reality
    }

    pub fn alpn_protocol(&self) -> Option<&[u8]> {
        if self.reality {
            None
        } else {
            self.inner.as_ref()?.alpn_protocol()
        }
    }

    pub fn negotiated_group(&self) -> Option<rustls::NamedGroup> {
        self.inner
            .as_ref()?
            .negotiated_key_exchange_group()
            .map(|group| group.name())
    }

    pub fn read_tls(&mut self, reader: &mut dyn Read) -> io::Result<usize> {
        self.inner
            .as_mut()
            .ok_or(self.failed.unwrap_or(io::ErrorKind::WouldBlock))?
            .read_tls(reader)
    }

    pub fn process_new_packets(&mut self) -> io::Result<usize> {
        let connection = self
            .inner
            .as_mut()
            .ok_or(self.failed.unwrap_or(io::ErrorKind::WouldBlock))?;
        match connection.process_new_packets() {
            Ok(state) => Ok(state.plaintext_bytes_to_read()),
            Err(error) if self.reality => {
                let error = tls_error(error);
                self.failed = Some(error.kind());
                // A failed REALITY connection must expose neither plaintext nor queued alerts.
                self.inner = None;
                self.prefix = Bytes::new();
                Err(error)
            }
            Err(error) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "rustls {} error processing new packets: {:?}",
                    if self.server { "server" } else { "client" },
                    error
                ),
            )),
        }
    }

    pub fn feed(&mut self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            if self.read_tls(&mut data)? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "TLS input made no progress",
                ));
            }
            self.process_new_packets()?;
        }
        Ok(())
    }

    pub fn write_tls(&mut self, writer: &mut dyn Write) -> io::Result<usize> {
        if !self.prefix.is_empty() {
            let written = writer.write(&self.prefix)?;
            let _ = self.prefix.split_to(written);
            return Ok(written);
        }
        self.inner
            .as_mut()
            .map_or(Ok(0), |connection| connection.write_tls(writer))
    }

    pub fn reader(&mut self) -> TlsReader<'_> {
        let connection = self
            .inner
            .as_mut()
            .filter(|connection| !self.reality || !connection.is_handshaking());
        TlsReader::new(
            connection.map(|connection| connection.reader()),
            self.failed,
        )
    }

    pub fn writer(&mut self) -> TlsWriter<'_> {
        let connection = self
            .inner
            .as_mut()
            .filter(|connection| !self.reality || !connection.is_handshaking());
        TlsWriter::new(
            connection.map(|connection| connection.writer()),
            self.failed,
            !self.reality,
        )
    }

    pub fn wants_write(&self) -> bool {
        !self.prefix.is_empty()
            || self
                .inner
                .as_ref()
                .is_some_and(|connection| connection.wants_write())
    }

    pub fn wants_read(&self) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|connection| connection.wants_read())
    }

    pub fn is_handshaking(&self) -> bool {
        self.inner
            .as_ref()
            .is_none_or(|connection| connection.is_handshaking())
    }

    pub fn send_close_notify(&mut self) {
        if let Some(connection) = &mut self.inner {
            connection.send_close_notify();
        }
    }

    #[cfg(test)]
    pub fn refresh_traffic_keys(&mut self) -> io::Result<()> {
        self.inner
            .as_mut()
            .ok_or(io::ErrorKind::NotConnected)?
            .refresh_traffic_keys()
            .map_err(tls_error)
    }
}

pub(crate) fn tls_error(error: rustls::Error) -> io::Error {
    let kind = match &error {
        rustls::Error::InvalidCertificate(_) => io::ErrorKind::PermissionDenied,
        rustls::Error::PeerIncompatible(rustls::PeerIncompatible::RealityUnsupported) => {
            io::ErrorKind::Unsupported
        }
        rustls::Error::FailedToGetCurrentTime
        | rustls::Error::FailedToGetRandomBytes
        | rustls::Error::General(_) => io::ErrorKind::Other,
        _ => io::ErrorKind::InvalidData,
    };
    io::Error::new(kind, error)
}

