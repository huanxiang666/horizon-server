//! Self-signed HTTPS identity for the panel. The certificate and key live under
//! `.horizon-panel/` so a browser warning only has to be accepted once, and the
//! certificate can be downloaded for trusting it.

use base64::Engine as _;
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

const PANEL_DIR: &str = ".horizon-panel";
const CERT_FILE: &str = "panel-cert.der";
const KEY_FILE: &str = "panel-key.der";

pub struct Identity {
    pub config: Arc<ServerConfig>,
    pub cert_der: Vec<u8>,
    pub fingerprint: String,
    pub cert_path: PathBuf,
}

pub fn load_or_generate(dir: &Path, bind_ip: Option<IpAddr>) -> Result<Identity, String> {
    let panel_dir = dir.join(PANEL_DIR);
    fs::create_dir_all(&panel_dir).map_err(|e| format!("{}: {e}", panel_dir.display()))?;
    let cert_path = panel_dir.join(CERT_FILE);
    let key_path = panel_dir.join(KEY_FILE);
    if cert_path.is_file() && key_path.is_file() {
        if let (Ok(cert), Ok(key)) = (fs::read(&cert_path), fs::read(&key_path))
            && let Ok(config) = build_config(cert.clone(), key)
        {
            let fingerprint = fingerprint(&cert);
            return Ok(Identity {
                config: Arc::new(config),
                cert_der: cert,
                fingerprint,
                cert_path,
            });
        }
    }
    let mut names: Vec<String> = ["localhost", "127.0.0.1", "::1", "g8.work", "www.g8.work"]
        .into_iter()
        .map(str::to_string)
        .collect();
    if let Some(ip) = bind_ip
        && !ip.is_unspecified()
        && !names.iter().any(|name| name == &ip.to_string())
    {
        names.push(ip.to_string());
    }
    if let Some(host) = hostname()
        && !host.is_empty()
        && !names.iter().any(|name| name == &host)
    {
        names.push(host);
    }
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(names).map_err(|e| format!("生成自签证书失败: {e}"))?;
    let cert_der = cert.der().to_vec();
    let key_der = signing_key.serialize_der();
    write_file(&cert_path, &cert_der, false)?;
    write_file(&key_path, &key_der, true)?;
    let config = build_config(cert_der.clone(), key_der)?;
    let fingerprint = fingerprint(&cert_der);
    Ok(Identity {
        config: Arc::new(config),
        cert_der,
        fingerprint,
        cert_path,
    })
}

fn build_config(cert: Vec<u8>, key: Vec<u8>) -> Result<ServerConfig, String> {
    let certs = vec![CertificateDer::from(cert)];
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key));
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS 协议配置失败: {e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("TLS 证书加载失败: {e}"))
}

fn write_file(path: &Path, bytes: &[u8], private: bool) -> Result<(), String> {
    fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if private { 0o600 } else { 0o644 };
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
    Ok(())
}

fn hostname() -> Option<String> {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            fs::read_to_string("/etc/hostname")
                .ok()
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
        })
}

fn fingerprint(cert: &[u8]) -> String {
    Sha256::digest(cert)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

pub fn pem(cert_der: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(cert_der);
    let mut out = String::from("-----BEGIN CERTIFICATE-----\n");
    for chunk in encoded.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push('\n');
    }
    out.push_str("-----END CERTIFICATE-----\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_a_self_signed_certificate() {
        let dir = std::env::temp_dir().join(format!("horizon-panel-tls-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let identity = load_or_generate(&dir, Some("127.0.0.1".parse().unwrap())).unwrap();
        assert!(identity.cert_path.is_file());
        assert_eq!(identity.fingerprint.len(), 32 * 3 - 1);
        assert!(pem(&identity.cert_der).starts_with("-----BEGIN CERTIFICATE-----"));
        let again = load_or_generate(&dir, None).unwrap();
        assert_eq!(again.fingerprint, identity.fingerprint);
        let _ = fs::remove_dir_all(&dir);
    }
}
