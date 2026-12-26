//! A SOCKS5 client (RFC 1928; user name and password from RFC 1929) for
//! the account's proxy: TCP CONNECT for script WebSockets and the checks,
//! UDP ASSOCIATE for the game connection's relay. Host names go to the proxy
//! as names (ATYP 3), so the proxy looks them up, never this machine. Only
//! the proxy's own host name is looked up here (it isn't Roblox's), and not
//! even that when rove-web's handoff names the address it checked.
use super::spec::{self, ProxySpec};
use rove_client_core::transport::UdpRelay;
use std::{
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket},
    time::{Duration, Instant},
};

/// Why the proxy couldn't be used: the stage a join ends with (`proxy_*`)
/// and a sentence for the person, which names the proxy only by its label.
#[derive(Debug)]
pub struct Failure {
    pub stage: &'static str,
    pub message: String,
}

impl Failure {
    fn new(stage: &'static str, message: impl Into<String>) -> Self {
        Self { stage, message: message.into() }
    }
}

pub const UNREACHABLE: &str = "proxy_unreachable";
pub const AUTH_FAILED: &str = "proxy_auth_failed";
pub const UDP_UNSUPPORTED: &str = "proxy_udp_unsupported";

/// The sentence for a proxy that can't carry the game connection.
pub const NO_UDP: &str = "This proxy can't carry UDP, which Roblox's game connection needs. Rove won't join through it (and won't fall back to your real address).";

/// Where a connection through the proxy goes.
#[derive(Clone, Copy, Debug)]
pub enum Target<'a> {
    Address(SocketAddr),
    Name(&'a str, u16),
}

impl<'a> Target<'a> {
    /// An IP literal is sent as an address, anything else as a name.
    pub fn of(host: &'a str, port: u16) -> Self {
        match host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
            Ok(ip) => Self::Address(SocketAddr::new(ip, port)),
            Err(_) => Self::Name(host, port),
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Address(SocketAddr::V4(address)) => {
                out.push(1);
                out.extend_from_slice(&address.ip().octets());
                out.extend_from_slice(&address.port().to_be_bytes());
            }
            Self::Address(SocketAddr::V6(address)) => {
                out.push(4);
                out.extend_from_slice(&address.ip().octets());
                out.extend_from_slice(&address.port().to_be_bytes());
            }
            Self::Name(name, port) => {
                let name = name.as_bytes();
                if name.is_empty() || name.len() > 255 {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "host name too long for SOCKS5"));
                }
                out.push(3);
                out.push(name.len() as u8);
                out.extend_from_slice(name);
                out.extend_from_slice(&port.to_be_bytes());
            }
        }
        Ok(())
    }
}

/// The SOCKS5 UDP header for a datagram to a host by name (the proxy
/// resolves it): RSV, FRAG 0, ATYP 3, the name, the port.
pub fn udp_header_for_name(name: &str, port: u16) -> Vec<u8> {
    let mut header = vec![0, 0, 0];
    let _ = Target::Name(name, port).encode(&mut header);
    header
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(io::Error::new(io::ErrorKind::TimedOut, "deadline passed"))
    } else {
        Ok(left)
    }
}

/// The proxy's addresses: the one its handoff names (`addr`, the address
/// rove-web checked), never looked up again; else its host's (a lookup only
/// when that is a name).
pub(super) fn proxy_addresses(spec: &ProxySpec) -> Result<Vec<SocketAddr>, Failure> {
    if let Some(addr) = spec.addr {
        return Ok(vec![addr]);
    }
    let label = spec.label();
    let addresses: Vec<SocketAddr> = (spec.host.as_str(), spec.port)
        .to_socket_addrs()
        .map_err(|_| Failure::new(UNREACHABLE, format!("Rove couldn't look up the address of the account's proxy ({label})")))?
        .collect();
    if addresses.is_empty() {
        return Err(Failure::new(UNREACHABLE, format!("The account's proxy ({label}) has no address")));
    }
    Ok(addresses)
}

fn io_reason(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::ConnectionRefused => "the connection was refused",
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "it didn't answer in time",
        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::UnexpectedEof => {
            "it closed the connection"
        }
        io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => "it can't be reached from here",
        _ => "the connection failed",
    }
}

/// Connects to the proxy and signs in. The stream keeps timeouts bounded
/// by `deadline`; callers clear them once the handshake is done.
fn open(spec: &ProxySpec, deadline: Instant) -> Result<TcpStream, Failure> {
    let label = spec.label();
    let unreachable = |error: &io::Error| {
        Failure::new(UNREACHABLE, format!("Rove couldn't reach the account's proxy ({label}): {}", io_reason(error)))
    };
    let mut last = io::Error::new(io::ErrorKind::TimedOut, "no address");
    let mut connected = None;
    for address in proxy_addresses(spec)? {
        let Ok(left) = remaining(deadline) else { break };
        match TcpStream::connect_timeout(&address, left.min(Duration::from_secs(8))) {
            Ok(stream) => {
                connected = Some(stream);
                break;
            }
            Err(error) => last = error,
        }
    }
    let mut stream = connected.ok_or_else(|| unreachable(&last))?;
    let _ = stream.set_nodelay(true);
    let step = |stream: &mut TcpStream| -> io::Result<()> {
        let left = remaining(deadline)?;
        stream.set_read_timeout(Some(left))?;
        stream.set_write_timeout(Some(left))
    };
    // Greeting: no sign-in, and user name/password when the setting has them.
    let greeting: &[u8] = if spec.has_auth() { &[5, 2, 0, 2] } else { &[5, 1, 0] };
    let mut choice = [0u8; 2];
    step(&mut stream)
        .and_then(|()| stream.write_all(greeting))
        .and_then(|()| stream.read_exact(&mut choice))
        .map_err(|e| unreachable(&e))?;
    if choice[0] != 5 {
        return Err(Failure::new(UNREACHABLE, format!("The account's proxy ({label}) didn't answer as a SOCKS5 proxy")));
    }
    match (choice[1], &spec.user, &spec.password) {
        (0, _, _) => {}
        (2, Some(user), Some(password)) => {
            let (user, password) = (user.expose().as_bytes(), password.expose().as_bytes());
            let mut request = Vec::with_capacity(3 + user.len() + password.len());
            request.push(1);
            request.push(user.len() as u8);
            request.extend_from_slice(user);
            request.push(password.len() as u8);
            request.extend_from_slice(password);
            let mut status = [0u8; 2];
            let sent = step(&mut stream)
                .and_then(|()| stream.write_all(&request))
                .and_then(|()| stream.read_exact(&mut status));
            for byte in request.iter_mut() {
                *byte = 0;
            }
            sent.map_err(|e| unreachable(&e))?;
            if status[1] != 0 {
                return Err(Failure::new(AUTH_FAILED, format!("The account's proxy ({label}) refused its user name and password")));
            }
        }
        (2, _, _) | (0xff, None, _) => {
            return Err(Failure::new(AUTH_FAILED, format!("The account's proxy ({label}) needs a user name and password")));
        }
        (0xff, Some(_), _) => {
            return Err(Failure::new(
                AUTH_FAILED,
                format!("The account's proxy ({label}) doesn't accept a user name and password"),
            ));
        }
        _ => {
            return Err(Failure::new(AUTH_FAILED, format!("The account's proxy ({label}) asked for a sign-in Rove doesn't have")));
        }
    }
    Ok(stream)
}

/// The words for a SOCKS5 reply code.
fn reply_reason(code: u8) -> &'static str {
    match code {
        1 => "a general failure",
        2 => "not allowed by its rules",
        3 => "network unreachable",
        4 => "host unreachable",
        5 => "connection refused",
        6 => "it timed out",
        7 => "it doesn't support that",
        8 => "it doesn't take that kind of address",
        _ => "an unknown error",
    }
}

/// One request (CONNECT 1, UDP ASSOCIATE 3) and its reply: the reply code
/// and BND.ADDR:BND.PORT.
fn request(stream: &mut TcpStream, command: u8, target: Target<'_>, deadline: Instant) -> io::Result<(u8, SocketAddr)> {
    let mut message = vec![5, command, 0];
    target.encode(&mut message)?;
    let left = remaining(deadline)?;
    stream.set_read_timeout(Some(left))?;
    stream.set_write_timeout(Some(left))?;
    stream.write_all(&message)?;
    let mut head = [0u8; 4];
    stream.read_exact(&mut head)?;
    if head[0] != 5 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a SOCKS5 reply"));
    }
    let ip = match head[3] {
        1 => {
            let mut octets = [0u8; 4];
            stream.read_exact(&mut octets)?;
            IpAddr::V4(Ipv4Addr::from(octets))
        }
        4 => {
            let mut octets = [0u8; 16];
            stream.read_exact(&mut octets)?;
            IpAddr::V6(Ipv6Addr::from(octets))
        }
        3 => {
            // A bound address given by name: read past it (unusable here).
            let mut length = [0u8; 1];
            stream.read_exact(&mut length)?;
            let mut name = vec![0u8; length[0] as usize];
            stream.read_exact(&mut name)?;
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        }
        // A failure reply may come without a usable address.
        _ if head[1] != 0 => return Ok((head[1], SocketAddr::from(([0, 0, 0, 0], 0)))),
        _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "unknown SOCKS5 address type")),
    };
    let mut port = [0u8; 2];
    stream.read_exact(&mut port)?;
    Ok((head[1], SocketAddr::new(ip, u16::from_be_bytes(port))))
}

/// A TCP connection to `target` through the proxy, ready for TLS or a
/// WebSocket handshake (no timeouts left set).
pub fn connect(spec: &ProxySpec, target: Target<'_>, deadline: Instant) -> Result<TcpStream, Failure> {
    let mut stream = open(spec, deadline)?;
    let label = spec.label();
    let shown = match target {
        Target::Address(address) => address.to_string(),
        Target::Name(name, port) => format!("{name}:{port}"),
    };
    match request(&mut stream, 1, target, deadline) {
        Ok((0, _)) => {}
        Ok((code, _)) => {
            return Err(Failure::new(
                UNREACHABLE,
                format!("The account's proxy ({label}) couldn't connect to {shown}: {}", reply_reason(code)),
            ))
        }
        Err(error) => {
            return Err(Failure::new(
                UNREACHABLE,
                format!("The account's proxy ({label}) didn't connect to {shown}: {}", io_reason(&error)),
            ))
        }
    }
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    Ok(stream)
}

/// A UDP association for one game connection: the control connection
/// (kept open with TCP keepalive for the whole session), the relay's
/// address and a local UDP socket for it.
pub fn associate(spec: &ProxySpec, deadline: Instant) -> Result<UdpRelay, Failure> {
    let mut stream = open(spec, deadline)?;
    let label = spec.label();
    let proxy_ip = stream.peer_addr().map(|a| a.ip()).unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    // The address we'll send from isn't known to the proxy (NAT), so it is
    // all zeros, as RFC 1928 says.
    let (code, bound) = request(&mut stream, 3, Target::Address(SocketAddr::from(([0, 0, 0, 0], 0))), deadline)
        .map_err(|error| {
            Failure::new(UNREACHABLE, format!("The account's proxy ({label}) didn't answer Rove's UDP request: {}", io_reason(&error)))
        })?;
    match code {
        0 => {}
        // Command not supported, or not allowed: no UDP through this proxy.
        _ => return Err(Failure::new(UDP_UNSUPPORTED, format!("{NO_UDP} (The proxy said: {}.)", reply_reason(code)))),
    }
    if bound.port() == 0 {
        return Err(Failure::new(UDP_UNSUPPORTED, format!("{NO_UDP} (The proxy gave no relay port.)")));
    }
    let relay = relay_address(bound, proxy_ip);
    let socket = UdpSocket::bind(if relay.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })
        .map_err(|_| Failure::new(UDP_UNSUPPORTED, "Rove couldn't open a UDP socket for the proxy's relay"))?;
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    keep_alive(&stream);
    Ok(UdpRelay { socket, relay, control: stream })
}

/// Where an association's datagrams go: the relay the proxy named
/// (BND.ADDR:BND.PORT), or the proxy's own address with that port when it
/// named none (0.0.0.0) or when a proxy out on the internet named one in a
/// private network or on this machine (any of its addresses, its public one
/// too). A proxy behind NAT names its own interface that way, and taking it
/// as given would send this machine's datagrams inside its own network
/// instead of to the proxy.
fn relay_address(bound: SocketAddr, proxy: IpAddr) -> SocketAddr {
    if bound.ip().is_unspecified() || (spec::outside(proxy) && !spec::outside(bound.ip())) {
        SocketAddr::new(proxy, bound.port())
    } else {
        bound
    }
}

/// TCP keepalive on the association's control connection, so NAT between
/// here and the proxy doesn't forget it while the game connection is idle
/// on TCP for hours.
fn keep_alive(stream: &TcpStream) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let fd = stream.as_raw_fd();
        let set = |level: libc::c_int, name: libc::c_int, value: libc::c_int| {
            // SAFETY: a valid socket descriptor and a c_int option value.
            unsafe {
                libc::setsockopt(
                    fd,
                    level,
                    name,
                    (&value as *const libc::c_int).cast(),
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                );
            }
        };
        set(libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1);
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            set(libc::IPPROTO_TCP, libc::TCP_KEEPIDLE, 60);
            set(libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, 20);
            set(libc::IPPROTO_TCP, libc::TCP_KEEPCNT, 6);
        }
        #[cfg(target_os = "macos")]
        set(libc::IPPROTO_TCP, libc::TCP_KEEPALIVE, 60);
    }
    #[cfg(not(unix))]
    let _ = stream;
}

/// Whether an association's control connection is still open.
pub fn still_open(control: &TcpStream) -> bool {
    if control.set_nonblocking(true).is_err() {
        return false;
    }
    let mut byte = [0u8; 1];
    let open = match control.peek(&mut byte) {
        Ok(0) => false,
        Ok(_) => true,
        Err(error) => error.kind() == io::ErrorKind::WouldBlock,
    };
    let _ = control.set_nonblocking(false);
    open
}

#[cfg(test)]
pub(crate) mod fake {
    //! A SOCKS5 server in a thread, for tests: what it was asked, and a UDP
    //! relay that answers every datagram with a STUN-like echo.
    use super::*;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[derive(Default, Debug)]
    pub struct Seen {
        pub methods: Vec<u8>,
        pub credentials: Option<(String, String)>,
        pub commands: Vec<(u8, u8)>,
        pub names: Vec<String>,
    }

    pub struct Behaviour {
        /// The method it picks (0, 2 or 0xff).
        pub method: u8,
        pub password: &'static str,
        /// Reply code for UDP ASSOCIATE.
        pub associate: u8,
    }

    /// Serves `connections` handshakes; returns its address and what it saw.
    pub fn serve(behaviour: Behaviour, connections: usize) -> (SocketAddr, Arc<Mutex<Seen>>, UdpSocket) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let relay = UdpSocket::bind("127.0.0.1:0").unwrap();
        let relay_port = relay.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let record = seen.clone();
        std::thread::spawn(move || {
            for _ in 0..connections {
                let Ok((mut stream, _)) = listener.accept() else { return };
                let record = record.clone();
                let password = behaviour.password;
                let (method, associate) = (behaviour.method, behaviour.associate);
                std::thread::spawn(move || {
                    let mut head = [0u8; 2];
                    if stream.read_exact(&mut head).is_err() {
                        return;
                    }
                    let mut methods = vec![0u8; head[1] as usize];
                    let _ = stream.read_exact(&mut methods);
                    record.lock().unwrap().methods = methods;
                    let _ = stream.write_all(&[5, method]);
                    if method == 0xff {
                        return;
                    }
                    if method == 2 {
                        let mut version = [0u8; 2];
                        let _ = stream.read_exact(&mut version);
                        let mut user = vec![0u8; version[1] as usize];
                        let _ = stream.read_exact(&mut user);
                        let mut length = [0u8; 1];
                        let _ = stream.read_exact(&mut length);
                        let mut pass = vec![0u8; length[0] as usize];
                        let _ = stream.read_exact(&mut pass);
                        let (user, pass) = (String::from_utf8(user).unwrap(), String::from_utf8(pass).unwrap());
                        let ok = pass == password;
                        record.lock().unwrap().credentials = Some((user, pass));
                        let _ = stream.write_all(&[1, if ok { 0 } else { 1 }]);
                        if !ok {
                            return;
                        }
                    }
                    let mut request = [0u8; 4];
                    if stream.read_exact(&mut request).is_err() {
                        return;
                    }
                    record.lock().unwrap().commands.push((request[1], request[3]));
                    match request[3] {
                        1 => {
                            let mut rest = [0u8; 6];
                            let _ = stream.read_exact(&mut rest);
                        }
                        3 => {
                            let mut length = [0u8; 1];
                            let _ = stream.read_exact(&mut length);
                            let mut name = vec![0u8; length[0] as usize + 2];
                            let _ = stream.read_exact(&mut name);
                            name.truncate(length[0] as usize);
                            record.lock().unwrap().names.push(String::from_utf8(name).unwrap());
                        }
                        _ => return,
                    }
                    let code = if request[1] == 3 { associate } else { 0 };
                    // BND.ADDR 0.0.0.0: "use the address you reached me at".
                    let mut reply = vec![5, code, 0, 1, 0, 0, 0, 0];
                    reply.extend_from_slice(&relay_port.to_be_bytes());
                    let _ = stream.write_all(&reply);
                    // A CONNECT leads nowhere here: close it at once. An
                    // association's control connection stays until the client closes it.
                    if request[1] != 3 {
                        return;
                    }
                    let mut sink = [0u8; 64];
                    while matches!(stream.read(&mut sink), Ok(n) if n > 0) {}
                });
            }
        });
        (address, seen, relay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(address: SocketAddr, credentials: &str) -> ProxySpec {
        ProxySpec::parse(&format!("socks5://{credentials}{address}")).unwrap()
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    #[test]
    fn connect_sends_host_names_to_the_proxy_and_signs_in() {
        let (address, seen, _relay) =
            fake::serve(fake::Behaviour { method: 2, password: "p@ss", associate: 0 }, 1);
        let stream = connect(&spec(address, "alice:p%40ss@"), Target::of("users.roblox.com", 443), soon()).unwrap();
        drop(stream);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.methods, vec![0, 2]);
        assert_eq!(seen.credentials, Some(("alice".into(), "p@ss".into())));
        // CONNECT (1) with a host name (ATYP 3): resolved by the proxy.
        assert_eq!(seen.commands, vec![(1, 3)]);
        assert_eq!(seen.names, vec!["users.roblox.com".to_owned()]);
    }

    #[test]
    fn sign_in_failures_have_their_own_stage_and_never_show_the_password() {
        let (address, _, _relay) = fake::serve(fake::Behaviour { method: 2, password: "right", associate: 0 }, 1);
        let failure = connect(&spec(address, "alice:hunter2@"), Target::of("1.2.3.4", 443), soon()).unwrap_err();
        assert_eq!(failure.stage, AUTH_FAILED);
        assert!(!failure.message.contains("hunter2") && !failure.message.contains("alice"), "{}", failure.message);
        let (address, _, _relay) = fake::serve(fake::Behaviour { method: 0xff, password: "", associate: 0 }, 1);
        let failure = connect(&spec(address, ""), Target::of("1.2.3.4", 443), soon()).unwrap_err();
        assert_eq!(failure.stage, AUTH_FAILED);
        assert!(failure.message.contains("needs a user name and password"), "{}", failure.message);
        // Nothing listening: unreachable.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let failure = connect(&spec(closed, ""), Target::of("1.2.3.4", 443), soon()).unwrap_err();
        assert_eq!(failure.stage, UNREACHABLE);
    }

    #[test]
    fn associate_gives_the_relay_and_refuses_proxies_without_udp() {
        let (address, seen, relay) = fake::serve(fake::Behaviour { method: 0, password: "", associate: 0 }, 2);
        let association = associate(&spec(address, ""), soon()).unwrap();
        // BND.ADDR 0.0.0.0 means the proxy's own address.
        assert_eq!(association.relay, relay.local_addr().unwrap());
        assert!(still_open(&association.control));
        assert_eq!(seen.lock().unwrap().commands, vec![(3, 1)]);
        drop(association);
        let (address, _, _relay) = fake::serve(fake::Behaviour { method: 0, password: "", associate: 7 }, 1);
        let failure = associate(&spec(address, ""), soon()).unwrap_err();
        assert_eq!(failure.stage, UDP_UNSUPPORTED);
        assert!(failure.message.starts_with(NO_UDP), "{}", failure.message);
    }

    #[test]
    fn a_handoffs_checked_address_is_where_the_proxy_is_reached_and_its_name_is_never_looked_up() {
        let (address, seen, relay) = fake::serve(fake::Behaviour { method: 2, password: "p", associate: 0 }, 2);
        // A name that can't be looked up (.invalid, RFC 6761): only the
        // checked address can lead to the proxy.
        let text = format!("socks5://alice:p@proxy.invalid:{}\naddr {address}\n", address.port());
        let spec = spec::from_file_text(&text).unwrap();
        assert_eq!(proxy_addresses(&spec).unwrap(), vec![address]);
        drop(connect(&spec, Target::of("users.roblox.com", 443), soon()).unwrap());
        let association = associate(&spec, soon()).unwrap();
        assert_eq!(association.relay, relay.local_addr().unwrap());
        assert_eq!(seen.lock().unwrap().commands, vec![(1, 3), (3, 1)]);
        // Without it the name is looked up, and fails.
        let unchecked = spec::from_file_text(&format!("socks5://alice:p@proxy.invalid:{}", address.port())).unwrap();
        assert_eq!(connect(&unchecked, Target::of("users.roblox.com", 443), soon()).unwrap_err().stage, UNREACHABLE);
    }

    #[test]
    fn a_relay_inside_a_private_network_is_reached_at_a_public_proxys_own_address() {
        let at = |text: &str| text.parse::<SocketAddr>().unwrap();
        let public = "8.8.4.4".parse::<IpAddr>().unwrap();
        // No address, or this machine, a private network or the metadata
        // address from a proxy out on the internet: the proxy's own.
        for bound in ["0.0.0.0:40000", "127.0.0.1:40000", "10.0.0.5:40000", "169.254.169.254:40000", "[::1]:40000"] {
            assert_eq!(relay_address(at(bound), public), SocketAddr::new(public, 40000), "{bound}");
        }
        // A relay at this machine's own address (its public one on a
        // server) from a proxy out there: the proxy's own too.
        if let Some(own) = spec::own_address_for_tests() {
            assert_eq!(relay_address(SocketAddr::new(own, 40000), public), SocketAddr::new(public, 40000), "{own}");
        }
        // A relay on another public address is taken as given.
        assert_eq!(relay_address(at("1.1.1.1:40000"), public), at("1.1.1.1:40000"));
        // A proxy on this machine or its network (tests, a person's own) keeps its relay.
        let local = "127.0.0.1".parse::<IpAddr>().unwrap();
        assert_eq!(relay_address(at("127.0.0.1:40000"), local), at("127.0.0.1:40000"));
        assert_eq!(relay_address(at("10.0.0.5:40000"), local), at("10.0.0.5:40000"));
        assert_eq!(relay_address(at("0.0.0.0:40000"), local), at("127.0.0.1:40000"));
    }

    #[test]
    fn udp_headers_name_hosts_for_the_proxy() {
        assert_eq!(
            udp_header_for_name("stun.l.google.com", 19302),
            [&[0u8, 0, 0, 3, 17][..], b"stun.l.google.com", &19302u16.to_be_bytes()].concat()
        );
    }
}
