//! Proxy parsing, system proxy detection, and pure-Rust RFC 1928 / RFC 1929 SOCKS5
//! client + local HTTP-CONNECT-to-SOCKS5 bridge with deterministic CancellationToken cleanup.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use url::Url;

/// Parsed proxy specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProxySpec {
    Http {
        url: String,
        username: Option<String>,
        password: Option<String>,
    },
    Socks5 {
        host: String,
        port: u16,
        username: Option<String>,
        password: Option<String>,
    },
}

fn decode_userinfo_part(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex_nibble(b[i + 1]), hex_nibble(b[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Parse proxy string (`http://`, `https://`, `socks5://`, `socks5h://`, or `host:port`).
pub fn parse_proxy_spec(raw: &str) -> Result<ProxySpec, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty proxy URL".to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Proxy URL cannot contain whitespace or control characters".to_string());
    }
    let normalized = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = Url::parse(&normalized).map_err(|e| format!("Invalid proxy URL: {e}"))?;
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "Proxy URL missing host".to_string())?
        .to_string();
    if parsed.port() == Some(0) {
        return Err("Proxy URL port must be between 1 and 65535".to_string());
    }

    let username = if !parsed.username().is_empty() {
        Some(decode_userinfo_part(parsed.username()))
    } else {
        None
    };
    let password = parsed.password().map(decode_userinfo_part);

    match parsed.scheme().to_ascii_lowercase().as_str() {
        "http" | "https" => Ok(ProxySpec::Http {
            url: normalized,
            username,
            password,
        }),
        "socks5" | "socks5h" => {
            let port = parsed.port().unwrap_or(1080);
            Ok(ProxySpec::Socks5 {
                host,
                port,
                username,
                password,
            })
        }
        other => Err(format!("Unsupported proxy scheme: {other}")),
    }
}

/// Validate and normalize an optional proxy URL (`None` when blank/whitespace).
/// Matches C# `TryValidateProxyUrl`.
pub fn try_validate_proxy_url(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let spec = parse_proxy_spec(trimmed)?;
    match spec {
        ProxySpec::Http { url, .. } => Ok(Some(url)),
        ProxySpec::Socks5 { .. } => Ok(Some(trimmed.to_string())),
    }
}

/// Detect system-configured proxy (Windows Internet Settings registry or env vars).
pub fn detect_system_proxy() -> Option<String> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        {
            let enabled: u32 = key.get_value("ProxyEnable").unwrap_or(0);
            if enabled != 0 {
                if let Ok(server) = key.get_value::<String, _>("ProxyServer") {
                    let s = server.trim();
                    if !s.is_empty() {
                        // Format may be `host:port` or `http=h:p;https=h:p;socks=h:p`.
                        if !s.contains('=') {
                            return Some(if s.contains("://") {
                                s.to_string()
                            } else {
                                format!("http://{s}")
                            });
                        }
                        for part in s.split(';') {
                            if let Some((proto, addr)) = part.split_once('=') {
                                let p = proto.trim().to_ascii_lowercase();
                                let a = addr.trim();
                                if a.is_empty() {
                                    continue;
                                }
                                if p == "https" || p == "http" {
                                    return Some(format!("http://{a}"));
                                }
                                if p == "socks" {
                                    return Some(format!("socks5h://{a}"));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    for key in ["ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Connect to `target_host:target_port` through an RFC 1928 / RFC 1929 SOCKS5 proxy.
pub async fn socks5_connect(
    proxy_addr: &str,
    target_host: &str,
    target_port: u16,
    auth: Option<(&str, &str)>,
) -> io::Result<TcpStream> {
    let mut stream = TcpStream::connect(proxy_addr).await?;
    stream.set_nodelay(true)?;

    // 1. Greeting: VER=5, NMETHODS, METHODS ([0x00] or [0x00, 0x02])
    let greeting: Vec<u8> = if auth.is_some() {
        vec![0x05, 0x02, 0x00, 0x02]
    } else {
        vec![0x05, 0x01, 0x00]
    };
    stream.write_all(&greeting).await?;

    let mut method_choice = [0u8; 2];
    stream.read_exact(&mut method_choice).await?;
    if method_choice[0] != 0x05 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("SOCKS5 invalid version {}", method_choice[0]),
        ));
    }

    match method_choice[1] {
        0x00 => {}
        0x02 => {
            let (user, pass) = auth.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "SOCKS5 server requested username/password auth but none provided",
                )
            })?;
            let ub = user.as_bytes();
            let pb = pass.as_bytes();
            if ub.len() > 255 || pb.len() > 255 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "SOCKS5 credentials exceed 255 bytes",
                ));
            }
            let mut auth_req = Vec::with_capacity(3 + ub.len() + pb.len());
            auth_req.push(0x01); // RFC 1929 subnegotiation v1
            auth_req.push(ub.len() as u8);
            auth_req.extend_from_slice(ub);
            auth_req.push(pb.len() as u8);
            auth_req.extend_from_slice(pb);
            stream.write_all(&auth_req).await?;

            let mut auth_resp = [0u8; 2];
            stream.read_exact(&mut auth_resp).await?;
            if auth_resp[1] != 0x00 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("SOCKS5 authentication failed (status {})", auth_resp[1]),
                ));
            }
        }
        0xFF => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "SOCKS5 no acceptable authentication method",
            ));
        }
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("SOCKS5 unsupported auth method {other:#x}"),
            ));
        }
    }

    // 2. CONNECT request: VER=5, CMD=1 (CONNECT), RSV=0, ATYP, DST.ADDR, DST.PORT
    let mut req = Vec::with_capacity(7 + target_host.len());
    req.push(0x05);
    req.push(0x01);
    req.push(0x00);

    let clean_host = target_host.trim_matches(|c| c == '[' || c == ']');
    if let Ok(ip) = clean_host.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => {
                req.push(0x01);
                req.extend_from_slice(&v4.octets());
            }
            IpAddr::V6(v6) => {
                req.push(0x04);
                req.extend_from_slice(&v6.octets());
            }
        }
    } else {
        let hb = clean_host.as_bytes();
        if hb.is_empty() || hb.len() > 255 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid SOCKS5 target hostname length",
            ));
        }
        req.push(0x03);
        req.push(hb.len() as u8);
        req.extend_from_slice(hb);
    }
    req.extend_from_slice(&target_port.to_be_bytes());
    stream.write_all(&req).await?;

    // 3. CONNECT reply
    let mut rep_head = [0u8; 4];
    stream.read_exact(&mut rep_head).await?;
    if rep_head[0] != 0x05 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid SOCKS5 reply version",
        ));
    }
    if rep_head[1] != 0x00 {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!("SOCKS5 connect failed with reply code {:#x}", rep_head[1]),
        ));
    }

    match rep_head[3] {
        0x01 => {
            let mut b = [0u8; 6];
            stream.read_exact(&mut b).await?;
            let _ = Ipv4Addr::new(b[0], b[1], b[2], b[3]);
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            let mut tail = vec![0u8; len[0] as usize + 2];
            stream.read_exact(&mut tail).await?;
        }
        0x04 => {
            let mut b = [0u8; 18];
            stream.read_exact(&mut b).await?;
            let _ = Ipv6Addr::from(<[u8; 16]>::try_from(&b[..16]).unwrap());
        }
        atyp => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid SOCKS5 ATYP {atyp:#x}"),
            ));
        }
    }

    Ok(stream)
}

struct TunnelCounterGuard(Arc<AtomicUsize>);
impl Drop for TunnelCounterGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Local HTTP/1.1 CONNECT & HTTP proxy bridge forwarding traffic over a SOCKS5 upstream.
///
/// Shutdown is deterministic: calling [`Self::shutdown`] (or dropping) cancels all
/// active tunnels immediately via `CancellationToken`.
pub struct Socks5ProxyBridge {
    local_addr: SocketAddr,
    cancel: CancellationToken,
    active_tunnels: Arc<AtomicUsize>,
    sentinel: Arc<()>,
    task: Option<JoinHandle<()>>,
}

impl Socks5ProxyBridge {
    pub async fn start(
        socks_host: String,
        socks_port: u16,
        username: Option<String>,
        password: Option<String>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let local_addr = listener.local_addr()?;
        let cancel = CancellationToken::new();
        let active_tunnels = Arc::new(AtomicUsize::new(0));
        let sentinel = Arc::new(());

        let task_cancel = cancel.clone();
        let task_tunnels = active_tunnels.clone();
        let trimmed_host = socks_host.trim();
        let upstream = if trimmed_host.contains(':') && !trimmed_host.starts_with('[') {
            format!("[{trimmed_host}]:{socks_port}")
        } else {
            format!("{trimmed_host}:{socks_port}")
        };
        let auth = username.map(|u| (u, password.unwrap_or_default()));

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = task_cancel.cancelled() => break,
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _)) => {
                                let c = task_cancel.child_token();
                                let tunnels = task_tunnels.clone();
                                let up = upstream.clone();
                                let a = auth.clone();
                                tokio::spawn(async move {
                                    tunnels.fetch_add(1, Ordering::AcqRel);
                                    let _guard = TunnelCounterGuard(tunnels);
                                    let _ = handle_proxy_client(stream, up, a, c).await;
                                });
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            cancel,
            active_tunnels,
            sentinel,
            task: Some(task),
        })
    }

    pub fn local_url(&self) -> String {
        format!("http://{}", self.local_addr)
    }

    pub fn active_tunnels(&self) -> usize {
        self.active_tunnels.load(Ordering::Acquire)
    }

    pub fn weak_sentinel(&self) -> Weak<()> {
        Arc::downgrade(&self.sentinel)
    }

    pub async fn shutdown(mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
        while self.active_tunnels.load(Ordering::Acquire) > 0
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
}

impl Drop for Socks5ProxyBridge {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn handle_proxy_client(
    mut client: TcpStream,
    upstream: String,
    auth: Option<(String, String)>,
    cancel: CancellationToken,
) -> io::Result<()> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            res = client.read(&mut tmp) => {
                let n = res?;
                if n == 0 {
                    return Ok(());
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos;
                }
                if buf.len() > 64 * 1024 {
                    return Ok(());
                }
            }
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("HTTP/1.1");

    let auth_ref = auth.as_ref().map(|(u, p)| (u.as_str(), p.as_str()));

    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = split_host_port(target, 443)?;
        let mut remote = match socks5_connect(&upstream, &host, port, auth_ref).await {
            Ok(s) => s,
            Err(_) => {
                let _ = client
                    .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                    .await;
                return Ok(());
            }
        };
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
        let leftover = &buf[header_end + 4..];
        if !leftover.is_empty() {
            remote.write_all(leftover).await?;
        }
        tokio::select! {
            _ = cancel.cancelled() => {},
            _ = tokio::io::copy_bidirectional(&mut client, &mut remote) => {},
        }
        return Ok(());
    }

    // Plain HTTP proxy request: `GET http://host:port/path?q HTTP/1.1`
    let Ok(parsed) = Url::parse(target) else {
        let _ = client
            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
            .await;
        return Ok(());
    };
    let host = parsed
        .host_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Missing target host"))?
        .to_string();
    let port = parsed.port_or_known_default().unwrap_or(80);
    let mut remote = match socks5_connect(&upstream, &host, port, auth_ref).await {
        Ok(s) => s,
        Err(_) => {
            let _ = client
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                .await;
            return Ok(());
        }
    };

    let mut path_q = parsed.path().to_string();
    if let Some(q) = parsed.query() {
        path_q.push('?');
        path_q.push_str(q);
    }
    let mut rebuilt = format!("{method} {path_q} {version}\r\n");
    for line in lines {
        if !line.to_ascii_lowercase().starts_with("proxy-connection:")
            && !line.to_ascii_lowercase().starts_with("proxy-authorization:")
        {
            rebuilt.push_str(line);
            rebuilt.push_str("\r\n");
        }
    }
    rebuilt.push_str("\r\n");
    remote.write_all(rebuilt.as_bytes()).await?;
    let leftover = &buf[header_end + 4..];
    if !leftover.is_empty() {
        remote.write_all(leftover).await?;
    }

    tokio::select! {
        _ = cancel.cancelled() => {},
        _ = tokio::io::copy_bidirectional(&mut client, &mut remote) => {},
    }
    Ok(())
}

fn split_host_port(authority: &str, default_port: u16) -> io::Result<(String, u16)> {
    let trimmed = authority.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((host, tail)) = rest.split_once(']') {
            let port = tail
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(default_port);
            return Ok((host.to_string(), port));
        }
    }
    if let Some((h, p)) = trimmed.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return Ok((h.to_string(), port));
        }
    }
    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Empty CONNECT authority",
        ));
    }
    Ok((trimmed.to_string(), default_port))
}
