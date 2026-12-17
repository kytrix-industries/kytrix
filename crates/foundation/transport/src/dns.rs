use std::{
    future,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};

const LOOPBACK_ADDRS: [SocketAddr; 2] = [
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
    SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0)),
];

pub(crate) struct LocalhostDnsResolver;

impl Resolve for LocalhostDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        if is_localhost_domain(name.as_str()) {
            let addrs: Addrs = Box::new(LOOPBACK_ADDRS.into_iter());
            return Box::pin(future::ready(Ok(addrs)));
        }
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host, 0)).await?;
            Ok(Box::new(addrs) as Addrs)
        })
    }
}

pub(crate) fn is_localhost_domain(host: &str) -> bool {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let bytes = trimmed.as_bytes();
    let suffix_len = b".localhost".len();
    if bytes.len() <= suffix_len {
        return false;
    }
    let (prefix, suffix) = bytes.split_at(bytes.len() - suffix_len);
    suffix.eq_ignore_ascii_case(b".localhost")
        && !prefix.starts_with(b".")
        && !prefix.ends_with(b".")
        && !prefix.windows(2).any(|pair| pair == b"..")
}
