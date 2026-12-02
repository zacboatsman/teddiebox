#![no_std]
//! The box's TLS client: the one handshake it offers teddyCloud, and what it
//! keeps from one connection to the next.
//!
//! The firmware runs this over `embassy-net` (`firmware/src/tls.rs`), and
//! `tools/tls-heap` over a host socket to measure mbedtls's heap use. Both run
//! the same code, so the measured sequence of allocations is the box's.

use core::cell::{Cell, RefCell};
use core::ffi::CStr;

use mbedtls_rs::io::{Read, Write};
use mbedtls_rs::sys::MbedtlsError;
use mbedtls_rs::{
    AuthMode, Certificate, ClientSessionConfig, Credentials, PrivateKey, SavedSession, Session,
    SessionConfig, SessionError, TlsReference, TlsVersion, X509,
};

/// The common name teddyCloud's server certificate carries.
///
/// `mbedtls_ssl_set_hostname` sets two things: the name the certificate is
/// checked against, *and* the SNI sent to the server. No single value works
/// for both: this CN contains a space and is not a valid SNI host name, the
/// real host `teddycloud.local` is not in the certificate, and with no name
/// mbedtls refuses to verify (`CERTIFICATE_VERIFICATION_WITHOUT_HOSTNAME`).
///
/// The build option `MBEDTLS_SSL_SERVER_NAME_INDICATION` only controls
/// sending SNI; verification reads the hostname separately. So
/// `scripts/vendor-mbedtls-rs-sys.sh` removes that define from the vendored
/// crate (it cannot be done in `Cargo.toml`). No SNI is sent, and this name is
/// only used for verification.
///
/// Sending an SNI would break the connection: with any SNI, teddyCloud sends
/// a `tbs2.tonie.cloud` chain on secp384r1, a curve this build does not
/// include, and the handshake fails with `MBEDTLS_ERR_SSL_FATAL_ALERT_MESSAGE`.
/// Without SNI it sends the RSA certificate with this name, signed by the CA
/// on the card.
///
/// Hardcoded because teddyCloud's own certificate generation sets it. If it
/// ever varies, it should move to the card's config.
pub const SERVER_IDENTITY: &CStr = c"TeddyCloud Server";

/// The box's certificate and its private key, both DER.
pub struct Identity<'a> {
    pub certificate: &'a [u8],
    pub key: &'a [u8],
}

/// Where the client finds what it is given after it is built: the box's
/// identity, and the CA the server is verified against.
///
/// Asked rather than given: the firmware builds its client before it has read
/// either from flash and the card.
pub trait Sources<'a> {
    fn identity(&self) -> Option<Identity<'a>>;
    fn anchor(&self) -> Option<&'a [u8]>;
}

/// What every connection needs and none of them should rebuild: the mbedtls
/// context, and the box's identity parsed once.
///
/// **Parsing the key once matters.** Parsing itself takes 2-3 ms, but the
/// first RSA private operation on a newly parsed key sets up blinding in
/// software, which takes as long as a whole handshake, without yielding.
/// With the key parsed once, only the first handshake after boot pays this.
/// See also [`Client::warm`].
///
/// Owned by the network task and lent to each connection, not a static: the
/// parsed key's reference count is not atomic, so it must have one owner.
pub struct Client<'a, S> {
    tls: TlsReference<'a>,
    sources: S,
    /// Filled on first use, not by [`Client::new`], because the client may
    /// be built before the identity is read.
    credentials: RefCell<Option<Credentials<'a>>>,
    /// Whether the parsed key has had its first private operation.
    warmed: Cell<bool>,
    /// The last session the server agreed, offered back on the next
    /// connection so it can skip the key exchange and the client signature.
    ///
    /// Measured on the box: a resumed handshake takes 57 ms against 1.25 s
    /// for a full one. If the server has forgotten the session, it just does
    /// a full handshake.
    ///
    /// Resuming skips checking the server's certificate again, which TLS 1.2
    /// allows because the session was agreed with a verified server.
    /// mbedtls-rs also refuses a session saved for another server name, and
    /// every connection here uses [`SERVER_IDENTITY`].
    resumable: RefCell<Option<SavedSession>>,
}

/// What [`Client::warm`] did.
pub enum Warm {
    /// Nothing: the key is warm already, or there is no identity yet.
    Nothing,
    /// The key had its first private operation.
    Warmed,
    /// The operation failed. The next handshake repeats it.
    Failed(MbedtlsError),
}

impl<'a, S: Sources<'a>> Client<'a, S> {
    pub fn new(tls: TlsReference<'a>, sources: S) -> Self {
        Self {
            tls,
            sources,
            credentials: RefCell::new(None),
            warmed: Cell::new(false),
            resumable: RefCell::new(None),
        }
    }

    /// A session over `io`, presenting the box's identity if `identify`.
    ///
    /// The handshake has not run yet: see [`Client::handshake`]. A session
    /// without an identity runs it on its first read or write, and does not
    /// take part in resumption.
    pub fn session<T: Read + Write>(
        &self,
        io: T,
        identify: bool,
    ) -> Result<Session<'a, T>, SessionError> {
        let creds = if identify { self.credentials() } else { None };
        Session::new(self.tls, io, &SessionConfig::Client(self.config(creds)))
    }

    /// Runs the handshake, offering the last session for resumption, and keeps
    /// what the server agreed for the next one. Returns whether a session was
    /// offered.
    ///
    /// If the server has forgotten the session, it does a full handshake;
    /// not an error.
    pub async fn handshake<T: Read + Write>(
        &self,
        session: &mut Session<'_, T>,
    ) -> Result<bool, SessionError> {
        // Taken, not borrowed: a `RefCell` borrow cannot be held across the
        // awaits below.
        let offered = self.resumable.borrow_mut().take();
        match &offered {
            Some(saved) => session.connect_with_session(saved).await,
            None => session.connect().await,
        }?;
        *self.resumable.borrow_mut() = session.save().ok();
        Ok(offered.is_some())
    }

    /// Does the first private-key operation now, so no handshake has to.
    ///
    /// The first operation sets up RSA blinding, which blocks the caller for
    /// as long as a whole handshake takes. Once per boot; without an identity
    /// it does nothing and tries again next time.
    pub fn warm(&self) -> Warm {
        if self.warmed.get() {
            return Warm::Nothing;
        }
        let Some(credentials) = self.credentials() else {
            return Warm::Nothing;
        };
        match credentials.private_key.warm(self.tls) {
            Ok(()) => {
                self.warmed.set(true);
                Warm::Warmed
            }
            Err(e) => Warm::Failed(e),
        }
    }

    /// The box's credentials, sharing one parsed key across every session.
    ///
    /// `None` is not a failure: without credentials the box can still download
    /// what teddyCloud already has. They identify the box, which teddyCloud
    /// needs to fetch a figure it does not have.
    fn credentials(&self) -> Option<Credentials<'a>> {
        let mut held = self.credentials.borrow_mut();
        if held.is_none() {
            let identity = self.sources.identity()?;
            *held = Some(Credentials {
                // Borrowed, not copied, so the identity must outlive the
                // client.
                certificate: Certificate::new_no_copy(identity.certificate).ok()?,
                private_key: PrivateKey::new(X509::DER(identity.key), None).ok()?,
            });
        }
        held.clone()
    }

    /// The client configuration for one connection.
    ///
    /// **No clock is needed.** mbedtls is built without
    /// `MBEDTLS_HAVE_TIME_DATE`, so certificate dates are never checked. The
    /// box can verify a chain without knowing the date, but cannot detect an
    /// expired certificate.
    ///
    /// The server is always verified: the chain is checked against
    /// `CN=TeddyCloud CA Root Certificate`, from `TCCA.DER` on the card.
    /// Without that file the box cannot download; the check is never skipped.
    ///
    /// **The name checked is the server's identity, not its address.**
    /// teddyCloud's certificate has no `subjectAltName` and the common name
    /// "TeddyCloud Server", which will never match `teddycloud.local`. So that
    /// CN is checked (mbedtls uses the CN when there is no SAN). This confirms
    /// the chain reaches our CA and the certificate names the intended server;
    /// it does not confirm that `teddycloud.local` resolves to it. With a
    /// private CA that signs one server, that difference is small.
    ///
    /// The name cannot be left unset: mbedtls then refuses to verify
    /// (`CERTIFICATE_VERIFICATION_WITHOUT_HOSTNAME`).
    ///
    /// `min_version` is TLS 1.2 because the server offers nothing else.
    ///
    /// The box also identifies itself: `creds` is the box's own certificate
    /// and key (from flash), and the tag's 32-byte token goes in an
    /// `Authorization: BD …` header. So whatever answers at `server` gets a
    /// client-authenticated session it could relay to teddyCloud, plus a token
    /// for the figure on the box. The private key never leaves the box. Chain
    /// verification limits this to servers whose certificate the card's CA
    /// signed, but `server` comes from the card, so `CONFIG.TXT` must be
    /// correct.
    fn config(&self, creds: Option<Credentials<'a>>) -> ClientSessionConfig<'a> {
        ClientSessionConfig {
            creds,
            ca_chain: self
                .sources
                .anchor()
                .and_then(|der| Certificate::new_no_copy(der).ok()),
            // Only used to verify the certificate; no SNI is sent. See
            // [`SERVER_IDENTITY`].
            server_name: Some(SERVER_IDENTITY),
            auth_mode: AuthMode::Required,
            min_version: TlsVersion::Tls1_2,
            ..ClientSessionConfig::new()
        }
    }
}
