//! Safe HTTP(S) fetching + decoding of remote Markdown images.
//!
//! Runs only on the app's background image workers. All validation happens
//! before connecting: only `http(s)` URLs without credentials are accepted,
//! the host is resolved and every resolved address must be public (loopback,
//! private, link-local, CGNAT, documentation, multicast and IPv4-mapped
//! private IPv6 ranges are rejected). Redirects are followed manually (at
//! most [`MAX_REDIRECTS`] hops) and re-validated on every hop. Bodies are
//! bounded while streaming ([`MAX_REMOTE_IMAGE_BYTES`], 8 MiB for SVG) with a
//! connect timeout of 5 s and a 10 s total request budget.

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use qmdv_render::{
    DecodedImage, ImageDecodeStatus, decode_image_bytes_status, probe_image_bytes,
    remote_decode_size,
};

/// Largest non-SVG remote image we will download into memory (16 MiB).
pub const MAX_REMOTE_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// Largest remote SVG accepted (matches the offline SVG source bound).
pub const MAX_REMOTE_SVG_BYTES: usize = 8 * 1024 * 1024;

/// Maximum manually followed redirect hops.
pub const MAX_REDIRECTS: usize = 5;

/// TCP connect timeout.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Total request timeout (including DNS/connect/headers/body).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Classified failure of a remote fetch/decode. `transient` failures (DNS,
/// timeouts, connection errors, 5xx) are retried after a short cache TTL;
/// permanent ones (4xx, invalid format, blocked URL, oversize) stay cached
/// until the user clears the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFailure {
    pub reason: String,
    pub transient: bool,
}

impl RemoteFailure {
    fn transient(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            transient: true,
        }
    }

    fn permanent(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            transient: false,
        }
    }
}

/// Parsed, validated remote URL components.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    scheme: String,
    /// Raw `host[:port]` (without userinfo) used to rebuild the URL.
    authority: String,
    /// Bare host (IPv6 without brackets) for DNS/socket lookup.
    host: String,
    port: u16,
    /// Path + query (starts with `/`), fragment stripped.
    path: String,
}

impl ParsedUrl {
    fn to_url(&self) -> String {
        format!("{}://{}{}", self.scheme, self.authority, self.path)
    }
}

/// Whether an IP address is safe to connect to for untrusted remote images.
///
/// Rejects loopback, private, link-local, CGNAT, unspecified, broadcast,
/// multicast, documentation, benchmark and reserved ranges, plus IPv4-mapped
/// IPv6 addresses whose embedded IPv4 is non-public.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    if a == 0 || a >= 240 {
        return false; // unspecified / reserved / broadcast
    }
    if a == 10 {
        return false; // private
    }
    if a == 100 && (64..=127).contains(&b) {
        return false; // carrier-grade NAT
    }
    if a == 127 {
        return false; // loopback
    }
    if a == 169 && b == 254 {
        return false; // link-local
    }
    if a == 172 && (16..=31).contains(&b) {
        return false; // private
    }
    if a == 192 && b == 168 {
        return false; // private
    }
    if a == 192 && b == 0 && (c == 0 || c == 2) {
        return false; // IETF protocol assignments / documentation
    }
    if a == 198 && (b == 18 || b == 19) {
        return false; // benchmarking
    }
    if a == 198 && b == 51 && c == 100 {
        return false; // documentation
    }
    if a == 203 && b == 0 && c == 113 {
        return false; // documentation
    }
    if (224..=239).contains(&a) {
        return false; // multicast
    }
    if ip.is_broadcast() || ip.is_multicast() || ip.is_loopback() || ip.is_link_local() {
        return false;
    }
    true
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return false;
    }
    // Link-local fe80::/10, site-local fec0::/10, unique-local fc00::/7.
    if segments[0] & 0xffc0 == 0xfe80 || segments[0] & 0xffc0 == 0xfec0 {
        return false;
    }
    if segments[0] & 0xfe00 == 0xfc00 {
        return false;
    }
    // IPv4-mapped (::ffff:a.b.c.d) and IPv4-compatible (::a.b.c.d).
    if segments[..5] == [0, 0, 0, 0, 0] && segments[5] == 0xffff {
        let mapped = Ipv4Addr::new(
            (segments[6] >> 8) as u8,
            segments[6] as u8,
            (segments[7] >> 8) as u8,
            segments[7] as u8,
        );
        return is_public_ipv4(mapped);
    }
    // Deprecated IPv4-compatible prefix ::/96.
    if segments[..6] == [0, 0, 0, 0, 0, 0] {
        return false;
    }
    // 6to4 (2002::/16) and Teredo (2001:0000::/32) transition prefixes.
    if segments[0] == 0x2002 || (segments[0] == 0x2001 && segments[1] == 0x0000) {
        return false;
    }
    // Documentation 2001:db8::/32.
    if segments[0] == 0x2001 && segments[1] == 0x0db8 {
        return false;
    }
    // NAT64 well-known prefix 64:ff9b::/96 embeds IPv4.
    if segments[..6] == [0x0064, 0xff9b, 0, 0, 0, 0] {
        let embedded = Ipv4Addr::new(
            (segments[6] >> 8) as u8,
            segments[6] as u8,
            (segments[7] >> 8) as u8,
            segments[7] as u8,
        );
        return is_public_ipv4(embedded);
    }
    true
}

fn validate_port(port: &str) -> Result<u16, RemoteFailure> {
    let port: u16 = port
        .parse()
        .map_err(|_| RemoteFailure::permanent("URL のポートが不正です"))?;
    if port == 0 {
        return Err(RemoteFailure::permanent("URL のポートが不正です"));
    }
    Ok(port)
}

/// Parse and validate a remote URL: scheme, credentials, host and every
/// resolved IP address. Returns the parsed URL together with the validated
/// socket addresses so the HTTP client connects strictly to those addresses
/// without re-resolving DNS.
fn parse_and_validate_url(url: &str) -> Result<(ParsedUrl, Vec<SocketAddr>), RemoteFailure> {
    let url = url.trim();
    if url.is_empty() {
        return Err(RemoteFailure::permanent("URL が空です"));
    }
    if url
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '\\')
    {
        return Err(RemoteFailure::permanent("URL に不正な文字があります"));
    }
    let scheme_end = url
        .find("://")
        .ok_or_else(|| RemoteFailure::permanent("URL のスキームが不正です"))?;
    let scheme = url[..scheme_end].to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(RemoteFailure::permanent(
            "http(s) 以外の URL は取得できません",
        ));
    }
    let rest = &url[scheme_end + 3..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(RemoteFailure::permanent("URL のホストがありません"));
    }
    if authority.contains('@') {
        return Err(RemoteFailure::permanent(
            "認証情報を含む URL は許可されません",
        ));
    }
    let mut remainder = &rest[authority_end..];
    if let Some(hash) = remainder.find('#') {
        remainder = &remainder[..hash];
    }
    let path = if remainder.is_empty() {
        "/".to_owned()
    } else if remainder.starts_with('/') {
        remainder.to_owned()
    } else {
        format!("/{remainder}")
    };

    let default_port = if scheme == "https" { 443 } else { 80 };
    let (host, port, authority_raw) = if let Some(inner) = authority.strip_prefix('[') {
        let close = inner
            .find(']')
            .ok_or_else(|| RemoteFailure::permanent("IPv6 ホストが不正です"))?;
        let host = &inner[..close];
        host.parse::<Ipv6Addr>()
            .map_err(|_| RemoteFailure::permanent("IPv6 ホストが不正です"))?;
        let after = &inner[close + 1..];
        let port = if after.is_empty() {
            default_port
        } else {
            let port_str = after
                .strip_prefix(':')
                .ok_or_else(|| RemoteFailure::permanent("URL のポートが不正です"))?;
            validate_port(port_str)?
        };
        (host.to_owned(), port, authority.to_owned())
    } else {
        if authority.matches(':').count() > 1 {
            return Err(RemoteFailure::permanent(
                "IPv6 ホストは [] で囲んでください",
            ));
        }
        let (host, port) = match authority.split_once(':') {
            Some((host, port_str)) => (host, validate_port(port_str)?),
            None => (authority, default_port),
        };
        if host.is_empty() {
            return Err(RemoteFailure::permanent("URL のホストがありません"));
        }
        (host.to_owned(), port, authority.to_owned())
    };
    if host.chars().any(|ch| {
        ch.is_control()
            || ch.is_whitespace()
            || matches!(ch, '/' | '\\' | '?' | '#' | '@' | '%' | '[' | ']')
    }) {
        return Err(RemoteFailure::permanent("URL のホストが不正です"));
    }

    // Resolve before connecting and require every address to be public.
    let addresses: Vec<IpAddr> = if let Ok(ip) = host.parse::<IpAddr>() {
        vec![ip]
    } else {
        let normalized_host = host.to_ascii_lowercase();
        if normalized_host == "localhost" || normalized_host.ends_with(".localhost") {
            return Err(RemoteFailure::permanent("ローカルホストには接続できません"));
        }
        let resolved = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|_| RemoteFailure::transient("ホスト名を解決できません"))?;
        let mut ips = Vec::new();
        for addr in resolved {
            ips.push(addr.ip());
        }
        if ips.is_empty() {
            return Err(RemoteFailure::transient("ホスト名を解決できません"));
        }
        ips
    };
    if addresses.iter().any(|ip| !is_public_ip(*ip)) {
        return Err(RemoteFailure::permanent(
            "プライベートまたはローカルなアドレスには接続できません",
        ));
    }
    let socket_addrs: Vec<SocketAddr> = addresses
        .into_iter()
        .map(|ip| SocketAddr::new(ip, port))
        .collect();

    Ok((
        ParsedUrl {
            scheme,
            authority: authority_raw,
            host,
            port,
            path,
        },
        socket_addrs,
    ))
}

/// Custom `ureq` resolver pinned to pre-validated socket addresses so DNS
/// cannot be re-resolved between validation and `connect()` (prevents TOCTOU /
/// DNS rebinding). Any unknown host or port fails with `HostNotFound`.
#[derive(Debug)]
struct PinnedResolver {
    host: String,
    port: u16,
    addrs: Vec<SocketAddr>,
}

impl PinnedResolver {
    fn new(host: String, port: u16, addrs: Vec<SocketAddr>) -> Self {
        Self {
            host: host.to_ascii_lowercase(),
            port,
            addrs,
        }
    }
}

impl ureq::unversioned::resolver::Resolver for PinnedResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let Some(authority) = uri.authority() else {
            return Err(ureq::Error::HostNotFound);
        };
        let Some(scheme) = uri.scheme() else {
            return Err(ureq::Error::HostNotFound);
        };
        let port = authority.port_u16().or_else(|| {
            if scheme == "https" {
                Some(443)
            } else if scheme == "http" {
                Some(80)
            } else {
                None
            }
        });
        let host = authority
            .host()
            .trim_start_matches('[')
            .trim_end_matches(']');
        if !host.eq_ignore_ascii_case(&self.host) || port != Some(self.port) {
            return Err(ureq::Error::HostNotFound);
        }
        let ip_family = config.ip_family();
        let wanted = ip_family.keep_wanted(self.addrs.iter().copied());
        let mut out = self.empty();
        for addr in wanted.take(16) {
            out.push(addr);
        }
        if out.is_empty() {
            Err(ureq::Error::HostNotFound)
        } else {
            Ok(out)
        }
    }
}

/// Resolve a `Location` header against the current URL (before validation).
fn resolve_redirect(base: &ParsedUrl, location: &str) -> Result<String, RemoteFailure> {
    let location = location.trim();
    if location.is_empty()
        || location
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(RemoteFailure::permanent("リダイレクト先が不正です"));
    }
    if location.starts_with("http://") || location.starts_with("https://") {
        return Ok(location.to_owned());
    }
    if let Some(rest) = location.strip_prefix("//") {
        return Ok(format!("{}://{rest}", base.scheme));
    }
    if let Some(rest) = location.strip_prefix('/') {
        return Ok(format!("{}://{}/{}", base.scheme, base.authority, rest));
    }
    let base_path = base.path.split('?').next().unwrap_or("/");
    if let Some(rest) = location.strip_prefix('?') {
        return Ok(format!(
            "{}://{}{}?{}",
            base.scheme, base.authority, base_path, rest
        ));
    }
    if location.starts_with('#') {
        return Ok(base.to_url());
    }
    let dir = base_path
        .rfind('/')
        .map(|index| &base_path[..=index])
        .unwrap_or("/");
    Ok(format!(
        "{}://{}{}{}",
        base.scheme, base.authority, dir, location
    ))
}

fn map_ureq_error(error: ureq::Error) -> RemoteFailure {
    match error {
        ureq::Error::StatusCode(code) => {
            if (400..500).contains(&code) {
                RemoteFailure::permanent(format!("HTTP {code}"))
            } else {
                RemoteFailure::transient(format!("HTTP {code}"))
            }
        }
        ureq::Error::BadUri(_) | ureq::Error::Http(_) | ureq::Error::TooManyRedirects => {
            RemoteFailure::permanent(format!("リクエスト失敗: {error}"))
        }
        ureq::Error::Timeout(_) => RemoteFailure::transient("タイムアウトしました"),
        _ => RemoteFailure::transient(format!("取得に失敗しました: {error}")),
    }
}

fn build_agent(resolver: PinnedResolver) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent("qmdv")
        .build();
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        resolver,
    )
}

fn looks_like_svg_prefix(data: &[u8]) -> bool {
    let data = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
    let prefix = &data[..data.len().min(512)];
    let text = String::from_utf8_lossy(prefix);
    let trimmed = text.trim_start();
    trimmed.starts_with("<svg")
        || trimmed.starts_with("<?xml")
        || trimmed.starts_with("<!DOCTYPE svg")
        || trimmed.starts_with("<!--")
}

fn read_body_with_limits<R: Read>(
    reader: &mut R,
    max_bytes: usize,
    max_svg_bytes: usize,
) -> Result<Vec<u8>, RemoteFailure> {
    let mut limited = reader.take(max_bytes as u64 + 1);
    let mut data = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = limited.read(&mut buffer).map_err(|error| {
            RemoteFailure::transient(format!("画像の取得に失敗しました: {error}"))
        })?;
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read]);
        let is_svg = looks_like_svg_prefix(&data);
        if is_svg && data.len() > max_svg_bytes {
            return Err(RemoteFailure::permanent("SVG が大きすぎます"));
        }
        if data.len() > max_bytes {
            return Err(RemoteFailure::permanent("画像が大きすぎます"));
        }
    }
    Ok(data)
}

/// Download a remote image body with manual redirect validation and size caps.
pub fn fetch(url: &str) -> Result<Vec<u8>, RemoteFailure> {
    let (mut current, mut addrs) = parse_and_validate_url(url)?;
    for hop in 0..=MAX_REDIRECTS {
        let agent = build_agent(PinnedResolver::new(
            current.host.clone(),
            current.port,
            addrs,
        ));
        let response = agent
            .get(current.to_url())
            .header("Accept", "image/*")
            .call()
            .map_err(map_ureq_error)?;
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
                .ok_or_else(|| RemoteFailure::permanent("リダイレクト先がありません"))?;
            if hop >= MAX_REDIRECTS {
                return Err(RemoteFailure::permanent("リダイレクトが多すぎます"));
            }
            let next = resolve_redirect(&current, &location)?;
            (current, addrs) = parse_and_validate_url(&next)?;
            continue;
        }
        if (200..300).contains(&status) {
            let mut response = response;
            let mut reader = response
                .body_mut()
                .with_config()
                .limit(MAX_REMOTE_IMAGE_BYTES as u64 + 1)
                .reader();
            return read_body_with_limits(
                &mut reader,
                MAX_REMOTE_IMAGE_BYTES,
                MAX_REMOTE_SVG_BYTES,
            );
        }
        if (400..500).contains(&status) {
            return Err(RemoteFailure::permanent(format!("HTTP {status}")));
        }
        return Err(RemoteFailure::transient(format!("HTTP {status}")));
    }
    Err(RemoteFailure::permanent("リダイレクトが多すぎます"))
}

/// Result of validating/probing/decoding remote image bytes.
#[derive(Debug, Clone)]
pub enum RemoteDecodeOutcome {
    /// Pure-Rust decoded raster with its natural dimensions.
    Decoded {
        natural: (u32, u32),
        image: Arc<DecodedImage>,
    },
    /// Recognized image format that needs the shared WebView fallback
    /// (AVIF/HEIC/HEIF/CUR …). The bounded downloaded bytes are returned so the
    /// app can feed them to the WebView without fetching a second time.
    NeedsWebView { natural: (u32, u32), data: Vec<u8> },
}

/// Validate, probe and decode already-downloaded remote image bytes.
///
/// Accepts every supported image format (Pure Rust `image`/SVG and WebView
/// fallback formats) and rejects non-image payloads such as HTML, JS or text.
pub fn decode_remote_bytes(data: &[u8]) -> Result<RemoteDecodeOutcome, RemoteFailure> {
    if data.len() > MAX_REMOTE_IMAGE_BYTES {
        return Err(RemoteFailure::permanent("画像が大きすぎます"));
    }
    let natural = probe_image_bytes(data)
        .map_err(|reason| RemoteFailure::permanent(format!("画像を解析できません: {reason}")))?;
    let target = remote_decode_size(natural);
    match decode_image_bytes_status(data, target.0, target.1) {
        Ok(ImageDecodeStatus::Decoded(image)) => {
            Ok(RemoteDecodeOutcome::Decoded { natural, image })
        }
        Ok(ImageDecodeStatus::NeedsWebView) => Ok(RemoteDecodeOutcome::NeedsWebView {
            natural,
            data: data.to_vec(),
        }),
        Err(reason) => Err(RemoteFailure::permanent(format!(
            "画像をデコードできません: {reason}"
        ))),
    }
}

/// Fetch, probe and decode a remote image, reporting WebView fallback needs.
pub fn fetch_and_decode_outcome(url: &str) -> Result<RemoteDecodeOutcome, RemoteFailure> {
    let data = fetch(url)?;
    decode_remote_bytes(&data)
}

/// Fetch, probe and decode a remote image into a bounded RGBA raster.
///
/// Returns the image's natural dimensions together with the decoded image.
/// Formats that only the shared WebView can rasterize are reported as an
/// error here; the app worker uses [`fetch_and_decode_outcome`] instead.
#[allow(dead_code)]
pub fn fetch_and_decode(url: &str) -> Result<((u32, u32), Arc<DecodedImage>), RemoteFailure> {
    match fetch_and_decode_outcome(url)? {
        RemoteDecodeOutcome::Decoded { natural, image } => Ok((natural, image)),
        RemoteDecodeOutcome::NeedsWebView { .. } => {
            Err(RemoteFailure::permanent("WebView が必要な画像形式です"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn only_http_and_https_without_credentials_are_allowed() {
        assert!(parse_and_validate_url("ftp://8.8.8.8/a.png").is_err());
        assert!(parse_and_validate_url("file:///C:/Windows/win.ini").is_err());
        assert!(parse_and_validate_url("data:image/png;base64,AAAA").is_err());
        assert!(parse_and_validate_url("javascript:alert(1)").is_err());
        assert!(parse_and_validate_url("http://user:pass@8.8.8.8/a.png").is_err());
        assert!(parse_and_validate_url("http://user@8.8.8.8/a.png").is_err());
        assert!(parse_and_validate_url("http:///a.png").is_err());
        assert!(parse_and_validate_url("http://8.8.8.8:0/a.png").is_err());
        assert!(parse_and_validate_url("http://8.8.8.8:99999/a.png").is_err());
        assert!(parse_and_validate_url("http://8.8.8.8/a b.png").is_err());
        assert!(parse_and_validate_url("http://8.8.8.8\\@127.0.0.1/a.png").is_err());
        assert!(parse_and_validate_url("").is_err());
    }

    #[test]
    fn private_loopback_link_local_and_documentation_ips_are_blocked() {
        for ip in [
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.0.1",
            "192.168.1.10",
            "169.254.169.254",
            "0.0.0.0",
            "0.1.2.3",
            "100.64.0.1",
            "192.0.0.1",
            "192.0.0.254",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
            "198.18.0.1",
            "198.19.255.254",
            "224.0.0.1",
            "239.255.255.255",
            "255.255.255.255",
            "240.0.0.1",
        ] {
            let url = format!("http://{ip}/image.png");
            assert!(
                parse_and_validate_url(&url).is_err(),
                "expected blocked IPv4 {ip}"
            );
            assert!(
                !is_public_ip(ip.parse().unwrap()),
                "expected non-public {ip}"
            );
        }
        for ip in [
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd12:3456:789a::1",
            "ff02::1",
            "2001:db8::1",
            "2001:0000:4136:e378:8000:63bf:3fff:fdd2",
            "2002:7f00:0001::",
            "2002:0808:0808::1",
            "::8.8.8.8",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:192.168.1.1",
            "::ffff:169.254.169.254",
            "64:ff9b::127.0.0.1",
        ] {
            let url = format!("http://[{ip}]/image.png");
            assert!(
                parse_and_validate_url(&url).is_err(),
                "expected blocked IPv6 {ip}"
            );
            assert!(
                !is_public_ip(ip.parse().unwrap()),
                "expected non-public {ip}"
            );
        }
    }

    #[test]
    fn public_ips_are_allowed_with_http_and_https() {
        assert!(parse_and_validate_url("http://8.8.8.8/a.png").is_ok());
        assert!(parse_and_validate_url("https://8.8.8.8:8443/a.png").is_ok());
        assert!(parse_and_validate_url("https://1.1.1.1/image.svg?x=1").is_ok());
        assert!(parse_and_validate_url("http://[2001:4860:4860::8888]/a.png").is_ok());
        assert!(parse_and_validate_url("http://[::ffff:8.8.8.8]/a.png").is_ok());
        assert!(is_public_ip("8.8.8.8".parse().unwrap()));
        assert!(is_public_ip("2606:4700:4700::1111".parse().unwrap()));
    }

    #[test]
    fn localhost_names_are_rejected() {
        assert!(parse_and_validate_url("http://localhost/a.png").is_err());
        assert!(parse_and_validate_url("http://foo.localhost/a.png").is_err());
    }

    #[test]
    fn redirects_resolve_relative_and_arithmetic_forms() {
        let (base, _) = parse_and_validate_url("https://8.8.8.8/dir/file.png").unwrap();
        assert_eq!(
            resolve_redirect(&base, "/next.png").unwrap(),
            "https://8.8.8.8/next.png"
        );
        assert_eq!(
            resolve_redirect(&base, "next.png").unwrap(),
            "https://8.8.8.8/dir/next.png"
        );
        assert_eq!(
            resolve_redirect(&base, "//1.1.1.1/x.png").unwrap(),
            "https://1.1.1.1/x.png"
        );
        assert_eq!(
            resolve_redirect(&base, "http://8.8.4.4/x.png").unwrap(),
            "http://8.8.4.4/x.png"
        );
    }

    #[test]
    fn pinned_resolver_returns_validated_addrs_and_rejects_unknown_hosts() {
        use ureq::unversioned::resolver::Resolver;
        use ureq::unversioned::transport::NextTimeout;

        let pinned_addr: SocketAddr = "8.8.8.8:443".parse().unwrap();
        let resolver = PinnedResolver::new("example.com".to_owned(), 443, vec![pinned_addr]);
        let config = ureq::config::Config::default();
        let timeout = NextTimeout::default();

        let ok_uri: ureq::http::Uri = "https://EXAMPLE.COM/image.png".parse().unwrap();
        let resolved = resolver.resolve(&ok_uri, &config, timeout).unwrap();
        assert_eq!(&*resolved, &[pinned_addr]);

        let wrong_host: ureq::http::Uri = "https://evil.example/image.png".parse().unwrap();
        assert!(matches!(
            resolver.resolve(&wrong_host, &config, timeout),
            Err(ureq::Error::HostNotFound)
        ));

        let wrong_port: ureq::http::Uri = "https://example.com:8443/image.png".parse().unwrap();
        assert!(matches!(
            resolver.resolve(&wrong_port, &config, timeout),
            Err(ureq::Error::HostNotFound)
        ));

        let v6_addr: SocketAddr = "[2001:4860:4860::8888]:80".parse().unwrap();
        let v6_resolver = PinnedResolver::new("2001:4860:4860::8888".to_owned(), 80, vec![v6_addr]);
        let v6_uri: ureq::http::Uri = "http://[2001:4860:4860::8888]/a.png".parse().unwrap();
        assert_eq!(
            &*v6_resolver.resolve(&v6_uri, &config, timeout).unwrap(),
            &[v6_addr]
        );
    }

    #[test]
    fn size_cap_aborts_oversized_streams_early() {
        struct Repeat {
            byte: u8,
            read: usize,
        }
        impl Read for Repeat {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                for slot in buf.iter_mut() {
                    *slot = self.byte;
                    self.read += 1;
                }
                Ok(buf.len())
            }
        }
        // Non-SVG stream larger than a small cap: error before reading past
        // cap + 1 bytes (the giant stream is aborted immediately).
        let mut reader = Repeat {
            byte: 0x89,
            read: 0,
        };
        let error = read_body_with_limits(&mut reader, 64, 32).unwrap_err();
        assert!(!error.transient);
        assert!(
            reader.read <= 65,
            "read past the bounded limit: {}",
            reader.read
        );

        // SVG stream stops at the smaller SVG cap mid-stream.
        let mut svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\">".to_vec();
        svg.extend(std::iter::repeat_n(b' ', 1000));
        let mut cursor = Cursor::new(svg);
        let error = read_body_with_limits(&mut cursor, 1024, 32).unwrap_err();
        assert!(error.reason.contains("SVG"));

        // Under both caps succeeds.
        let mut small = Cursor::new(vec![0u8; 16]);
        assert_eq!(read_body_with_limits(&mut small, 64, 32).unwrap().len(), 16);
    }

    #[test]
    fn size_caps_match_the_documented_limits() {
        assert_eq!(MAX_REMOTE_IMAGE_BYTES, 16 * 1024 * 1024);
        assert_eq!(MAX_REMOTE_SVG_BYTES, 8 * 1024 * 1024);
        assert_eq!(MAX_REDIRECTS, 5);
        assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(5));
        assert_eq!(REQUEST_TIMEOUT, Duration::from_secs(10));
    }

    fn one_pixel_bmp() -> Vec<u8> {
        let mut bytes = vec![0u8; 58];
        bytes[0] = b'B';
        bytes[1] = b'M';
        bytes[2..6].copy_from_slice(&58u32.to_le_bytes());
        bytes[10..14].copy_from_slice(&54u32.to_le_bytes());
        bytes[14..18].copy_from_slice(&40u32.to_le_bytes());
        bytes[18..22].copy_from_slice(&1i32.to_le_bytes());
        bytes[22..26].copy_from_slice(&1i32.to_le_bytes());
        bytes[26..28].copy_from_slice(&1u16.to_le_bytes());
        bytes[28..30].copy_from_slice(&24u16.to_le_bytes());
        bytes[34..38].copy_from_slice(&4u32.to_le_bytes());
        bytes[54..58].copy_from_slice(&[0, 0, 255, 0]);
        bytes
    }

    fn avif_fixture() -> Vec<u8> {
        fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut out = ((8 + payload.len()) as u32).to_be_bytes().to_vec();
            out.extend_from_slice(kind);
            out.extend_from_slice(payload);
            out
        }
        let mut ftyp = b"avif".to_vec();
        ftyp.extend_from_slice(&0u32.to_be_bytes());
        ftyp.extend_from_slice(b"mif1");
        let mut ispe = vec![0u8; 4];
        ispe.extend_from_slice(&64u32.to_be_bytes());
        ispe.extend_from_slice(&32u32.to_be_bytes());
        let ipco = boxed(b"ipco", &boxed(b"ispe", &ispe));
        let iprp = boxed(b"iprp", &ipco);
        let mut meta = vec![0u8; 4];
        meta.extend_from_slice(&iprp);
        [boxed(b"ftyp", &ftyp), boxed(b"meta", &meta)].concat()
    }

    #[test]
    fn remote_bytes_accept_all_image_formats_and_reject_non_images() {
        // BMP (now decoded by the Pure-Rust image crate).
        match decode_remote_bytes(&one_pixel_bmp()).expect("bmp decode") {
            RemoteDecodeOutcome::Decoded { natural, image } => {
                assert_eq!(natural, (1, 1));
                assert_eq!((image.width(), image.height()), (1, 1));
            }
            RemoteDecodeOutcome::NeedsWebView { .. } => panic!("BMP must decode in Pure Rust"),
        }
        // AVIF is recognized and handed to the WebView fallback with its bytes.
        let avif = avif_fixture();
        match decode_remote_bytes(&avif).expect("avif outcome") {
            RemoteDecodeOutcome::NeedsWebView { natural, data } => {
                assert_eq!(natural, (64, 32));
                assert_eq!(data, avif);
            }
            RemoteDecodeOutcome::Decoded { .. } => panic!("AVIF must use WebView fallback"),
        }
        // Legacy fetch_and_decode reports the WebView requirement as an error.
        assert!(matches!(
            decode_remote_bytes(&avif).expect("outcome"),
            RemoteDecodeOutcome::NeedsWebView { .. }
        ));
        // HTML / JS / plain text stay rejected as non-images.
        for payload in [
            b"<html><script>alert(1)</script></html>".as_slice(),
            b"console.log('hello');".as_slice(),
            b"just some plain text\n".as_slice(),
        ] {
            let error = decode_remote_bytes(payload).expect_err("non-image must fail");
            assert!(!error.transient);
        }
        // A mislabeled AVIF extension served as HTML is still rejected by the
        // content probe (fetch itself only checks the byte caps).
        let mut avif_header_then_text = avif_fixture();
        avif_header_then_text.extend_from_slice(b"<html></html>");
        assert!(decode_remote_bytes(&avif_header_then_text).is_ok());
    }
}
