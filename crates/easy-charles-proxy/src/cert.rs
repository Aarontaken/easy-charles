use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};
use rcgen::{BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair};
use rustls::crypto::ring;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::TlsAcceptor;

pub struct CertAuthority {
    cert_pem: String,
    cert: CertificateDer<'static>,
    rcgen_cert: rcgen::Certificate,
    rcgen_key: KeyPair,
    /// Cache of `TlsAcceptor`s keyed by SNI host. Generating a fresh RSA
    /// key + signed leaf cert per CONNECT was the dominant cost (and the
    /// reason a busy browser would exhaust the fd table before any
    /// requests completed).
    acceptor_cache: RwLock<HashMap<String, TlsAcceptor>>,
}

impl CertAuthority {
    pub fn load_or_create(data_dir: &Path) -> Result<Self> {
        fs::create_dir_all(data_dir)?;

        let cert_path = data_dir.join("easy-charles-ca.pem");
        let key_path = data_dir.join("easy-charles-ca-key.pem");

        if cert_path.exists() && key_path.exists() {
            return Self::load_existing(&cert_path, &key_path);
        }

        let mut params = CertificateParams::new(Vec::new())?;
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params
            .distinguished_name
            .push(DnType::CommonName, "easy-charles Local Root CA");
        let key = KeyPair::generate()?;
        let cert = params.self_signed(&key)?;

        fs::write(&cert_path, cert.pem())?;
        fs::write(&key_path, key.serialize_pem())?;
        Self::restrict_private_key_permissions(&key_path)?;

        Self::load_existing(&cert_path, &key_path)
    }

    #[cfg(unix)]
    fn restrict_private_key_permissions(path: &Path) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(())
    }

    #[cfg(not(unix))]
    fn restrict_private_key_permissions(_path: &Path) -> Result<()> {
        Ok(())
    }

    fn load_existing(cert_path: &Path, key_path: &Path) -> Result<Self> {
        let cert_pem = fs::read_to_string(cert_path)?;
        let key_pem = fs::read_to_string(key_path)?;
        let rcgen_key = KeyPair::from_pem(&key_pem)?;
        let rcgen_cert =
            rcgen::CertificateParams::from_ca_cert_pem(&cert_pem)?.self_signed(&rcgen_key)?;

        let cert = CertificateDer::from_pem_slice(cert_pem.as_bytes())
            .context("missing CA certificate")?;
        Ok(Self {
            cert_pem,
            cert,
            rcgen_cert,
            rcgen_key,
            acceptor_cache: RwLock::new(HashMap::new()),
        })
    }

    pub fn cert_pem(&self) -> &str {
        &self.cert_pem
    }

    pub fn cert_path(&self, data_dir: &Path) -> PathBuf {
        data_dir.join("easy-charles-ca.pem")
    }

    pub fn build_acceptor(&self, host: &str) -> Result<TlsAcceptor> {
        if let Some(cached) = self
            .acceptor_cache
            .read()
            .expect("acceptor cache poisoned")
            .get(host)
        {
            return Ok(cached.clone());
        }

        let acceptor = self.build_acceptor_uncached(host)?;

        let mut cache = self
            .acceptor_cache
            .write()
            .expect("acceptor cache poisoned");
        // Another caller might have raced us; reuse their entry rather than
        // overwriting it so previously handed-out acceptors stay valid.
        Ok(cache.entry(host.to_string()).or_insert(acceptor).clone())
    }

    fn build_acceptor_uncached(&self, host: &str) -> Result<TlsAcceptor> {
        let mut params = CertificateParams::new(vec![host.to_string()])?;
        params.distinguished_name.push(DnType::CommonName, host);
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let leaf_key = KeyPair::generate()?;
        let leaf_cert = params.signed_by(&leaf_key, &self.rcgen_cert, &self.rcgen_key)?;

        let provider = ring::default_provider();
        let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf_cert.der().clone(), self.cert.clone()],
                PrivateKeyDer::from(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
            )?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];

        Ok(TlsAcceptor::from(Arc::new(config)))
    }
}
