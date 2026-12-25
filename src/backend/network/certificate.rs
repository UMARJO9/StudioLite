//! The certificate authority that lets the inspector read HTTPS. It is made on this computer and
//! its key never leaves it; only debug builds of the user's own application are told to trust it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, date_time_ymd,
};
use rustls::ServerConfig;
use rustls::crypto::{CryptoProvider, ring};
use rustls::pki_types::PrivatePkcs8KeyDer;

use crate::backend::error::{AppError, AppResult};

/// `ring` rather than the newer `aws-lc-rs`: it builds on Windows without CMake and NASM.
#[allow(deprecated)]
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

fn failed(error: impl std::fmt::Display) -> AppError {
    AppError::Network(trf!("сертификат: {error}", "certificate: {error}"))
}

pub struct Authority {
    issuer: Issuer<'static, KeyPair>,
    pem: String,
    /// One key serves all hosts: making a key for each would slow down the first request.
    host_key: KeyPair,
    /// By host and whether it is for HTTP/2.
    hosts: Mutex<HashMap<(String, bool), Arc<ServerConfig>>>,
}

fn authority_params() -> AppResult<CertificateParams> {
    let mut params = CertificateParams::new(Vec::new()).map_err(failed)?;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.not_before = date_time_ymd(2020, 1, 1);
    params.not_after = date_time_ymd(2049, 1, 1);
    let name = &mut params.distinguished_name;
    name.push(DnType::CommonName, "StudioLite Network Inspector");
    Ok(params)
}

/// Only the owner may read the file.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(text.as_bytes())
}

impl Authority {
    fn new(key: KeyPair, pem: Option<String>) -> AppResult<Self> {
        let params = authority_params()?;
        let pem = match pem {
            Some(pem) => pem,
            None => params.self_signed(&key).map_err(failed)?.pem(),
        };
        Ok(Self {
            issuer: Issuer::new(params, key),
            pem,
            host_key: KeyPair::generate().map_err(failed)?,
            hosts: Default::default(),
        })
    }

    /// The one made earlier, or a new one the first time.
    pub fn load(folder: &Path) -> AppResult<Self> {
        let (key_file, pem_file) = (folder.join("network-ca.key"), folder.join("network-ca.pem"));
        let stored = std::fs::read_to_string(&key_file)
            .ok()
            .zip(std::fs::read_to_string(&pem_file).ok());
        if let Some((key, pem)) = stored
            && let Ok(key) = KeyPair::from_pem(&key)
            && pem.contains("END CERTIFICATE")
        {
            return Self::new(key, Some(pem));
        }
        let key = KeyPair::generate().map_err(failed)?;
        let key_pem = key.serialize_pem();
        let authority = Self::new(key, None)?;
        std::fs::create_dir_all(folder)?;
        write_private(&key_file, &key_pem)?;
        std::fs::write(&pem_file, &authority.pem)?;
        Ok(authority)
    }

    /// The certificate applications have to trust.
    pub fn pem(&self) -> &str {
        &self.pem
    }

    /// What to answer an application with that wants to talk to `host`.
    /// `two` is for HTTP/2 instead of HTTP/1.1.
    pub fn server_config(&self, host: &str, two: bool) -> AppResult<Arc<ServerConfig>> {
        let place = (host.to_string(), two);
        if let Some(config) = self.hosts.lock().unwrap().get(&place) {
            return Ok(config.clone());
        }
        let mut params = CertificateParams::new(vec![host.to_string()]).map_err(failed)?;
        params.not_before = date_time_ymd(2020, 1, 1);
        params.not_after = date_time_ymd(2049, 1, 1);
        params.distinguished_name = Default::default();
        params
            .distinguished_name
            .push(DnType::CommonName, "StudioLite");
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        let certificate = params.signed_by(&self.host_key, &self.issuer);
        let certificate = certificate.map_err(failed)?;
        let key = PrivatePkcs8KeyDer::from(self.host_key.serialize_der());
        let mut config = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(failed)?
            .with_no_client_auth()
            .with_single_cert(vec![certificate.der().clone()], key.into())
            .map_err(failed)?;
        let protocol: &[u8] = if two { b"h2" } else { b"http/1.1" };
        config.alpn_protocols = vec![protocol.to_vec()];
        let config = Arc::new(config);
        let mut hosts = self.hosts.lock().unwrap();
        hosts.insert(place, config.clone());
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_made_once() {
        let folder = std::env::temp_dir().join(format!("studiolite-ca-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let first = Authority::load(&folder).unwrap();
        let second = Authority::load(&folder).unwrap();
        assert_eq!(first.pem(), second.pem());
        assert_eq!(
            first.issuer.key().serialize_der(),
            second.issuer.key().serialize_der()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let key = std::fs::metadata(folder.join("network-ca.key")).unwrap();
            assert_eq!(key.permissions().mode() & 0o777, 0o600);
        }
        assert!(second.server_config("example.com", false).is_ok());
        assert!(second.server_config("10.0.0.1", true).is_ok());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
