//! Free, accountless P2P NAT traversal (RFC 5389 STUN), Tailscale/WireGuard (`100.64.0.0/10`),
//! and self-hosted signaling/relay candidate discovery for AetherLink.

use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::Duration;

const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const STUN_BINDING_REQUEST: u16 = 0x0001;
const STUN_BINDING_RESPONSE: u16 = 0x0101;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct P2pConnectivityInfo {
    pub lan_ips: Vec<String>,
    pub tailscale_ips: Vec<String>,
    pub stun_reflexive_addr: Option<String>,
    pub stun_servers: Vec<String>,
    pub configured_relays: Vec<String>,
    pub direct_free_no_account: bool,
}

/// Returns true if `ip` is a Tailscale / CGNAT WireGuard address (`100.64.0.0/10`).
pub fn is_tailscale_cgnat(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (o[1] & 0b1100_0000) == 64
        }
        IpAddr::V6(_) => false,
    }
}

/// Build a 20-byte RFC 5389 STUN Binding Request with the given 12-byte transaction ID.
pub fn build_stun_binding_request(tx_id: [u8; 12]) -> [u8; 20] {
    let mut buf = [0u8; 20];
    buf[0..2].copy_from_slice(&STUN_BINDING_REQUEST.to_be_bytes());
    buf[2..4].copy_from_slice(&0u16.to_be_bytes());
    buf[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    buf[8..20].copy_from_slice(&tx_id);
    buf
}

/// Parse an RFC 5389 STUN Binding Response and extract `XOR-MAPPED-ADDRESS` (or `MAPPED-ADDRESS`).
pub fn parse_stun_binding_response(packet: &[u8], expected_tx_id: [u8; 12]) -> Option<SocketAddr> {
    if packet.len() < 20 {
        return None;
    }
    let msg_type = u16::from_be_bytes([packet[0], packet[1]]);
    let msg_len = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    let cookie = u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]);
    if msg_type != STUN_BINDING_RESPONSE || cookie != STUN_MAGIC_COOKIE {
        return None;
    }
    if packet[8..20] != expected_tx_id || packet.len() < 20 + msg_len {
        return None;
    }
    let mut offset = 20usize;
    let end = 20 + msg_len;
    let mut fallback: Option<SocketAddr> = None;
    while offset + 4 <= end {
        let attr_type = u16::from_be_bytes([packet[offset], packet[offset + 1]]);
        let attr_len = u16::from_be_bytes([packet[offset + 2], packet[offset + 3]]) as usize;
        offset += 4;
        if offset + attr_len > end {
            break;
        }
        let val = &packet[offset..offset + attr_len];
        if attr_type == ATTR_XOR_MAPPED_ADDRESS && val.len() >= 8 {
            let family = val[1];
            let xport = u16::from_be_bytes([val[2], val[3]]) ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
            if family == 0x01 && val.len() >= 8 {
                let raw_ip =
                    u32::from_be_bytes([val[4], val[5], val[6], val[7]]) ^ STUN_MAGIC_COOKIE;
                return Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(raw_ip)), xport));
            } else if family == 0x02 && val.len() >= 20 {
                let mut xor_mask = [0u8; 16];
                xor_mask[0..4].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
                xor_mask[4..16].copy_from_slice(&expected_tx_id);
                let mut ip_bytes = [0u8; 16];
                for i in 0..16 {
                    ip_bytes[i] = val[4 + i] ^ xor_mask[i];
                }
                return Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip_bytes)), xport));
            }
        } else if attr_type == ATTR_MAPPED_ADDRESS && val.len() >= 8 && val[1] == 0x01 {
            let port = u16::from_be_bytes([val[2], val[3]]);
            let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
            fallback = Some(SocketAddr::new(IpAddr::V4(ip), port));
        }
        let padded = (attr_len + 3) & !3;
        offset += padded;
    }
    fallback
}

/// Probe a STUN server (`stun:host:port` or `host:port`) over UDP to discover the reflexive public address.
pub fn discover_stun_reflexive_addr(stun_server: &str, timeout: Duration) -> Option<SocketAddr> {
    let host_port = stun_server
        .trim()
        .strip_prefix("stun:")
        .unwrap_or(stun_server.trim());
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.set_read_timeout(Some(timeout)).ok()?;
    sock.set_write_timeout(Some(timeout)).ok()?;
    let tx_id: [u8; 12] = rand::random();
    let req = build_stun_binding_request(tx_id);
    sock.send_to(&req, host_port).ok()?;
    let mut resp = [0u8; 512];
    let (n, _) = sock.recv_from(&mut resp).ok()?;
    parse_stun_binding_response(&resp[..n], tx_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xor_mapped_ipv4_stun_response() {
        let tx_id = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let req = build_stun_binding_request(tx_id);
        assert_eq!(&req[0..2], &[0x00, 0x01]);
        assert_eq!(&req[8..20], &tx_id);

        // Construct synthetic STUN Binding Response with XOR-MAPPED-ADDRESS 203.0.113.5:47299
        let port: u16 = 47299;
        let xport = port ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
        let ip = u32::from(Ipv4Addr::new(203, 0, 113, 5)) ^ STUN_MAGIC_COOKIE;
        let mut resp = Vec::new();
        resp.extend_from_slice(&STUN_BINDING_RESPONSE.to_be_bytes());
        resp.extend_from_slice(&12u16.to_be_bytes());
        resp.extend_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
        resp.extend_from_slice(&tx_id);
        resp.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
        resp.extend_from_slice(&8u16.to_be_bytes());
        resp.push(0);
        resp.push(0x01);
        resp.extend_from_slice(&xport.to_be_bytes());
        resp.extend_from_slice(&ip.to_be_bytes());

        let parsed = parse_stun_binding_response(&resp, tx_id).unwrap();
        assert_eq!(parsed, "203.0.113.5:47299".parse::<SocketAddr>().unwrap());
        assert!(parse_stun_binding_response(&resp, [9u8; 12]).is_none());
    }

    #[test]
    fn detects_tailscale_cgnat_range() {
        assert!(is_tailscale_cgnat("100.64.0.1".parse().unwrap()));
        assert!(is_tailscale_cgnat("100.127.255.254".parse().unwrap()));
        assert!(!is_tailscale_cgnat("192.168.88.4".parse().unwrap()));
        assert!(!is_tailscale_cgnat("100.128.0.1".parse().unwrap()));
    }
}
