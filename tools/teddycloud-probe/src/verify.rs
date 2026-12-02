//! How the box decides that the server is teddyCloud.
//!
//! teddyCloud's server certificate has no subject alternative name, so the
//! usual check, which matches a host name against those, cannot pass. The box
//! checks instead that the certificate chains to the CA on its card and that
//! its common name is [`SERVER_COMMON_NAME`] (`SERVER_IDENTITY` in
//! `firmware/src/tls.rs`). [`TeddyCloudServer`] makes the same two checks.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, ServerName, TrustAnchor, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, OtherError, SignatureScheme};

/// The common name teddyCloud gives the certificate it generates for itself.
pub const SERVER_COMMON_NAME: &str = "TeddyCloud Server";

/// Accepts a server certificate signed by teddyCloud's CA and named
/// [`SERVER_COMMON_NAME`], and nothing else.
#[derive(Debug)]
pub struct TeddyCloudServer {
    anchor: TrustAnchor<'static>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl TeddyCloudServer {
    /// `ca` is teddyCloud's CA certificate, the file the box keeps as
    /// `cert/tcca.der`.
    pub fn new(
        ca: &CertificateDer<'_>,
        algorithms: WebPkiSupportedAlgorithms,
    ) -> Result<Self, rustls::Error> {
        let anchor = webpki::anchor_from_trusted_cert(ca)
            .map_err(invalid)?
            .to_owned();
        Ok(Self { anchor, algorithms })
    }
}

impl ServerCertVerifier for TeddyCloudServer {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        // Not the server's name: no name is sent (no SNI) and none is in its
        // certificate. The common name below stands in for it.
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let certificate = webpki::EndEntityCert::try_from(end_entity).map_err(invalid)?;
        certificate
            .verify_for_usage(
                self.algorithms.all,
                core::slice::from_ref(&self.anchor),
                intermediates,
                now,
                webpki::KeyUsage::server_auth(),
                None,
                None,
            )
            .map_err(invalid)?;
        if common_name(end_entity).as_deref() != Some(SERVER_COMMON_NAME) {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::NotValidForName,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// The subject's common name, if the certificate parses and has exactly one.
fn common_name(der: &[u8]) -> Option<String> {
    let (_, certificate) = x509_parser::parse_x509_certificate(der).ok()?;
    let mut names = certificate.subject().iter_common_name();
    let name = names.next()?.as_str().ok()?.to_owned();
    names.next().is_none().then_some(name)
}

fn invalid(error: webpki::Error) -> rustls::Error {
    rustls::Error::InvalidCertificate(CertificateError::Other(OtherError(Arc::new(error))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};

    /// A CA and its key, standing in for teddyCloud's.
    struct Authority {
        certificate: CertificateDer<'static>,
        issuer: Issuer<'static, KeyPair>,
    }

    fn authority(name: &str) -> Authority {
        let key = KeyPair::generate().expect("a key");
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.distinguished_name.push(DnType::CommonName, name);
        let certificate = params.self_signed(&key).expect("a CA").der().clone();
        Authority {
            certificate,
            issuer: Issuer::new(params, key),
        }
    }

    fn server(name: &str, signed_by: &Authority) -> CertificateDer<'static> {
        let key = KeyPair::generate().expect("a key");
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, name);
        params
            .signed_by(&key, &signed_by.issuer)
            .expect("a server certificate")
            .der()
            .clone()
    }

    fn verify(ca: &Authority, certificate: &CertificateDer<'_>) -> Result<(), rustls::Error> {
        let algorithms = rustls::crypto::ring::default_provider().signature_verification_algorithms;
        let verifier = TeddyCloudServer::new(&ca.certificate, algorithms)?;
        let name = ServerName::try_from("teddycloud").expect("a name");
        verifier
            .verify_server_cert(certificate, &[], &name, &[], UnixTime::now())
            .map(|_| ())
    }

    #[test]
    fn a_server_named_teddycloud_and_signed_by_its_ca_is_accepted() {
        // Given
        let ca = authority("TeddyCloud CA Root Cert.");
        let certificate = server(SERVER_COMMON_NAME, &ca);

        // When
        let verified = verify(&ca, &certificate);

        // Then
        assert!(verified.is_ok(), "{verified:?}");
    }

    #[test]
    fn a_server_with_another_name_is_refused_even_when_the_ca_signed_it() {
        // Given
        let ca = authority("TeddyCloud CA Root Cert.");
        let certificate = server("tbs2.tonie.cloud", &ca);

        // When
        let verified = verify(&ca, &certificate);

        // Then
        assert_eq!(
            verified,
            Err(rustls::Error::InvalidCertificate(
                CertificateError::NotValidForName
            ))
        );
    }

    #[test]
    fn a_server_signed_by_another_ca_is_refused_even_with_the_right_name() {
        // Given
        let ca = authority("TeddyCloud CA Root Cert.");
        let impostor = authority("TeddyCloud CA Root Cert.");
        let certificate = server(SERVER_COMMON_NAME, &impostor);

        // When
        let verified = verify(&ca, &certificate);

        // Then
        assert!(
            matches!(verified, Err(rustls::Error::InvalidCertificate(_))),
            "{verified:?}"
        );
    }
}
