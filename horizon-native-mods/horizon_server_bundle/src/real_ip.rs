//! Resolve a proxy player's real source IP.
//!
//! Horizon sees the TCP peer, which is `127.0.0.1` for both ViaProxy and Geyser.
//! ViaProxy writes the real address in its `[AUTH]` log line; that is the only
//! information available without changing the proxy protocol. Bedrock players
//! use the address inside the verified Floodgate payload instead.

/// Remove ANSI CSI sequences from a ViaProxy log line.
fn strip_ansi(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == 0x1b && index + 1 < bytes.len() && bytes[index + 1] == b'[' {
            index += 2;
            while index < bytes.len() && !(0x40..=0x7e).contains(&bytes[index]) {
                index += 1;
            }
            index = (index + 1).min(bytes.len());
            continue;
        }
        if let Some(ch) = input[index..].chars().next() {
            out.push(ch);
            index += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn address_without_port(value: &str) -> Option<String> {
    let value = value.trim();
    if value.starts_with('[') {
        let close = value.find(']')?;
        return Some(value[1..close].to_string());
    }
    value
        .rsplit_once(':')
        .map(|(host, _)| host.to_string())
        .or_else(|| Some(value.to_string()))
}

/// Find the newest ViaProxy `[AUTH]` line for `player_name` in
/// `gateways/viaproxy/run.log`. Returns the fallback when the line is absent
/// or the log is not readable.
pub fn viaproxy_ip(player_name: &str, fallback: &str) -> String {
    for path in ["gateways/viaproxy/run.log", "viaproxy/run.log"] {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        if let Some(ip) = find_auth_ip(&text, player_name) {
            return ip;
        }
    }
    fallback.to_string()
}

fn find_auth_ip(text: &str, player_name: &str) -> Option<String> {
    for line in text.lines().rev() {
        let line = strip_ansi(line);
        let Some(marker) = line.find("[AUTH] (") else {
            continue;
        };
        let rest = &line[marker + "[AUTH] (".len()..];
        let Some(end) = rest.find(')') else {
            continue;
        };
        let inside = &rest[..end];
        let Some((address, name)) = inside.split_once(" | ") else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case(player_name) {
            if let Some(ip) = address_without_port(address) {
                return Some(ip);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_and_port() {
        let line = "\u{1b}[34m[08:01:02]\u{1b}[0m [AUTH] (192.168.0.43:53524 | Tester) Filling player data";
        let clean = strip_ansi(line);
        assert!(clean.contains("[AUTH] (192.168.0.43:53524 | Tester)"));
        assert_eq!(
            address_without_port("192.168.0.43:53524").unwrap(),
            "192.168.0.43"
        );
    }

    #[test]
    fn parses_bracketed_ipv6() {
        assert_eq!(address_without_port("[::1]:25565").unwrap(), "::1");
    }
}
