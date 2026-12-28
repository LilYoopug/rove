//! What the proxy shows the world: the address TCP connections leave from
//! (an HTTPS lookup through it) and the one UDP leaves from (a STUN binding
//! request, RFC 8489, through its relay). Neither talks to Roblox.
use super::{socks5, spec::ProxySpec};
use rove_client_core::transport::{socks5_udp_header, socks5_udp_payload, UdpRelay};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::{Duration, Instant},
};

/// Public STUN servers, asked by name through the relay (the proxy looks
/// them up); if none answers that way, by address too, since some relays
/// only take addresses. Those addresses are looked up through the proxy as
/// well (DNS over TCP to a public resolver), so this machine looks up no
/// name at all. Neither name is Roblox's.
const STUN_SERVERS: [(&str, u16); 2] = [("stun.l.google.com", 19302), ("stun.cloudflare.com", 3478)];
/// Public resolvers, reached through the proxy for those lookups.
const RESOLVERS: [&str; 2] = ["1.1.1.1:53", "8.8.8.8:53"];

/// Plain-text "what is my IP" services, asked over HTTPS through the proxy.
const EXIT_LOOKUPS: [&str; 2] = ["https://api.ipify.org", "https://checkip.amazonaws.com"];

const MAGIC: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];

fn transaction_id() -> [u8; 12] {
    use std::hash::{BuildHasher, Hasher};
    let mut id = [0u8; 12];
    for chunk in id.chunks_mut(8) {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        let bytes = hasher.finish().to_le_bytes();
        chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
    id
}

fn binding_request(id: &[u8; 12]) -> Vec<u8> {
    let mut message = vec![0x00, 0x01, 0x00, 0x00];
    message.extend_from_slice(&MAGIC);
    message.extend_from_slice(id);
    message
}

/// The mapped address in a STUN binding success response for `id`.
pub fn mapped_address(message: &[u8], id: &[u8; 12]) -> Option<SocketAddr> {
    if message.len() < 20 || message[0..2] != [0x01, 0x01] || message[4..8] != MAGIC || &message[8..20] != id {
        return None;
    }
    let length = u16::from_be_bytes([message[2], message[3]]) as usize;
    let body = message.get(20..20 + length)?;
    let mut plain = None;
    let mut at = 0;
    while at + 4 <= body.len() {
        let kind = u16::from_be_bytes([body[at], body[at + 1]]);
        let size = u16::from_be_bytes([body[at + 2], body[at + 3]]) as usize;
        let value = body.get(at + 4..at + 4 + size)?;
        let xor = kind == 0x0020;
        if (xor || kind == 0x0001) && value.len() >= 8 {
            let mut port = u16::from_be_bytes([value[2], value[3]]);
            if xor {
                port ^= 0x2112;
            }
            let address = match (value[1], value.len()) {
                (1, 8) => {
                    let mut octets = [value[4], value[5], value[6], value[7]];
                    if xor {
                        octets.iter_mut().zip(MAGIC).for_each(|(o, m)| *o ^= m);
                    }
                    IpAddr::V4(Ipv4Addr::from(octets))
                }
                (2, 20) => {
                    let mut octets: [u8; 16] = value[4..20].try_into().ok()?;
                    if xor {
                        let key: Vec<u8> = MAGIC.iter().chain(id.iter()).copied().collect();
                        octets.iter_mut().zip(key).for_each(|(o, k)| *o ^= k);
                    }
                    IpAddr::V6(Ipv6Addr::from(octets))
                }
                _ => return None,
            };
            let found = SocketAddr::new(address, port);
            if xor {
                return Some(found);
            }
            plain = Some(found);
        }
        at += 4 + size.div_ceil(4) * 4;
    }
    plain
}

/// The address UDP leaves the proxy from, and the round trip, from a STUN
/// binding request through `relay`. Uses the relay's own socket (blocking),
/// so the mapping is the one the game connection will get.
pub fn udp_exit(spec: &ProxySpec, relay: &UdpRelay, deadline: Instant) -> Result<(SocketAddr, Duration), String> {
    let id = transaction_id();
    let request = binding_request(&id);
    let started = Instant::now();
    let by_name: Vec<Vec<u8>> = STUN_SERVERS
        .iter()
        .map(|(name, port)| [socks5::udp_header_for_name(name, *port), request.clone()].concat())
        .collect();
    let mut by_address: Option<Vec<Vec<u8>>> = None;
    let mut lookup: Option<std::sync::mpsc::Receiver<Vec<SocketAddr>>> = None;
    let mut next_send = started;
    let mut sends = 0u32;
    let mut buffer = [0u8; 2048];
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err("no answer through the proxy's UDP relay".into());
        }
        // No answer to the first round by name: look the servers' addresses
        // up through the proxy, and send to those too once they're known.
        if sends == 1 && lookup.is_none() {
            let (found, results) = std::sync::mpsc::channel();
            let spec = spec.clone();
            let until = deadline;
            std::thread::spawn(move || {
                let addresses = STUN_SERVERS
                    .iter()
                    .filter_map(|(name, port)| Some(SocketAddr::new(IpAddr::V4(resolve_through(&spec, name, until)?), *port)))
                    .collect();
                let _ = found.send(addresses);
            });
            lookup = Some(results);
        }
        if by_address.is_none() {
            if let Some(addresses) = lookup.as_ref().and_then(|results| results.try_recv().ok()) {
                let datagrams: Vec<Vec<u8>> =
                    addresses.into_iter().map(|address| [socks5_udp_header(address), request.clone()].concat()).collect();
                for datagram in &datagrams {
                    let _ = relay.socket.send_to(datagram, relay.relay);
                }
                by_address = Some(datagrams);
            }
        }
        if now >= next_send && sends < 6 {
            for datagram in by_name.iter().chain(by_address.iter().flatten()) {
                let _ = relay.socket.send_to(datagram, relay.relay);
            }
            sends += 1;
            next_send = now + Duration::from_millis(400 * u64::from(sends));
        }
        // Short waits while a lookup is out, so its answer is used at once.
        let mut wait = next_send.min(deadline).saturating_duration_since(Instant::now()).max(Duration::from_millis(5));
        if lookup.is_some() && by_address.is_none() {
            wait = wait.min(Duration::from_millis(50));
        }
        relay.socket.set_read_timeout(Some(wait)).map_err(|e| e.to_string())?;
        match relay.socket.recv_from(&mut buffer) {
            Ok((length, source)) if source == relay.relay => {
                if let Some(mapped) = socks5_udp_payload(&buffer[..length]).and_then(|(_, payload)| mapped_address(payload, &id)) {
                    let _ = relay.socket.set_read_timeout(None);
                    return Ok((mapped, started.elapsed()));
                }
            }
            Ok(_) => {}
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(error) => return Err(format!("the relay failed: {error}")),
        }
    }
}

/// `name`'s first IPv4 address, from a public resolver reached through the
/// proxy (DNS over TCP, RFC 1035 section 4.2.2): never a lookup from here.
fn resolve_through(spec: &ProxySpec, name: &str, deadline: Instant) -> Option<Ipv4Addr> {
    use std::io::{Read, Write};
    let id = transaction_id();
    let mut query = vec![id[0], id[1], 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        query.push(u8::try_from(label.len()).ok().filter(|n| *n > 0 && *n < 64)?);
        query.extend_from_slice(label.as_bytes());
    }
    query.extend_from_slice(&[0, 0, 1, 0, 1]);
    for resolver in RESOLVERS {
        let target = socks5::Target::Address(resolver.parse().ok()?);
        let Ok(mut stream) = socks5::connect(spec, target, deadline) else { continue };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        let _ = stream.set_read_timeout(Some(left));
        let _ = stream.set_write_timeout(Some(left));
        let mut message = (query.len() as u16).to_be_bytes().to_vec();
        message.extend_from_slice(&query);
        let mut length = [0u8; 2];
        if stream.write_all(&message).and_then(|()| stream.read_exact(&mut length)).is_err() {
            continue;
        }
        let mut answer = vec![0u8; u16::from_be_bytes(length) as usize];
        if stream.read_exact(&mut answer).is_ok() {
            if let Some(address) = first_a_record(&answer, [id[0], id[1]]) {
                return Some(address);
            }
        }
    }
    None
}

/// The first A record in a DNS answer to query `id`.
pub fn first_a_record(answer: &[u8], id: [u8; 2]) -> Option<Ipv4Addr> {
    if answer.len() < 12 || answer[0..2] != id || answer[2] & 0x80 == 0 || answer[3] & 0x0f != 0 {
        return None;
    }
    let questions = u16::from_be_bytes([answer[4], answer[5]]);
    let answers = u16::from_be_bytes([answer[6], answer[7]]);
    let skip_name = |mut at: usize| -> Option<usize> {
        loop {
            let length = *answer.get(at)? as usize;
            if length & 0xc0 == 0xc0 {
                return Some(at + 2);
            }
            at += 1 + length;
            if length == 0 {
                return Some(at);
            }
        }
    };
    let mut at = 12;
    for _ in 0..questions {
        at = skip_name(at)? + 4;
    }
    for _ in 0..answers {
        at = skip_name(at)?;
        let header = answer.get(at..at + 10)?;
        let (kind, size) = (u16::from_be_bytes([header[0], header[1]]), u16::from_be_bytes([header[8], header[9]]) as usize);
        let data = answer.get(at + 10..at + 10 + size)?;
        if kind == 1 && size == 4 {
            return Some(Ipv4Addr::new(data[0], data[1], data[2], data[3]));
        }
        at += 10 + size;
    }
    None
}

/// The address TCP connections leave the proxy from, and how long the
/// lookup took, through `agent` (which goes through the proxy).
pub fn tcp_exit(agent: &ureq::Agent) -> Result<(IpAddr, Duration), String> {
    let mut last = String::from("no lookup answered");
    for url in EXIT_LOOKUPS {
        let started = Instant::now();
        match agent.get(url).call() {
            Ok(response) => {
                let text = response.into_string().unwrap_or_default();
                match text.trim().parse::<IpAddr>() {
                    Ok(ip) => return Ok((ip, started.elapsed())),
                    Err(_) => last = "the address lookup answered something else".into(),
                }
            }
            Err(ureq::Error::Status(status, _)) => last = format!("the address lookup answered HTTP {status}"),
            Err(ureq::Error::Transport(failure)) if failure.kind() == ureq::ErrorKind::ProxyUnauthorized => {
                last = "the proxy refused its user name and password".into();
            }
            Err(ureq::Error::Transport(failure)) if failure.kind() == ureq::ErrorKind::ProxyConnect => {
                last = "the proxy wouldn't open a connection for Rove".into();
            }
            Err(ureq::Error::Transport(failure)) => {
                last = match std::error::Error::source(&failure).map(ToString::to_string) {
                    // The SOCKS5 or HTTP proxy's own words (never credentials).
                    Some(cause) if !cause.is_empty() => format!("the connection through the proxy failed ({cause})"),
                    _ => "the connection through the proxy failed".into(),
                };
            }
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_xor_mapped_and_plain_addresses() {
        let id = [7u8; 12];
        let mut response = vec![0x01, 0x01, 0x00, 0x0c];
        response.extend_from_slice(&MAGIC);
        response.extend_from_slice(&id);
        // XOR-MAPPED-ADDRESS 203.0.113.7:54321
        let port = 54321u16 ^ 0x2112;
        let ip = [203u8 ^ 0x21, 0 ^ 0x12, 113 ^ 0xa4, 7 ^ 0x42];
        response.extend_from_slice(&[0x00, 0x20, 0x00, 0x08, 0x00, 0x01]);
        response.extend_from_slice(&port.to_be_bytes());
        response.extend_from_slice(&ip);
        assert_eq!(mapped_address(&response, &id), Some("203.0.113.7:54321".parse().unwrap()));
        // Another transaction's answer isn't ours.
        assert_eq!(mapped_address(&response, &[8u8; 12]), None);
        let mut plain = vec![0x01, 0x01, 0x00, 0x0c];
        plain.extend_from_slice(&MAGIC);
        plain.extend_from_slice(&id);
        plain.extend_from_slice(&[0x00, 0x01, 0x00, 0x08, 0x00, 0x01, 0x04, 0xd2, 198, 51, 100, 9]);
        assert_eq!(mapped_address(&plain, &id), Some("198.51.100.9:1234".parse().unwrap()));
    }

    #[test]
    fn reads_the_first_a_record_past_names_and_cnames() {
        // stun.example (CNAME, compressed) then 198.51.100.4.
        let mut answer = vec![0x12, 0x34, 0x81, 0x80, 0, 1, 0, 2, 0, 0, 0, 0];
        answer.extend_from_slice(&[4, b's', b't', b'u', b'n', 7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0, 0, 1, 0, 1]);
        answer.extend_from_slice(&[0xc0, 12, 0, 5, 0, 1, 0, 0, 0, 60, 0, 2, 0xc0, 12]);
        answer.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 198, 51, 100, 4]);
        assert_eq!(first_a_record(&answer, [0x12, 0x34]), Some(Ipv4Addr::new(198, 51, 100, 4)));
        assert_eq!(first_a_record(&answer, [0, 0]), None);
        let mut failed = answer.clone();
        failed[3] = 0x83; // NXDOMAIN
        assert_eq!(first_a_record(&failed, [0x12, 0x34]), None);
    }

    #[test]
    fn udp_exit_asks_through_the_relay_by_name() {
        let (address, seen, relay) =
            socks5::fake::serve(socks5::fake::Behaviour { method: 0, password: "", associate: 0 }, 1);
        let spec = super::super::spec::ProxySpec::parse(&format!("socks5://{address}")).unwrap();
        let association = socks5::associate(&spec, Instant::now() + Duration::from_secs(5)).unwrap();
        // The fake relay plays the STUN server: it answers the first request.
        let echo = std::thread::spawn(move || {
            let mut buffer = [0u8; 2048];
            relay.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let (length, client) = relay.recv_from(&mut buffer).unwrap();
            let datagram = buffer[..length].to_vec();
            assert_eq!(&datagram[..5], &[0, 0, 0, 3, 17], "by name: the proxy looks the STUN server up");
            let request = &datagram[5 + 17 + 2..];
            let id: [u8; 12] = request[8..20].try_into().unwrap();
            let mut reply = socks5_udp_header("74.125.250.129:19302".parse().unwrap());
            reply.extend_from_slice(&[0x01, 0x01, 0x00, 0x0c]);
            reply.extend_from_slice(&MAGIC);
            reply.extend_from_slice(&id);
            reply.extend_from_slice(&[0x00, 0x20, 0x00, 0x08, 0x00, 0x01]);
            reply.extend_from_slice(&(40000u16 ^ 0x2112).to_be_bytes());
            reply.extend_from_slice(&[198 ^ 0x21, 51 ^ 0x12, 100 ^ 0xa4, 20 ^ 0x42]);
            relay.send_to(&reply, client).unwrap();
        });
        let (mapped, _) = udp_exit(&spec, &association, Instant::now() + Duration::from_secs(5)).unwrap();
        assert_eq!(mapped, "198.51.100.20:40000".parse::<std::net::SocketAddr>().unwrap());
        echo.join().unwrap();
        assert_eq!(seen.lock().unwrap().commands, vec![(3, 1)]);
    }
}
