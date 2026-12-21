//! HTTPS identity for the panel. By default a self-signed certificate and key live
//! under `.horizon-panel/`; an administrator can install a custom PEM certificate
//! and key, which takes precedence over the generated pair.

use base64::Engine as _;
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};
use rustls_pemfile::{certs, private_key};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::BufReader,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

const PANEL_DIR: &str = ".horizon-panel";
const CERT_FILE: &str = "panel-cert.der";
const KEY_FILE: &str = "panel-key.der";
const CUSTOM_CERT_FILE: &str = "panel-cert.pem";
const CUSTOM_KEY_FILE: &str = "panel-key.pem";

pub struct Identity {
    pub config: Arc<ServerConfig>,
    pub cert_der: Vec<u8>,
    pub chain_der: Vec<Vec<u8>>,
    pub fingerprint: String,
    pub cert_path: PathBuf,
    pub custom: bool,
}

fn panel_dir(dir: &Path) -> PathBuf {
    dir.join(PANEL_DIR)
}

fn custom_paths(dir: &Path) -> (PathBuf, PathBuf) {
    (panel_dir(dir).join(CUSTOM_CERT_FILE), panel_dir(dir).join(CUSTOM_KEY_FILE))
}

fn self_signed_paths(dir: &Path) -> (PathBuf, PathBuf) {
    (panel_dir(dir).join(CERT_FILE), panel_dir(dir).join(KEY_FILE))
}

pub fn load_or_generate(dir: &Path, bind_ip: Option<IpAddr>) -> Result<Identity, String> {
    let panel = panel_dir(dir);
    fs::create_dir_all(&panel).map_err(|e| format!("{}: {e}", panel.display()))?;
    let (custom_cert, custom_key) = custom_paths(dir);
    if custom_cert.is_file() && custom_key.is_file() {
        match fs::read_to_string(&custom_cert)
            .and_then(|cert| fs::read_to_string(&custom_key).map(|key| (cert, key)))
            .map_err(|e| format!("{PANEL_DIR}: {e}"))
        {
            Ok((cert, key)) => match parse_pem(&cert, &key) {
                Ok((config, chain, leaf, fingerprint)) => {
                    return Ok(Identity {
                        config: Arc::new(config),
                        cert_der: leaf,
                        chain_der: chain,
                        fingerprint,
                        cert_path: custom_cert,
                        custom: true,
                    });
                }
                Err(error) => {
                    eprintln!("自定义证书无法加载，回退到自签证书: {error}");
                }
            },
            Err(error) => {
                eprintln!("自定义证书无法读取，回退到自签证书: {error}");
            }
        }
    }
    let (cert_path, key_path) = self_signed_paths(dir);
    if cert_path.is_file() && key_path.is_file() {
        if let (Ok(cert), Ok(key)) = (fs::read(&cert_path), fs::read(&key_path)) {
            let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key));
            if let Ok(config) = build_config(vec![cert.clone()], key) {
                let fingerprint = fingerprint(&cert);
                return Ok(Identity {
                    config: Arc::new(config),
                    cert_der: cert.clone(),
                    chain_der: vec![cert],
                    fingerprint,
                    cert_path,
                    custom: false,
                });
            }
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
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der));
    let config = build_config(vec![cert_der.clone()], key)?;
    let fingerprint = fingerprint(&cert_der);
    Ok(Identity {
        config: Arc::new(config),
        cert_der: cert_der.clone(),
        chain_der: vec![cert_der],
        fingerprint,
        cert_path,
        custom: false,
    })
}

fn parse_pem(cert_pem: &str, key_pem: &str) -> Result<(ServerConfig, Vec<Vec<u8>>, Vec<u8>, String), String> {
    if cert_pem.len() > 1_000_000 || key_pem.len() > 1_000_000 {
        return Err("证书或私钥文件过大。".into());
    }
    let mut reader = BufReader::new(cert_pem.as_bytes());
    let chain: Vec<CertificateDer<'static>> = certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("证书 PEM 解析失败: {e}"))?;
    if chain.is_empty() {
        return Err("证书文件里没有找到 PEM 证书（需要 -----BEGIN CERTIFICATE-----）。".into());
    }
    let mut key_reader = BufReader::new(key_pem.as_bytes());
    let key = private_key(&mut key_reader)
        .map_err(|e| format!("私钥 PEM 解析失败: {e}"))?
        .ok_or_else(|| "私钥文件里没有找到 PEM 私钥。".to_string())?;
    let chain_der: Vec<Vec<u8>> = chain.iter().map(|cert| cert.to_vec()).collect();
    let leaf = chain_der.first().cloned().ok_or_else(|| "证书链为空。".to_string())?;
    let config = build_config(chain_der.clone(), key)?;
    let fingerprint = fingerprint(&leaf);
    Ok((config, chain_der, leaf, fingerprint))
}

fn build_config(chain: Vec<Vec<u8>>, key: PrivateKeyDer<'static>) -> Result<ServerConfig, String> {
    let certs = chain.into_iter().map(CertificateDer::from).collect();
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS 协议配置失败: {e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("TLS 证书加载失败: {e}"))
}

/// Validate and install an administrator-supplied PEM certificate/key pair.
pub fn install_pem(dir: &Path, cert_pem: &str, key_pem: &str) -> Result<Identity, String> {
    let panel = panel_dir(dir);
    fs::create_dir_all(&panel).map_err(|e| format!("{}: {e}", panel.display()))?;
    let (config, chain, leaf, fingerprint) = parse_pem(cert_pem, key_pem)?;
    let (custom_cert, custom_key) = custom_paths(dir);
    write_file(&custom_key, key_pem.as_bytes(), true)?;
    write_file(&custom_cert, cert_pem.as_bytes(), false)?;
    Ok(Identity {
        config: Arc::new(config),
        cert_der: leaf,
        chain_der: chain,
        fingerprint,
        cert_path: custom_cert,
        custom: true,
    })
}

/// Remove a custom certificate and return to the generated self-signed one.
pub fn reset_self_signed(dir: &Path, bind_ip: Option<IpAddr>) -> Result<Identity, String> {
    let (custom_cert, custom_key) = custom_paths(dir);
    for path in [custom_cert, custom_key] {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
    }
    load_or_generate(dir, bind_ip)
}

fn write_file(path: &Path, bytes: &[u8], private: bool) -> Result<(), String> {
    fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if private { 0o600 } else { 0o644 };
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|e| format!("{}: {e}", path.display()))?;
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

pub fn pem_chain(chain: &[Vec<u8>]) -> String {
    chain.iter().map(|cert| pem(cert)).collect()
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
        assert!(!identity.custom);
        assert_eq!(identity.fingerprint.len(), 32 * 3 - 1);
        assert!(pem(&identity.cert_der).starts_with("-----BEGIN CERTIFICATE-----"));
        let again = load_or_generate(&dir, None).unwrap();
        assert_eq!(again.fingerprint, identity.fingerprint);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn installs_a_custom_pem_and_can_reset() {
        let dir = std::env::temp_dir().join(format!("horizon-panel-tls-custom-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let generated = load_or_generate(&dir, Some("127.0.0.1".parse().unwrap())).unwrap();
        let cert = pem(&generated.cert_der);
        let key = {
            let key = fs::read(dir.join(PANEL_DIR).join(KEY_FILE)).unwrap();
            let key = signing_key_from_der(&key);
            key
        };
        let installed = install_pem(&dir, &cert, &key).unwrap();
        assert!(installed.custom);
        assert_eq!(installed.fingerprint, generated.fingerprint);
        let reset = reset_self_signed(&dir, None).unwrap();
        assert!(!reset.custom);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_custom_certificate_falls_back_to_self_signed() {
        let dir = std::env::temp_dir().join(format!("horizon-panel-tls-bad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(PANEL_DIR)).unwrap();
        fs::write(dir.join(PANEL_DIR).join(CUSTOM_CERT_FILE), "not a certificate").unwrap();
        fs::write(dir.join(PANEL_DIR).join(CUSTOM_KEY_FILE), "not a key").unwrap();
        let identity = load_or_generate(&dir, Some("127.0.0.1".parse().unwrap())).unwrap();
        assert!(!identity.custom);
        assert!(identity.cert_path.is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    fn signing_key_from_der(key: &[u8]) -> String {
        // rcgen's PKCS#8 DER can be wrapped as PEM for the parser; the test only checks
        // that a custom installation path works, not a different key identity.
        let encoded = base64::engine::general_purpose::STANDARD.encode(key);
        let mut out = String::from("-----BEGIN PRIVATE KEY-----\n");
        for chunk in encoded.as_bytes().chunks(64) {
            out.push_str(&String::from_utf8_lossy(chunk));
            out.push('\n');
        }
        out.push_str("-----END PRIVATE KEY-----\n");
        out
    }
}
