use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use smol_str::SmolStr;
use url::Url;

use crate::{
    dns::is_localhost_domain,
    error::TransportError,
    proxy::router::{ProxyAuth, ProxyEndpoint, ResolvedProxy, Socks5Endpoint},
};

pub fn normalize_host(raw: &str) -> Result<SmolStr, TransportError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TransportError::InvalidProxy {
            reason: SmolStr::new_static("empty proxy host"),
        });
    }
    let unbracketed = strip_brackets(trimmed);
    if unbracketed.is_empty()
        || unbracketed
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b == b'/' || b == b'@')
    {
        return Err(TransportError::InvalidProxy {
            reason: SmolStr::new_static("malformed proxy host"),
        });
    }
    Ok(SmolStr::new(unbracketed.to_ascii_lowercase()))
}

fn strip_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
}

pub fn should_bypass(url: &Url, rules: &str) -> bool {
    let Some(host_raw) = url.host_str() else {
        return false;
    };
    let host = host_raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host_raw)
        .to_ascii_lowercase();
    let port = url.port_or_known_default();
    let host_ip = host.parse::<IpAddr>().ok();

    for token in rules.split([',', ';']) {
        let rule = token.trim();
        if rule.is_empty() {
            continue;
        }
        if rule == "*" {
            return true;
        }
        if rule.eq_ignore_ascii_case("<local>") {
            if is_local_host(&host, host_ip) {
                return true;
            }
            continue;
        }
        if let Some(ip) = host_ip
            && let Some(matched) = match_cidr(ip, rule)
        {
            if matched {
                return true;
            }
            continue;
        }
        let (rule_host, rule_port) = split_rule_host_port(rule);
        if let Some(expected_port) = rule_port
            && port != Some(expected_port)
        {
            continue;
        }
        let norm_rule = rule_host.to_ascii_lowercase();
        if norm_rule.contains('*') || norm_rule.contains('?') {
            if glob_match(&host, &norm_rule) {
                return true;
            }
            continue;
        }
        if let Some(suffix) = norm_rule.strip_prefix('.') {
            if host == suffix || host.ends_with(&norm_rule) {
                return true;
            }
        } else if host == norm_rule || host.ends_with(&format!(".{norm_rule}")) {
            return true;
        }
    }
    false
}

fn is_local_host(host: &str, ip: Option<IpAddr>) -> bool {
    if let Some(addr) = ip {
        return addr.is_loopback();
    }
    !host.contains('.') || is_localhost_domain(host)
}

fn split_rule_host_port(rule: &str) -> (&str, Option<u16>) {
    if let Some(rest) = rule.strip_prefix('[')
        && let Some(end) = rest.find(']')
    {
        let host = &rest[..end];
        let tail = &rest[end + 1..];
        if let Some(port_str) = tail.strip_prefix(':')
            && let Ok(port) = port_str.parse::<u16>()
        {
            return (host, Some(port));
        }
        return (host, None);
    }
    if rule.matches(':').count() == 1
        && let Some((host, port_str)) = rule.split_once(':')
        && let Ok(port) = port_str.parse::<u16>()
    {
        return (host, Some(port));
    }
    (rule, None)
}

fn match_cidr(ip: IpAddr, rule: &str) -> Option<bool> {
    let (net_str, prefix_str) = rule.split_once('/')?;
    let net: IpAddr = net_str.parse().ok()?;
    let prefix: u8 = prefix_str.parse().ok()?;
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(b)) if prefix <= 32 => {
            let mask = if prefix == 0 {
                0u32
            } else {
                !0u32 << (32 - prefix)
            };
            Some((u32::from(a) & mask) == (u32::from(b) & mask))
        }
        (IpAddr::V6(a), IpAddr::V6(b)) if prefix <= 128 => {
            let mask = if prefix == 0 {
                0u128
            } else {
                !0u128 << (128 - prefix)
            };
            Some((u128::from(a) & mask) == (u128::from(b) & mask))
        }
        _ => Some(false),
    }
}

pub fn glob_match(text: &str, pattern: &str) -> bool {
    let t = text.as_bytes();
    let p = pattern.as_bytes();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn parse_proxy_url(raw: &str, default_scheme: &str) -> Result<ResolvedProxy, TransportError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TransportError::InvalidProxy {
            reason: SmolStr::new_static("empty proxy url"),
        });
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("{default_scheme}://{trimmed}")
    };
    let parsed = Url::parse(&candidate).map_err(|_| TransportError::InvalidProxy {
        reason: SmolStr::new_static("invalid proxy url syntax"),
    })?;
    let host_raw = parsed
        .host_str()
        .ok_or_else(|| TransportError::InvalidProxy {
            reason: SmolStr::new_static("proxy url missing host"),
        })?;
    let host = SmolStr::new(strip_brackets(host_raw).to_ascii_lowercase());
    let port = parsed.port().ok_or_else(|| TransportError::InvalidProxy {
        reason: SmolStr::new_static("proxy url missing port"),
    })?;
    let auth = if parsed.username().is_empty() && parsed.password().is_none() {
        None
    } else {
        let user = percent_encoding::percent_decode_str(parsed.username())
            .decode_utf8_lossy()
            .into_owned();
        let pass = parsed
            .password()
            .map(|p| {
                percent_encoding::percent_decode_str(p)
                    .decode_utf8_lossy()
                    .into_owned()
            })
            .unwrap_or_default();
        Some(ProxyAuth {
            username: SmolStr::new(user),
            password: SmolStr::new(pass),
        })
    };

    match parsed.scheme() {
        "http" | "https" => Ok(ResolvedProxy::Http(ProxyEndpoint { host, port, auth })),
        "socks" | "socks5" => Ok(ResolvedProxy::Socks5(Socks5Endpoint {
            host,
            port,
            auth,
            resolve_dns_at_remote: false,
        })),
        "socks5h" => Ok(ResolvedProxy::Socks5(Socks5Endpoint {
            host,
            port,
            auth,
            resolve_dns_at_remote: true,
        })),
        _ => Err(TransportError::InvalidProxy {
            reason: SmolStr::new_static("unsupported proxy scheme"),
        }),
    }
}

pub fn parse_winhttp_proxy_list(list: &str, target: &Url) -> Result<ResolvedProxy, TransportError> {
    let trimmed = list.trim();
    if trimmed.is_empty() {
        return Ok(ResolvedProxy::Direct);
    }
    let want_scheme = match target.scheme() {
        "https" | "wss" => "https",
        _ => "http",
    };

    let mut exact: Option<&str> = None;
    let mut http_fallback: Option<&str> = None;
    let mut socks: Option<&str> = None;
    let mut bare: Option<&str> = None;

    for entry in trimmed.split([';', ' ']) {
        let item = entry.trim();
        if item.is_empty() {
            continue;
        }
        if let Some((proto, addr)) = item.split_once('=') {
            if proto.eq_ignore_ascii_case(want_scheme) {
                exact = Some(addr);
            } else if proto.eq_ignore_ascii_case("http") {
                http_fallback = Some(addr);
            } else if proto.eq_ignore_ascii_case("socks") {
                socks = Some(addr);
            }
        } else if bare.is_none() {
            bare = Some(item);
        }
    }

    if let Some(addr) = exact.or(http_fallback).or(bare) {
        return parse_proxy_url(addr, "http");
    }
    if let Some(addr) = socks {
        return parse_proxy_url(addr, "socks5h");
    }
    Ok(ResolvedProxy::Direct)
}

pub fn parse_pac_result(result: &str) -> Result<ResolvedProxy, TransportError> {
    for directive in result.split(';') {
        let trimmed = directive.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.eq_ignore_ascii_case("DIRECT") {
            return Ok(ResolvedProxy::Direct);
        }
        if let Some((kind, host_port)) = trimmed.split_once(char::is_whitespace) {
            let addr = host_port.trim();
            if kind.eq_ignore_ascii_case("PROXY") || kind.eq_ignore_ascii_case("HTTP") {
                return parse_proxy_url(addr, "http");
            }
            if kind.eq_ignore_ascii_case("SOCKS") || kind.eq_ignore_ascii_case("SOCKS5") {
                return parse_proxy_url(addr, "socks5h");
            }
        }
    }
    Ok(ResolvedProxy::Direct)
}

pub fn parse_env_proxy(
    url: &Url,
    get_env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<ResolvedProxy>, TransportError> {
    let no_proxy = get_env("no_proxy").or_else(|| get_env("NO_PROXY"));
    if let Some(rules) = no_proxy
        && should_bypass(url, &rules)
    {
        return Ok(Some(ResolvedProxy::Direct));
    }

    let is_secure = matches!(url.scheme(), "https" | "wss");
    let candidates: &[(&str, &str)] = if is_secure {
        &[
            ("https_proxy", "http"),
            ("HTTPS_PROXY", "http"),
            ("all_proxy", "http"),
            ("ALL_PROXY", "http"),
            ("SOCKS_SERVER", "socks5h"),
        ]
    } else {
        &[
            ("http_proxy", "http"),
            ("HTTP_PROXY", "http"),
            ("all_proxy", "http"),
            ("ALL_PROXY", "http"),
            ("SOCKS_SERVER", "socks5h"),
        ]
    };

    for (var, default_scheme) in candidates {
        if let Some(val) = get_env(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Ok(Some(parse_proxy_url(trimmed, default_scheme)?));
            }
        }
    }
    Ok(None)
}

pub fn parse_kde_kioslaverc(
    content: &str,
    url: &Url,
) -> Result<Option<ResolvedProxy>, TransportError> {
    let mut in_section = false;
    let mut proxy_type: u8 = 0;
    let mut http_proxy = String::new();
    let mut https_proxy = String::new();
    let mut socks_proxy = String::new();
    let mut no_proxy = String::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            in_section = trimmed.starts_with("[Proxy Settings");
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            match key {
                "ProxyType" => proxy_type = val.parse().unwrap_or(0),
                "httpProxy" => http_proxy = val.to_owned(),
                "httpsProxy" => https_proxy = val.to_owned(),
                "socksProxy" => socks_proxy = val.to_owned(),
                "NoProxyFor" => no_proxy = val.to_owned(),
                _ => {}
            }
        }
    }

    if proxy_type != 1 {
        return Ok(None);
    }
    if !no_proxy.is_empty() && should_bypass(url, &no_proxy) {
        return Ok(Some(ResolvedProxy::Direct));
    }

    let is_secure = matches!(url.scheme(), "https" | "wss");
    let chosen = if is_secure && !https_proxy.is_empty() {
        Some((https_proxy.as_str(), "http"))
    } else if !http_proxy.is_empty() {
        Some((http_proxy.as_str(), "http"))
    } else if !socks_proxy.is_empty() {
        Some((socks_proxy.as_str(), "socks5h"))
    } else {
        None
    };

    match chosen {
        Some((raw, scheme)) => {
            let normalized = raw.replace(' ', ":");
            Ok(Some(parse_proxy_url(&normalized, scheme)?))
        }
        None => Ok(None),
    }
}

pub struct GnomeProxySettings<'a> {
    pub mode: &'a str,
    pub http_host: &'a str,
    pub http_port: u16,
    pub https_host: &'a str,
    pub https_port: u16,
    pub socks_host: &'a str,
    pub socks_port: u16,
    pub ignore_hosts: &'a str,
}

pub fn parse_gnome_proxy(
    settings: &GnomeProxySettings<'_>,
    url: &Url,
) -> Result<Option<ResolvedProxy>, TransportError> {
    if settings.mode.trim().trim_matches('\'') != "manual" {
        return Ok(None);
    }
    if !settings.ignore_hosts.is_empty() && should_bypass(url, settings.ignore_hosts) {
        return Ok(Some(ResolvedProxy::Direct));
    }
    let is_secure = matches!(url.scheme(), "https" | "wss");
    if is_secure && !settings.https_host.is_empty() && settings.https_port > 0 {
        return Ok(Some(ResolvedProxy::Http(ProxyEndpoint {
            host: normalize_host(settings.https_host)?,
            port: settings.https_port,
            auth: None,
        })));
    }
    if !settings.http_host.is_empty() && settings.http_port > 0 {
        return Ok(Some(ResolvedProxy::Http(ProxyEndpoint {
            host: normalize_host(settings.http_host)?,
            port: settings.http_port,
            auth: None,
        })));
    }
    if !settings.socks_host.is_empty() && settings.socks_port > 0 {
        return Ok(Some(ResolvedProxy::Socks5(Socks5Endpoint {
            host: normalize_host(settings.socks_host)?,
            port: settings.socks_port,
            auth: None,
            resolve_dns_at_remote: true,
        })));
    }
    Ok(None)
}

pub fn pac_dns_domain_is(host: &str, domain: &str) -> bool {
    let h = host.to_ascii_lowercase();
    let d = domain.to_ascii_lowercase();
    h.ends_with(&d)
}

pub fn pac_is_plain_host_name(host: &str) -> bool {
    !host.contains('.')
}

pub fn pac_dns_domain_levels(host: &str) -> usize {
    host.bytes().filter(|&b| b == b'.').count()
}

pub fn pac_local_host_or_domain_is(host: &str, hostdom: &str) -> bool {
    let h = host.to_ascii_lowercase();
    let hd = hostdom.to_ascii_lowercase();
    h == hd || hd.starts_with(&format!("{h}."))
}

pub fn pac_is_in_net(ip: &str, pattern: &str, mask: &str) -> bool {
    let (Ok(ip_v4), Ok(pat_v4), Ok(mask_v4)) = (
        ip.parse::<Ipv4Addr>(),
        pattern.parse::<Ipv4Addr>(),
        mask.parse::<Ipv4Addr>(),
    ) else {
        let (Ok(ip_v6), Ok(pat_v6), Ok(mask_v6)) = (
            ip.parse::<Ipv6Addr>(),
            pattern.parse::<Ipv6Addr>(),
            mask.parse::<Ipv6Addr>(),
        ) else {
            return false;
        };
        return (u128::from(ip_v6) & u128::from(mask_v6))
            == (u128::from(pat_v6) & u128::from(mask_v6));
    };
    (u32::from(ip_v4) & u32::from(mask_v4)) == (u32::from(pat_v4) & u32::from(mask_v4))
}
