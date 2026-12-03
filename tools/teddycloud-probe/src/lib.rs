//! Runs the box's protocol code against a real teddyCloud, from the host.
//!
//! The box's requests are built and its answers parsed by `no_std` crates such
//! as `teddiebox-cloud`. [`Harness::connect`] opens a connection to teddyCloud
//! like the box's and hands it to that code as an `embedded-io-async` stream,
//! so what reaches the server is what the box sends.
//!
//! The connection offers what the box offers: TLS 1.2 only, ECDHE-RSA with
//! AES-256-GCM over secp256r1, no SNI, a box certificate, and the server
//! checked as [`verify`] describes. It is rustls rather than the box's
//! MbedTLS, which also asks for small records; record sizes are not covered.
//!
//! `just teddycloud-test` prepares the server with `teddycloud-prepare` and
//! then runs this crate's ignored tests.

pub mod verify;

use std::fs;
use std::io;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rustls::crypto::ring::{cipher_suite, kx_group};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, StreamOwned};

use crate::verify::TeddyCloudServer;

/// The variable naming the directory `teddycloud-prepare` writes and
/// [`Harness::from_env`] reads.
pub const STATE_DIR: &str = "TEDDIEBOX_TEDDYCLOUD_DIR";

/// The figure whose story `teddycloud-prepare` puts on the server, as the
/// reader returns its UID.
pub const FIXTURE_UID: [u8; 8] = [0x01, 0x00, 0x00, 0x00, 0x13, 0xAF, 0x57, 0x7E];

/// The story filed under [`FIXTURE_UID`], relative to this crate.
pub const FIXTURE_TAF: &str = "../../crates/teddiebox-taf/tests/data/chapters.taf";

/// How long a read waits before the server counts as not answering.
///
/// teddyCloud on the same machine answers in milliseconds; without a limit, a
/// request it never answers would hang the test run.
pub const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// The files in the state directory.
pub mod files {
    /// `host:port` of teddyCloud's box port.
    pub const ADDRESS: &str = "address";
    /// teddyCloud's CA, what the box keeps as `cert/tcca.der`.
    pub const CA: &str = "ca.der";
    /// The test box's certificate.
    pub const BOX_CERTIFICATE: &str = "box.der";
    /// The test box's key, in DER.
    pub const BOX_KEY: &str = "box.key";
}

/// A teddyCloud the test box is enrolled on.
pub struct Harness {
    address: String,
    config: Arc<ClientConfig>,
}

impl Harness {
    /// Reads the state directory [`STATE_DIR`] names.
    pub fn from_env() -> io::Result<Self> {
        let dir = std::env::var_os(STATE_DIR).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{STATE_DIR} is not set; run `just teddycloud-test`"),
            )
        })?;
        Self::open(Path::new(&dir))
    }

    /// Reads a state directory.
    pub fn open(dir: &Path) -> io::Result<Self> {
        let read = |name: &str| fs::read(dir.join(name));
        let address = String::from_utf8(read(files::ADDRESS)?)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
            .trim()
            .to_owned();
        let ca = CertificateDer::from(read(files::CA)?);
        let certificate = CertificateDer::from(read(files::BOX_CERTIFICATE)?);
        let key = PrivateKeyDer::try_from(read(files::BOX_KEY)?)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let config = client_config(&ca, certificate, key).map_err(io::Error::other)?;
        Ok(Self {
            address,
            config: Arc::new(config),
        })
    }

    /// Opens a connection as the test box.
    ///
    /// The handshake runs on the first read or write.
    pub fn connect(&self) -> io::Result<Connection> {
        let socket = TcpStream::connect(&self.address)?;
        socket.set_read_timeout(Some(READ_TIMEOUT))?;
        // Required by the API, never sent: SNI is off, as on the box.
        let name = ServerName::try_from("teddycloud").map_err(io::Error::other)?;
        let session =
            ClientConnection::new(Arc::clone(&self.config), name).map_err(io::Error::other)?;
        Ok(Connection {
            stream: StreamOwned::new(session, socket),
        })
    }

    /// `host:port` of the box port, for the `Host` header.
    pub fn address(&self) -> &str {
        &self.address
    }
}

/// A TLS client offering only what the box's MbedTLS build offers.
fn client_config(
    ca: &CertificateDer<'_>,
    certificate: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> Result<ClientConfig, rustls::Error> {
    let provider = Arc::new(CryptoProvider {
        cipher_suites: vec![cipher_suite::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384],
        kx_groups: vec![kx_group::SECP256R1],
        ..rustls::crypto::ring::default_provider()
    });
    let verifier = TeddyCloudServer::new(ca, provider.signature_verification_algorithms)?;
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS12])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_auth_cert(vec![certificate], key)?;
    // With SNI, teddyCloud answers with a different certificate, on a curve
    // the box does not offer.
    config.enable_sni = false;
    Ok(config)
}

/// A connection to teddyCloud, as the stream the box's protocol code takes.
///
/// The socket blocks, so every call completes before it returns; an executor
/// such as `pollster` runs the protocol code's futures to completion.
pub struct Connection {
    stream: StreamOwned<ClientConnection, TcpStream>,
}

impl embedded_io_async::ErrorType for Connection {
    type Error = io::Error;
}

impl embedded_io_async::Read for Connection {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        io::Read::read(&mut self.stream, buf)
    }
}

impl embedded_io_async::Write for Connection {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        io::Write::write(&mut self.stream, buf)
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        io::Write::flush(&mut self.stream)
    }
}

/// The fixture's path on disk.
pub fn fixture_taf() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE_TAF)
}
