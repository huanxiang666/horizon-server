//! PROXY protocol (v1 text, v2 binary) from the local proxy in front of the game.
//!
//! ViaProxy connects from loopback, so without this header every player would look
//! like `127.0.0.1`. With `horizon-proxy-protocol = true` in `server.properties`
//! the listener reads the header before the Minecraft handshake and uses the source
//! address it carries for logging, bans, status and the mods. Only a loopback peer
//! may send the header (see `admit` in `lan/mod.rs`); anyone else is closed before
//! anything is read.

use std::{
    io::Read,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
};

/// The 12-byte signature that starts a version 2 header.
const V2_SIGNATURE: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";
/// The longest version 1 line, CRLF included.
const V1_MAX_LINE: usize = 107;
/// A version 2 address block longer than this is refused instead of allocated.
const V2_MAX_BODY: usize = 4096;

/// Read one PROXY protocol header from `stream` and return the client address it names.
/// Bytes after the header stay unread for the Minecraft handshake.
pub(super) fn read_from(stream: &mut TcpStream) -> Result<SocketAddr, String> {
    let mut head = [0u8; 12];
    stream
        .read_exact(&mut head)
        .map_err(|error| format!("reading PROXY header: {error}"))?;
    if head == V2_SIGNATURE {
        let mut fixed = [0u8; 4];
        stream
            .read_exact(&mut fixed)
            .map_err(|error| format!("reading PROXY v2 header: {error}"))?;
        let length = usize::from(u16::from_be_bytes([fixed[2], fixed[3]]));
        if length > V2_MAX_BODY {
            return Err(format!(
                "PROXY v2 address block is too long ({length} bytes)"
            ));
        }
        let mut body = vec![0u8; length];
        stream
            .read_exact(&mut body)
            .map_err(|error| format!("reading PROXY v2 address block: {error}"))?;
        return parse_v2(fixed, &body);
    }
    if head.starts_with(b"PROXY ") {
        let mut line = head.to_vec();
        let mut byte = [0u8; 1];
        while !line.ends_with(b"\n") {
            if line.len() >= V1_MAX_LINE {
                return Err("PROXY v1 line is too long".into());
            }
            stream
                .read_exact(&mut byte)
                .map_err(|error| format!("reading PROXY v1 line: {error}"))?;
            line.push(byte[0]);
        }
        return parse_v1(&line);
    }
    Err("connection did not start with a PROXY protocol header".into())
}

fn parse_v1(line: &[u8]) -> Result<SocketAddr, String> {
    let text = std::str::from_utf8(line).map_err(|_| "PROXY v1 line is not UTF-8".to_string())?;
    let text = text
        .strip_suffix("\r\n")
        .ok_or_else(|| "PROXY v1 line does not end in CRLF".to_string())?;
    let mut parts = text.split(' ');
    if parts.next() != Some("PROXY") {
        return Err("PROXY v1 line has no PROXY prefix".into());
    }
    let protocol = parts
        .next()
        .ok_or_else(|| "PROXY v1 line has no protocol".to_string())?;
    if protocol == "UNKNOWN" {
        return Err("PROXY v1 UNKNOWN carries no client address".into());
    }
    let source: IpAddr = parts
        .next()
        .ok_or_else(|| "PROXY v1 line has no source address".to_string())?
        .parse()
        .map_err(|_| "PROXY v1 source is not an IP address".to_string())?;
    let destination: IpAddr = parts
        .next()
        .ok_or_else(|| "PROXY v1 line has no destination address".to_string())?
        .parse()
        .map_err(|_| "PROXY v1 destination is not an IP address".to_string())?;
    let source_port: u16 = parts
        .next()
        .ok_or_else(|| "PROXY v1 line has no source port".to_string())?
        .parse()
        .map_err(|_| "PROXY v1 source port is not a port".to_string())?;
    let destination_port: u16 = parts
        .next()
        .ok_or_else(|| "PROXY v1 line has no destination port".to_string())?
        .parse()
        .map_err(|_| "PROXY v1 destination port is not a port".to_string())?;
    let _ = destination_port;
    if parts.next().is_some() {
        return Err("PROXY v1 line has trailing fields".into());
    }
    match (protocol, source, destination) {
        ("TCP4", IpAddr::V4(_), IpAddr::V4(_)) | ("TCP6", IpAddr::V6(_), IpAddr::V6(_)) => {}
        _ => {
            return Err(format!(
                "PROXY v1 protocol {protocol} does not match its addresses"
            ));
        }
    }
    Ok(SocketAddr::new(source, source_port))
}

fn parse_v2(fixed: [u8; 4], body: &[u8]) -> Result<SocketAddr, String> {
    let version = fixed[0] >> 4;
    let command = fixed[0] & 0x0f;
    if version != 2 {
        return Err(format!("PROXY protocol version {version} is not 2"));
    }
    match command {
        0 => return Err("PROXY v2 LOCAL command carries no client address".into()),
        1 => {}
        other => return Err(format!("unknown PROXY v2 command {other}")),
    }
    match fixed[1] {
        0x11 => {
            if body.len() < 12 {
                return Err("PROXY v2 TCP4 address block is too short".into());
            }
            let source = Ipv4Addr::new(body[0], body[1], body[2], body[3]);
            let port = u16::from_be_bytes([body[8], body[9]]);
            Ok(SocketAddr::new(IpAddr::V4(source), port))
        }
        0x21 => {
            if body.len() < 36 {
                return Err("PROXY v2 TCP6 address block is too short".into());
            }
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&body[..16]);
            let port = u16::from_be_bytes([body[32], body[33]]);
            Ok(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        family => Err(format!(
            "PROXY v2 address family {family:#04x} is not TCP over IPv4 or IPv6"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, thread};

    #[test]
    fn v1_tcp4_names_the_source_address() {
        let line = b"PROXY TCP4 203.0.113.7 10.0.0.1 51000 25565\r\n";
        let address = parse_v1(line).unwrap();
        assert_eq!(address, "203.0.113.7:51000".parse::<SocketAddr>().unwrap());
    }

    #[test]
    fn v1_tcp6_and_unknown_are_handled() {
        let line = b"PROXY TCP6 2001:db8::1 2001:db8::2 51000 25565\r\n";
        assert_eq!(
            parse_v1(line).unwrap(),
            "[2001:db8::1]:51000".parse::<SocketAddr>().unwrap()
        );
        assert!(parse_v1(b"PROXY UNKNOWN\r\n").is_err());
        assert!(parse_v1(b"PROXY TCP4 ::1 ::1 1 2\r\n").is_err());
    }

    /// The shape ViaProxy 3.5.0 sends: v2 TCP4 plus a seven-byte TLV.
    #[test]
    fn v2_tcp4_with_tlv_names_the_source_address() {
        let fixed = [0x21, 0x11, 0x00, 0x13];
        let mut body = Vec::new();
        body.extend_from_slice(&[203, 0, 113, 7]);
        body.extend_from_slice(&[10, 0, 0, 1]);
        body.extend_from_slice(&51000u16.to_be_bytes());
        body.extend_from_slice(&25565u16.to_be_bytes());
        body.extend_from_slice(&[0xe0, 0x00, 0x04, 0x00, 0x00, 0x00, 0x2f]);
        let address = parse_v2(fixed, &body).unwrap();
        assert_eq!(address, "203.0.113.7:51000".parse::<SocketAddr>().unwrap());
    }

    #[test]
    fn v2_tcp6_and_bad_family_are_handled() {
        let fixed = [0x21, 0x21, 0x00, 0x24];
        let mut body = Vec::new();
        body.extend_from_slice(&"2001:db8::1".parse::<Ipv6Addr>().unwrap().octets());
        body.extend_from_slice(&"2001:db8::2".parse::<Ipv6Addr>().unwrap().octets());
        body.extend_from_slice(&51000u16.to_be_bytes());
        body.extend_from_slice(&25565u16.to_be_bytes());
        assert_eq!(
            parse_v2(fixed, &body).unwrap(),
            "[2001:db8::1]:51000".parse::<SocketAddr>().unwrap()
        );
        assert!(parse_v2([0x21, 0x12, 0x00, 0x0c], &body[..12]).is_err());
        assert!(parse_v2([0x20, 0x11, 0x00, 0x0c], &body[..12]).is_err());
    }

    #[test]
    fn reads_the_header_and_leaves_the_handshake_bytes() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let source = read_from(&mut stream).unwrap();
            let mut rest = [0u8; 5];
            stream.read_exact(&mut rest).unwrap();
            (source, rest)
        });
        let mut client = TcpStream::connect(address).unwrap();
        let mut packet = Vec::new();
        packet.extend_from_slice(&V2_SIGNATURE);
        packet.extend_from_slice(&[0x21, 0x11, 0x00, 0x0c]);
        packet.extend_from_slice(&[203, 0, 113, 7, 10, 0, 0, 1]);
        packet.extend_from_slice(&51000u16.to_be_bytes());
        packet.extend_from_slice(&25565u16.to_be_bytes());
        packet.extend_from_slice(b"hello");
        std::io::Write::write_all(&mut client, &packet).unwrap();
        let (source, rest) = server.join().unwrap();
        assert_eq!(source, "203.0.113.7:51000".parse::<SocketAddr>().unwrap());
        assert_eq!(&rest, b"hello");
    }
}
