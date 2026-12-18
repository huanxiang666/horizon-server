//! Trusted Geyser/Floodgate handshake data: AES-128-GCM verified Bedrock identity.

use aes_gcm::{Aes128Gcm, KeyInit, Nonce, aead::Aead};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use mod_api::{Flow, PlayerHandshakeEvent, ServerHost, Text};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const HEADER: &[u8] = b"^Floodgate^>";
const KEY_LEN: usize = 16;
const IV_LEN: usize = 12;
const TAG_LEN: usize = 16;
const TRUST_TTL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct TrustedBedrock {
    pub username: String,
    pub address: String,
    pub ip: String,
    expires: Instant,
}

#[derive(Debug, Default)]
pub struct FloodgateState {
    pending: HashMap<(String, String), TrustedBedrock>,
}

fn normalize_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn key_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = std::env::var_os("HORIZON_FLOODGATE_KEY") {
        candidates.push(PathBuf::from(path));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("gateways/geyser/key.pem"));
        candidates.push(cwd.join("geyser/key.pem"));
    }
    candidates
}

fn read_key() -> Result<Vec<u8>, String> {
    for path in key_candidates() {
        if !path.is_file() {
            continue;
        }
        let bytes =
            std::fs::read(&path).map_err(|error| format!("读取 Floodgate 密钥失败: {error}"))?;
        if bytes.len() != KEY_LEN {
            return Err(format!(
                "Floodgate 密钥长度必须为 {KEY_LEN} 字节，实际为 {}",
                bytes.len()
            ));
        }
        return Ok(bytes);
    }
    Err("未找到 Floodgate 密钥文件（gateways/geyser/key.pem）".to_string())
}

fn parse_floodgate_payload(segment: &str, key: &[u8]) -> Result<TrustedBedrock, String> {
    let Some(rest) =
        segment.strip_prefix(std::str::from_utf8(HEADER).map_err(|error| error.to_string())?)
    else {
        return Err("缺少 Floodgate 头".to_string());
    };
    let Some((iv_b64, cipher_b64)) = rest.split_once('!') else {
        return Err("缺少 Floodgate 分隔符".to_string());
    };
    let iv = STANDARD
        .decode(iv_b64)
        .map_err(|_| "Floodgate IV Base64 无效".to_string())?;
    if iv.len() != IV_LEN {
        return Err("Floodgate IV 长度错误".to_string());
    }
    let ciphertext = STANDARD
        .decode(cipher_b64)
        .map_err(|_| "Floodgate 密文 Base64 无效".to_string())?;
    if ciphertext.len() < TAG_LEN {
        return Err("Floodgate 密文长度不足".to_string());
    }
    let cipher = Aes128Gcm::new_from_slice(key).map_err(|_| "Floodgate 密钥无效".to_string())?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&iv), ciphertext.as_ref())
        .map_err(|_| "Floodgate GCM 校验失败".to_string())?;
    let text = String::from_utf8(plaintext).map_err(|_| "Floodgate 明文不是 UTF-8".to_string())?;
    let fields: Vec<&str> = text.split('\0').collect();
    if fields.len() != 12 {
        return Err(format!("Floodgate 字段数量错误: {}", fields.len()));
    }
    if fields[0].is_empty() || fields[1].is_empty() || fields[2].is_empty() {
        return Err("Floodgate 身份字段为空".to_string());
    }
    for index in [3, 5, 6, 10] {
        fields[index]
            .parse::<i32>()
            .map_err(|_| format!("Floodgate 字段 {index} 不是整数"))?;
    }
    if !matches!(fields[9], "0" | "1") {
        return Err("Floodgate fromProxy 字段无效".to_string());
    }
    Ok(TrustedBedrock {
        username: fields[1].to_string(),
        address: String::new(),
        ip: if fields[7].is_empty() {
            "unknown".to_string()
        } else {
            fields[7].to_string()
        },
        expires: Instant::now() + TRUST_TTL,
    })
}

fn key_for(username: &str, address: &str) -> (String, String) {
    (normalize_name(username), address.to_string())
}

pub fn player_handshake(
    state: &Mutex<FloodgateState>,
    _host: &mut dyn ServerHost,
    event: &mut PlayerHandshakeEvent<'_>,
) -> Flow {
    let Some((plain_host, segment)) = event.host.split_once('\0') else {
        return Flow::Continue;
    };
    if !segment.starts_with(std::str::from_utf8(HEADER).unwrap_or("^Floodgate^>")) {
        return Flow::Continue;
    }
    let key = match read_key() {
        Ok(key) => key,
        Err(error) => {
            log::warn!("floodgate: {error}");
            event.cancelled = true;
            *event.reason = Some(Text::literal("Floodgate 密钥不可用，拒绝基岩身份连接。"));
            return Flow::Cancel;
        }
    };
    let mut identity = match parse_floodgate_payload(segment, &key) {
        Ok(identity) => identity,
        Err(error) => {
            log::warn!("floodgate: handshake rejected: {error}");
            event.cancelled = true;
            *event.reason = Some(Text::literal("Floodgate 身份校验失败。"));
            return Flow::Cancel;
        }
    };
    identity.address = event.address.to_string();
    let mut state = state.lock().unwrap_or_else(|poison| poison.into_inner());
    let now = Instant::now();
    state.pending.retain(|_, entry| entry.expires > now);
    state
        .pending
        .insert(key_for(&identity.username, &identity.address), identity);
    *event.host = plain_host.to_string();
    Flow::Continue
}

pub fn consume(
    state: &Mutex<FloodgateState>,
    username: &str,
    address: &str,
) -> Option<TrustedBedrock> {
    let mut state = state.lock().unwrap_or_else(|poison| poison.into_inner());
    let now = Instant::now();
    state.pending.retain(|_, entry| entry.expires > now);
    state.pending.remove(&key_for(username, address))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floodgate_header_is_exact() {
        assert_eq!(HEADER, b"^Floodgate^>");
        assert_eq!(HEADER.len(), 12);
    }

    #[test]
    fn malformed_segment_is_rejected() {
        let key = [0u8; 16];
        assert!(parse_floodgate_payload("^Floodgate^>bad", &key).is_err());
        assert!(parse_floodgate_payload("not-floodgate", &key).is_err());
    }

    #[test]
    fn independent_aes_gcm_vector_round_trips() {
        let key: Vec<u8> = (0..16).collect();
        let segment = "^Floodgate^>oKGio6Slpqeoqaqr!m4Z63hr7XGnhKNlhP3fCYGHbED23Jw2fFSBBq3K9v5ialEVLZ7WvI3/v4vav6TnjkmRieAKyuNyyNuC/iQkETfEBs6QOBPikqYVmewuV6oh5tCLJPo/bZME=";
        let identity = parse_floodgate_payload(segment, &key).unwrap();
        assert_eq!(identity.username, "BedrockPlayer");
        let mut tampered = segment.as_bytes().to_vec();
        let last = tampered.len() - 1;
        tampered[last] = if tampered[last] == b'A' { b'B' } else { b'A' };
        assert!(parse_floodgate_payload(std::str::from_utf8(&tampered).unwrap(), &key).is_err());
    }
}
