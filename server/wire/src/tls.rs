//! rustls for QUIC with raw public keys (RFC 7250): each side presents its
//! ed25519 key as a bare SubjectPublicKeyInfo, no certificates (spec 8:
//! "links use rustls with raw public keys"). The verifiers accept any
//! well-formed ed25519 key and check the TLS signature; who may connect is
//! decided after the ProtoWire handshake (`NodeConfig::admit`).

use std::sync::Arc;
use std::time::Duration;

use h7_identity::{Keypair, PublicKey};
use rustls::client::AlwaysResolvesClientRawPublicKeys;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{
    CryptoProvider, WebPkiSupportedAlgorithms, verify_tls13_signature_with_raw_key,
};
use rustls::pki_types::{
    CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer,
    UnixTime,
};
use rustls::server::AlwaysResolvesServerRawPublicKeys;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::CertifiedKey;
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, Error as TlsError, SignatureScheme,
};

use crate::WireError;

/// The ALPN both ends offer; a peer without it fails the TLS handshake.
pub const ALPN: &[u8] = b"h7/1";
/// The server name the dialer sends. Raw public keys carry no names, so
/// this is a constant and the verifiers ignore it.
pub const SERVER_NAME: &str = "h7";
/// TLS exporter label for `ConnInfo::channel_binding` (RFC 5705 / 8446 section 7.5).
pub const EXPORTER_LABEL: &[u8] = b"EXPORTER-h7-protowire-handshake";

/// Our own ring provider, never the process default, so another crate
/// installing a default provider cannot change or break these configs.
/// rustls deprecates ring's provider for lacking post-quantum key exchange;
/// aws-lc-rs has it but needs a heavier C toolchain on every platform H7
/// builds for (the same choice as `h7-server`).
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn certified_key(provider: &CryptoProvider, key: &Keypair) -> Result<Arc<CertifiedKey>, WireError> {
    let pkcs8 = key.pkcs8_der().map_err(|_| WireError::BadKey)?;
    // rustls needs an owned key, so this is a plain copy that is not
    // zeroized when rustls drops it (and ring keeps its own expanded key for
    // the life of the config anyway); only the original zeroizes.
    let der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8.to_vec()));
    let signing = provider.key_provider.load_private_key(der)?;
    let spki = key.public().spki_der().map_err(|_| WireError::BadKey)?;
    Ok(Arc::new(CertifiedKey::new(
        vec![CertificateDer::from(spki)],
        signing,
    )))
}

/// Verifies the peer's raw public key in both directions: a well-formed
/// ed25519 SPKI and a valid TLS 1.3 signature. Never decides admission.
#[derive(Debug)]
struct RawEd25519 {
    algs: WebPkiSupportedAlgorithms,
}

impl RawEd25519 {
    fn check(end_entity: &CertificateDer<'_>) -> Result<(), TlsError> {
        PublicKey::from_spki_der(end_entity.as_ref())
            .map(|_| ())
            .map_err(|_| TlsError::InvalidCertificate(CertificateError::BadEncoding))
    }

    fn tls13(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature_with_raw_key(
            msg,
            &SubjectPublicKeyInfoDer::from(cert.as_ref()),
            dss,
            &self.algs,
        )
    }

    fn no_tls12() -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("TLS 1.2 is never offered".into()))
    }
}

impl ServerCertVerifier for RawEd25519 {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        RawEd25519::check(end_entity)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        RawEd25519::no_tls12()
    }

    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.tls13(msg, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for RawEd25519 {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        RawEd25519::check(end_entity)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        RawEd25519::no_tls12()
    }

    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.tls13(msg, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// quinn's default stream receive window.
const DEFAULT_STREAM_WINDOW: u64 = 1_250_000;
/// Room for a frame's varint length prefix.
const FRAME_HEADER: u64 = 16;

/// Keep-alives every 5 s keep NAT bindings open; 30 s of silence ends the
/// connection. The stream receive window fits one whole frame of
/// `max_frame` bytes (never below quinn's default), so a frame never waits
/// on the reader halfway through; `QuicTransport` sets it, the plain
/// configs below keep the default.
pub(crate) fn transport(max_frame: usize) -> Arc<quinn::TransportConfig> {
    let mut t = quinn::TransportConfig::default();
    let window = u64::try_from(max_frame)
        .unwrap_or(u64::MAX)
        .saturating_add(FRAME_HEADER)
        .max(DEFAULT_STREAM_WINDOW);
    t.stream_receive_window(quinn::VarInt::from_u64(window).unwrap_or(quinn::VarInt::MAX));
    t.keep_alive_interval(Some(Duration::from_secs(5)));
    t.max_idle_timeout(Some(quinn::IdleTimeout::from(quinn::VarInt::from_u32(
        30_000,
    ))));
    Arc::new(t)
}

/// The listening side: presents `key`, requires the dialer's raw public key.
pub fn server_config(key: &Keypair) -> Result<quinn::ServerConfig, WireError> {
    let provider = provider();
    let ck = certified_key(&provider, key)?;
    let verifier = Arc::new(RawEd25519 {
        algs: provider.signature_verification_algorithms,
    });
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(ck)));
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls)
        .map_err(|_| WireError::QuicCrypto)?;
    let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    cfg.transport_config(transport(0));
    Ok(cfg)
}

/// The dialing side: presents `key`, requires the listener's raw public key.
pub fn client_config(key: &Keypair) -> Result<quinn::ClientConfig, WireError> {
    let provider = provider();
    let ck = certified_key(&provider, key)?;
    let verifier = Arc::new(RawEd25519 {
        algs: provider.signature_verification_algorithms,
    });
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(ck)));
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls)
        .map_err(|_| WireError::QuicCrypto)?;
    let mut cfg = quinn::ClientConfig::new(Arc::new(crypto));
    cfg.transport_config(transport(0));
    Ok(cfg)
}

/// The peer's ed25519 key from its TLS raw public key.
pub fn peer_key(conn: &quinn::Connection) -> Option<[u8; 32]> {
    let identity = conn.peer_identity()?;
    let certs = identity.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    let first = certs.first()?;
    PublicKey::from_spki_der(first.as_ref())
        .ok()
        .map(|k| k.to_bytes())
}
