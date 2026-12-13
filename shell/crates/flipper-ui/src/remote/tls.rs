//! The HTTP reader and the VNC sender share one TLS session. Only the reader
//! waits for incoming bytes, outside the lock, so a still browser can receive frames.
use rustls::{
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    ServerConfig, ServerConnection,
};
use std::{
    io::{self, Read, Write},
    net::TcpStream,
    path::Path,
    sync::{Arc, Mutex},
};

pub(super) fn config(chain: &Path, key: &Path) -> io::Result<Arc<ServerConfig>> {
    let certs = CertificateDer::pem_file_iter(chain)
        .map_err(io::Error::other)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(io::Error::other)?;
    let key = PrivateKeyDer::from_pem_file(key).map_err(io::Error::other)?;
    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(io::Error::other)?;
    Ok(Arc::new(config))
}

#[derive(Clone)]
pub struct Wire {
    tcp: Arc<TcpStream>,
    tls: Option<Arc<Mutex<ServerConnection>>>,
}

impl Wire {
    pub(super) fn open(
        tcp: Arc<TcpStream>,
        config: Option<&Arc<ServerConfig>>,
    ) -> io::Result<Self> {
        let mut first = [0];
        let tls = if let Some(config) = config {
            // Plain HTTP on a configured port only gets an upgrade notice.
            if tcp.peek(&mut first)? == 1 && first[0] == 22 {
                let mut conn = ServerConnection::new(config.clone()).map_err(io::Error::other)?;
                conn.complete_io(&mut tcp.as_ref())?;
                Some(Arc::new(Mutex::new(conn)))
            } else {
                None
            }
        } else {
            None
        };
        Ok(Self { tcp, tls })
    }

    pub(super) fn secure(&self) -> bool {
        self.tls.is_some()
    }

    pub(super) fn matches_name(&self, name: &str) -> bool {
        self.tls.as_ref().is_some_and(|tls| {
            tls.lock().unwrap().server_name().is_some_and(|s| s.eq_ignore_ascii_case(name))
        })
    }
}

impl std::ops::Deref for Wire {
    type Target = TcpStream;
    fn deref(&self) -> &TcpStream {
        &self.tcp
    }
}

impl Read for Wire {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let Some(tls) = &self.tls else {
            return self.tcp.as_ref().read(dst);
        };
        loop {
            match tls.lock().unwrap().reader().read(dst) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                result => return result,
            }
            self.tcp.peek(&mut [0])?;
            let mut conn = tls.lock().unwrap();
            conn.read_tls(&mut self.tcp.as_ref())?;
            conn.process_new_packets()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            while conn.wants_write() {
                conn.write_tls(&mut self.tcp.as_ref())?;
            }
        }
    }
}

impl Write for Wire {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let Some(tls) = &self.tls else {
            return self.tcp.as_ref().write(data);
        };
        rustls::Stream::new(&mut *tls.lock().unwrap(), &mut self.tcp.as_ref()).write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        let Some(tls) = &self.tls else {
            return self.tcp.as_ref().flush();
        };
        rustls::Stream::new(&mut *tls.lock().unwrap(), &mut self.tcp.as_ref()).flush()
    }
}
