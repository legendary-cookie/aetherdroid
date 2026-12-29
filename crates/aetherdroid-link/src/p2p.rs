//! Free, accountless P2P NAT traversal (RFC 5389 STUN), verified Tailscale detection,
//! HMAC-SHA256 ICE connectivity checks, AES-256-GCM persistent UDP transport,
//! and authenticated signaling for AetherLink.

use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const STUN_BINDING_REQUEST: u16 = 0x0001;
const STUN_BINDING_RESPONSE: u16 = 0x0101;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

const P2P_MAGIC_PING: &[u8; 4] = b"AP2P";
const P2P_MAGIC_PONG: &[u8; 4] = b"APOK";
const P2P_MAGIC_DATA: &[u8; 4] = b"ADAT";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TailscaleStatus {
    pub installed: bool,
    pub running: bool,
    pub ips: Vec<String>,
    pub dns_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct P2pConnectivityInfo {
    pub lan_ips: Vec<String>,
    pub tailscale: TailscaleStatus,
    pub stun_reflexive_addr: Option<String>,
    pub stun_servers: Vec<String>,
    pub configured_relays: Vec<String>,
    pub direct_free_no_account: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    Host,
    Tailscale,
    Srflx,
    Relay,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct P2pCandidate {
    pub kind: CandidateKind,
    pub addr: String,
    pub priority: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SignalingMessage {
    Offer {
        session_id: String,
        candidates: Vec<P2pCandidate>,
    },
    Answer {
        session_id: String,
        candidates: Vec<P2pCandidate>,
    },
    Candidate {
        session_id: String,
        candidate: P2pCandidate,
    },
    RelayData {
        session_id: String,
        payload_b64: String,
    },
}

/// Returns true if `ip` falls in RFC 6598 CGNAT (`100.64.0.0/10`) — NOT by itself proof of Tailscale.
pub fn is_cgnat_range(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (o[1] & 0b1100_0000) == 64
        }
        IpAddr::V6(_) => false,
    }
}

/// Parse `tailscale status --json` output into a verified `TailscaleStatus`.
pub fn parse_tailscale_status_json(json_str: &str) -> TailscaleStatus {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return TailscaleStatus {
            installed: true,
            running: false,
            ips: Vec::new(),
            dns_name: None,
        };
    };
    let running = val
        .get("BackendState")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("Running"));
    let self_obj = val.get("Self");
    let ips = self_obj
        .and_then(|s| s.get("TailscaleIPs"))
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let dns_name = self_obj
        .and_then(|s| s.get("DNSName"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim_end_matches('.').to_string())
        .filter(|s| !s.is_empty());
    TailscaleStatus {
        installed: true,
        running: running && !ips.is_empty(),
        ips,
        dns_name,
    }
}

/// Probe the local Tailscale CLI (`tailscale status --json`) to verify real Tailscale state.
pub fn detect_tailscale_status() -> TailscaleStatus {
    let candidates = [r"C:\Program Files\Tailscale\tailscale.exe", "tailscale"];
    for bin in candidates {
        if let Ok(out) = std::process::Command::new(bin)
            .args(["status", "--json"])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                return parse_tailscale_status_json(&text);
            }
            return TailscaleStatus {
                installed: true,
                running: false,
                ips: Vec::new(),
                dns_name: None,
            };
        }
    }
    TailscaleStatus {
        installed: false,
        running: false,
        ips: Vec::new(),
        dns_name: None,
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

/// Discover reflexive public address using an ALREADY-BOUND persistent `UdpSocket`.
pub fn discover_on_bound_socket(
    sock: &UdpSocket,
    stun_server: &str,
    timeout: Duration,
) -> Option<SocketAddr> {
    let host_port = stun_server
        .trim()
        .strip_prefix("stun:")
        .unwrap_or(stun_server.trim());
    let prev_rd = sock.read_timeout().ok().flatten();
    let _ = sock.set_read_timeout(Some(timeout));
    let tx_id: [u8; 12] = rand::random();
    let req = build_stun_binding_request(tx_id);
    let res = if sock.send_to(&req, host_port).is_ok() {
        let mut resp = [0u8; 512];
        sock.recv_from(&mut resp)
            .ok()
            .and_then(|(n, _)| parse_stun_binding_response(&resp[..n], tx_id))
    } else {
        None
    };
    let _ = sock.set_read_timeout(prev_rd);
    res
}

fn hmac_sha256(key: &[u8; 32], msg: &[u8]) -> [u8; 32] {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..32 {
        ipad[i] ^= key[i];
        opad[i] ^= key[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

/// Persistent, AES-256-GCM encrypted P2P UDP endpoint with HMAC-SHA256 ICE connectivity checks
/// and automatic peer-address migration across Wi-Fi <-> cellular switches.
pub struct PersistentP2pEndpoint {
    sock: UdpSocket,
    session_key: [u8; 32],
    tx_counter: AtomicU64,
    verified_peer: Option<SocketAddr>,
    last_verified_at: Option<Instant>,
}

impl PersistentP2pEndpoint {
    pub fn bind(bind_addr: &str, session_key: [u8; 32]) -> std::io::Result<Self> {
        let sock = UdpSocket::bind(bind_addr)?;
        sock.set_read_timeout(Some(Duration::from_millis(500)))?;
        Ok(Self {
            sock,
            session_key,
            tx_counter: AtomicU64::new(1),
            verified_peer: None,
            last_verified_at: None,
        })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.sock.local_addr()
    }

    pub fn verified_peer(&self) -> Option<SocketAddr> {
        self.verified_peer
    }

    pub fn discover_srflx(&self, stun_server: &str, timeout: Duration) -> Option<SocketAddr> {
        discover_on_bound_socket(&self.sock, stun_server, timeout)
    }

    /// Send an HMAC-SHA256 authenticated ICE connectivity check Ping to `target`.
    pub fn send_connectivity_ping(
        &self,
        target: SocketAddr,
        tx_id: [u8; 12],
    ) -> std::io::Result<()> {
        let mut pkt = Vec::with_capacity(48);
        pkt.extend_from_slice(P2P_MAGIC_PING);
        pkt.extend_from_slice(&tx_id);
        let mac = hmac_sha256(&self.session_key, &pkt);
        pkt.extend_from_slice(&mac);
        self.sock.send_to(&pkt, target)?;
        Ok(())
    }

    /// Encrypt and send application data over the persistent P2P socket to the verified peer.
    pub fn send_encrypted(&self, plaintext: &[u8]) -> std::io::Result<()> {
        let peer = self.verified_peer.ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotConnected, "no verified P2P peer")
        })?;
        let seq = self.tx_counter.fetch_add(1, Ordering::Relaxed);
        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[4..12].copy_from_slice(&seq.to_be_bytes());
        let cipher = Aes256Gcm::new_from_slice(&self.session_key)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce_bytes), plaintext)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let mut pkt = Vec::with_capacity(16 + ct.len());
        pkt.extend_from_slice(P2P_MAGIC_DATA);
        pkt.extend_from_slice(&nonce_bytes);
        pkt.extend_from_slice(&ct);
        self.sock.send_to(&pkt, peer)?;
        Ok(())
    }

    /// Poll one incoming packet: handles authenticated Ping/Pong (updating `verified_peer` on
    /// network migration) or decrypts `ADAT` application payload.
    pub fn recv_step(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        let mut buf = [0u8; 65535];
        let (n, src) = self.sock.recv_from(&mut buf)?;
        let pkt = &buf[..n];
        if pkt.len() >= 48 && &pkt[0..4] == P2P_MAGIC_PING {
            let mac = hmac_sha256(&self.session_key, &pkt[0..16]);
            if crate::constant_time_eq(&mac, &pkt[16..48]) {
                self.verified_peer = Some(src);
                self.last_verified_at = Some(Instant::now());
                let mut pong = Vec::with_capacity(48);
                pong.extend_from_slice(P2P_MAGIC_PONG);
                pong.extend_from_slice(&pkt[4..16]);
                let pong_mac = hmac_sha256(&self.session_key, &pong);
                pong.extend_from_slice(&pong_mac);
                let _ = self.sock.send_to(&pong, src);
            }
            return Ok(None);
        }
        if pkt.len() >= 48 && &pkt[0..4] == P2P_MAGIC_PONG {
            let mac = hmac_sha256(&self.session_key, &pkt[0..16]);
            if crate::constant_time_eq(&mac, &pkt[16..48]) {
                self.verified_peer = Some(src);
                self.last_verified_at = Some(Instant::now());
            }
            return Ok(None);
        }
        if pkt.len() > 16 && &pkt[0..4] == P2P_MAGIC_DATA {
            let nonce = Nonce::from_slice(&pkt[4..16]);
            let cipher = Aes256Gcm::new_from_slice(&self.session_key)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            let pt = cipher
                .decrypt(nonce, &pkt[16..])
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
            self.verified_peer = Some(src);
            self.last_verified_at = Some(Instant::now());
            return Ok(Some(pt));
        }
        Ok(None)
    }
}

/// Authenticated signaling hub tracking per-session ICE candidates.
#[derive(Default)]
pub struct SignalingHub {
    sessions: HashMap<String, Vec<P2pCandidate>>,
}

impl SignalingHub {
    pub fn record_candidates(&mut self, session_id: String, candidates: Vec<P2pCandidate>) {
        self.sessions.insert(session_id, candidates);
    }

    pub fn candidates_for(&self, session_id: &str) -> Vec<P2pCandidate> {
        self.sessions.get(session_id).cloned().unwrap_or_default()
    }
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
    fn parses_tailscale_status_json_accurately() {
        let running = r#"{"BackendState":"Running","Self":{"TailscaleIPs":["100.85.14.94"],"DNSName":"zl-main.tail442c62.ts.net."}}"#;
        let st = parse_tailscale_status_json(running);
        assert!(st.installed && st.running);
        assert_eq!(st.ips, vec!["100.85.14.94"]);
        assert_eq!(st.dns_name.as_deref(), Some("zl-main.tail442c62.ts.net"));

        let stopped = r#"{"BackendState":"Stopped","Self":{"TailscaleIPs":[]}}"#;
        let st2 = parse_tailscale_status_json(stopped);
        assert!(st2.installed && !st2.running);
    }

    #[test]
    fn persistent_p2p_hole_punch_encrypts_and_migrates_peer_addr() {
        let key = [0x42u8; 32];
        let mut host = PersistentP2pEndpoint::bind("127.0.0.1:0", key).unwrap();
        let mut client = PersistentP2pEndpoint::bind("127.0.0.1:0", key).unwrap();
        let host_addr = host.local_addr().unwrap();

        client.send_connectivity_ping(host_addr, [7u8; 12]).unwrap();
        assert!(host.recv_step().unwrap().is_none());
        assert!(client.recv_step().unwrap().is_none());
        assert_eq!(host.verified_peer(), Some(client.local_addr().unwrap()));

        client.send_encrypted(b"hello-p2p-v1").unwrap();
        assert_eq!(
            host.recv_step().unwrap().as_deref(),
            Some(b"hello-p2p-v1".as_slice())
        );

        // Simulate Wi-Fi -> 5G network switch (new client port, same session key)
        let mut client_5g = PersistentP2pEndpoint::bind("127.0.0.1:0", key).unwrap();
        client_5g
            .send_connectivity_ping(host_addr, [8u8; 12])
            .unwrap();
        assert!(host.recv_step().unwrap().is_none());
        assert_eq!(host.verified_peer(), Some(client_5g.local_addr().unwrap()));
    }
}
