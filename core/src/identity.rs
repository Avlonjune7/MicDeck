use anyhow::{Context, Result, ensure};
use quinn::{
    Endpoint, TransportConfig,
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
};
use rustls::{
    RootCertStore,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    server::WebPkiClientVerifier,
};
use std::{fs, io::Write, net::SocketAddr, path::Path, sync::Arc, time::Duration};

pub fn init_identity(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let cert = dir.join("cert.der");
    let key = dir.join("key.der");
    ensure!(!key.exists() && !cert.exists(), "identity already exists");
    let pair = rcgen::generate_simple_self_signed(vec!["micdeck.local".into()])?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(key)?
        .write_all(&pair.signing_key.serialize_der())?;
    options.open(cert)?.write_all(pair.cert.der())?;
    Ok(())
}

struct Identity {
    roots: Arc<RootCertStore>,
    cert: Vec<CertificateDer<'static>>,
    key: PrivatePkcs8KeyDer<'static>,
}

impl Identity {
    fn load(dir: &Path) -> Result<Self> {
        let mut roots = RootCertStore::empty();
        let read = |name| fs::read(dir.join(name)).with_context(|| format!("cannot read {name}"));
        roots.add(read("peer.der")?.into())?;
        Ok(Self {
            roots: Arc::new(roots),
            cert: vec![read("cert.der")?.into()],
            key: read("key.der")?.into(),
        })
    }
}

#[expect(
    deprecated,
    reason = "Use Quinn's rustls-ring backend on both hosts, without post-quantum key exchange"
)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn transport() -> Arc<TransportConfig> {
    // Quinn charges per-datagram metadata against both byte limits. Budget a
    // KiB per 984-byte frame so a three-frame capture burst fits before a poll.
    const SLOT: usize = 1024;
    let mut cfg = TransportConfig::default();
    cfg.keep_alive_interval(Some(Duration::from_millis(500)))
        .max_idle_timeout(Some(Duration::from_secs(3).try_into().unwrap()))
        .max_concurrent_bidi_streams(1u32.into())
        .max_concurrent_uni_streams(0u32.into())
        .datagram_send_buffer_size(3 * SLOT)
        .datagram_receive_buffer_size(Some(8 * SLOT));
    Arc::new(cfg)
}

pub fn server(dir: &Path, addr: SocketAddr) -> Result<Endpoint> {
    let id = Identity::load(dir)?;
    let verifier = WebPkiClientVerifier::builder_with_provider(id.roots, provider()).build()?;
    let tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(id.cert, id.key.into())?;
    let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    cfg.transport_config(transport());
    Ok(Endpoint::server(cfg, addr)?)
}

pub fn client(dir: &Path, addr: SocketAddr) -> Result<Endpoint> {
    let id = Identity::load(dir)?;
    let tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(id.roots)
        .with_client_auth_cert(id.cert, id.key.into())?;
    let mut cfg = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    cfg.transport_config(transport());
    let mut ep = Endpoint::client(addr)?;
    ep.set_default_client_config(cfg);
    Ok(ep)
}
