use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use base64::Engine;
use rustls_pki_types::{CertificateDer, ServerName};
use smol_str::SmolStr;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_util::sync::CancellationToken;

use crate::{
    dns,
    error::TransportError,
    hub::TransportPolicy,
    proxy::router::{ProxyEndpoint, ResolvedProxy, Socks5Endpoint},
};

const MAX_CONNECT_RESPONSE_BYTES: usize = 16 * 1024;

pub(crate) enum ProbeIo {
    Tls(Box<TlsStream<TcpStream>>),
    Plain(TcpStream),
}

impl AsyncRead for ProbeIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Tls(stream) => Pin::new(&mut **stream).poll_read(cx, buf),
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ProbeIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut *self {
            Self::Tls(stream) => Pin::new(&mut **stream).poll_write(cx, buf),
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Tls(stream) => Pin::new(&mut **stream).poll_flush(cx),
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Tls(stream) => Pin::new(&mut **stream).poll_shutdown(cx),
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

pub(crate) struct ConnectedProbeTransport {
    pub io: ProbeIo,
    pub is_h2: bool,
}

pub(crate) fn build_probe_tls_config(
    policy: &TransportPolicy,
) -> Result<Arc<rustls::ClientConfig>, TransportError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = if policy.extra_root_certificates.is_empty() {
        rustls_platform_verifier::Verifier::new(Arc::clone(&provider))
    } else {
        let roots = policy
            .extra_root_certificates
            .iter()
            .map(|der| CertificateDer::from(der.to_vec()));
        rustls_platform_verifier::Verifier::new_with_extra_roots(roots, Arc::clone(&provider))
    }
    .map_err(|err| TransportError::ClientBuild {
        reason: SmolStr::new(err.to_string()),
    })?;

    let mut cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| TransportError::ClientBuild {
            reason: SmolStr::new(err.to_string()),
        })?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(cfg))
}

pub(crate) async fn connect_probe_stream(
    proxy: &ResolvedProxy,
    target_host: &str,
    target_port: u16,
    use_tls: bool,
    tls_config: &Arc<rustls::ClientConfig>,
    connect_timeout: Duration,
    cancel: &CancellationToken,
    hub_token: &CancellationToken,
) -> Result<ConnectedProbeTransport, TransportError> {
    let connect_fut = connect_probe_inner(proxy, target_host, target_port, use_tls, tls_config);
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(TransportError::Cancelled),
        _ = hub_token.cancelled() => Err(TransportError::Closed),
        res = tokio::time::timeout(connect_timeout, connect_fut) => match res {
            Ok(inner) => inner,
            Err(_) => Err(TransportError::Probe {
                reason: SmolStr::new_static("probe connect timed out"),
                is_timeout: true,
            }),
        }
    }
}

async fn connect_probe_inner(
    proxy: &ResolvedProxy,
    target_host: &str,
    target_port: u16,
    use_tls: bool,
    tls_config: &Arc<rustls::ClientConfig>,
) -> Result<ConnectedProbeTransport, TransportError> {
    let tcp = match proxy {
        ResolvedProxy::Direct => connect_tcp_host(target_host, target_port).await?,
        ResolvedProxy::Http(ep) => tunnel_http_connect(ep, target_host, target_port).await?,
        ResolvedProxy::Socks5(ep) => tunnel_socks5(ep, target_host, target_port).await?,
    };

    if use_tls {
        let server_name =
            ServerName::try_from(target_host.to_owned()).map_err(|err| TransportError::Probe {
                reason: SmolStr::new(err.to_string()),
                is_timeout: false,
            })?;
        let tls = TlsConnector::from(Arc::clone(tls_config))
            .connect(server_name, tcp)
            .await
            .map_err(|err| map_io_err("tls handshake", err))?;
        let is_h2 = tls.get_ref().1.alpn_protocol() == Some(b"h2");
        Ok(ConnectedProbeTransport {
            io: ProbeIo::Tls(Box::new(tls)),
            is_h2,
        })
    } else {
        Ok(ConnectedProbeTransport {
            io: ProbeIo::Plain(tcp),
            is_h2: false,
        })
    }
}

async fn connect_tcp_host(host: &str, port: u16) -> Result<TcpStream, TransportError> {
    let clean_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let stream = if let Ok(ip) = clean_host.parse::<IpAddr>() {
        TcpStream::connect(SocketAddr::new(ip, port)).await
    } else if dns::is_localhost_domain(clean_host) {
        let addrs = [
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)),
            SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, port, 0, 0)),
        ];
        TcpStream::connect(&addrs[..]).await
    } else {
        TcpStream::connect((clean_host, port)).await
    }
    .map_err(|err| map_io_err("tcp connect", err))?;
    stream
        .set_nodelay(true)
        .map_err(|err| map_io_err("tcp set_nodelay", err))?;
    Ok(stream)
}

async fn tunnel_http_connect(
    ep: &ProxyEndpoint,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream, TransportError> {
    let mut tcp = connect_tcp_host(ep.host.as_str(), ep.port).await?;
    let authority = format_authority(target_host, target_port);
    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(auth) = &ep.auth {
        let creds = format!("{}:{}", auth.username, auth.password);
        let encoded = base64::engine::general_purpose::STANDARD.encode(creds.as_bytes());
        req.push_str("Proxy-Authorization: Basic ");
        req.push_str(&encoded);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");

    tcp.write_all(req.as_bytes())
        .await
        .map_err(|err| map_io_err("http connect write", err))?;
    tcp.flush()
        .await
        .map_err(|err| map_io_err("http connect flush", err))?;

    let mut resp = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    loop {
        let n = tcp
            .read(&mut chunk)
            .await
            .map_err(|err| map_io_err("http connect read", err))?;
        if n == 0 {
            return Err(TransportError::Probe {
                reason: SmolStr::new_static("http connect closed before response headers"),
                is_timeout: false,
            });
        }
        if resp.len() + n > MAX_CONNECT_RESPONSE_BYTES {
            return Err(TransportError::Probe {
                reason: SmolStr::new_static("http connect response headers exceed limit"),
                is_timeout: false,
            });
        }
        resp.extend_from_slice(&chunk[..n]);
        if resp.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }

    let status = parse_connect_status(&resp)?;
    if status != 200 {
        return Err(TransportError::Probe {
            reason: SmolStr::new(format!("http connect rejected with status {status}")),
            is_timeout: false,
        });
    }
    Ok(tcp)
}

async fn tunnel_socks5(
    ep: &Socks5Endpoint,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream, TransportError> {
    let mut tcp = connect_tcp_host(ep.host.as_str(), ep.port).await?;
    let greeting: &[u8] = if ep.auth.is_some() {
        &[0x05, 0x02, 0x00, 0x02]
    } else {
        &[0x05, 0x01, 0x00]
    };
    tcp.write_all(greeting)
        .await
        .map_err(|err| map_io_err("socks5 greeting write", err))?;
    tcp.flush()
        .await
        .map_err(|err| map_io_err("socks5 greeting flush", err))?;

    let mut method_choice = [0u8; 2];
    tcp.read_exact(&mut method_choice)
        .await
        .map_err(|err| map_io_err("socks5 greeting read", err))?;
    if method_choice[0] != 0x05 {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("socks5 invalid version in greeting"),
            is_timeout: false,
        });
    }

    match method_choice[1] {
        0x00 => {}
        0x02 => {
            let auth = ep.auth.as_ref().ok_or_else(|| TransportError::Probe {
                reason: SmolStr::new_static("socks5 server requested auth without credentials"),
                is_timeout: false,
            })?;
            let user = auth.username.as_bytes();
            let pass = auth.password.as_bytes();
            if user.len() > 255 || pass.len() > 255 {
                return Err(TransportError::InvalidProxy {
                    reason: SmolStr::new_static("socks5 credentials exceed 255 bytes"),
                });
            }
            let mut auth_req = Vec::with_capacity(3 + user.len() + pass.len());
            auth_req.push(0x01);
            auth_req.push(user.len() as u8);
            auth_req.extend_from_slice(user);
            auth_req.push(pass.len() as u8);
            auth_req.extend_from_slice(pass);
            tcp.write_all(&auth_req)
                .await
                .map_err(|err| map_io_err("socks5 auth write", err))?;
            tcp.flush()
                .await
                .map_err(|err| map_io_err("socks5 auth flush", err))?;
            let mut auth_resp = [0u8; 2];
            tcp.read_exact(&mut auth_resp)
                .await
                .map_err(|err| map_io_err("socks5 auth read", err))?;
            if auth_resp[0] != 0x01 || auth_resp[1] != 0x00 {
                return Err(TransportError::Probe {
                    reason: SmolStr::new_static("socks5 authentication failed"),
                    is_timeout: false,
                });
            }
        }
        method => {
            return Err(TransportError::Probe {
                reason: SmolStr::new(format!("socks5 unsupported auth method 0x{method:02x}")),
                is_timeout: false,
            });
        }
    }

    let mut connect_req = Vec::with_capacity(7 + target_host.len());
    connect_req.extend_from_slice(&[0x05, 0x01, 0x00]);
    if let Ok(ip) = target_host.parse::<IpAddr>() {
        push_socks5_ip(&mut connect_req, ip);
    } else if ep.resolve_dns_at_remote {
        let host_bytes = target_host.as_bytes();
        if host_bytes.len() > 255 {
            return Err(TransportError::Probe {
                reason: SmolStr::new_static("socks5 target hostname exceeds 255 bytes"),
                is_timeout: false,
            });
        }
        connect_req.push(0x03);
        connect_req.push(host_bytes.len() as u8);
        connect_req.extend_from_slice(host_bytes);
    } else {
        let ip = resolve_local_ip(target_host, target_port).await?;
        push_socks5_ip(&mut connect_req, ip);
    }
    connect_req.extend_from_slice(&target_port.to_be_bytes());

    tcp.write_all(&connect_req)
        .await
        .map_err(|err| map_io_err("socks5 connect write", err))?;
    tcp.flush()
        .await
        .map_err(|err| map_io_err("socks5 connect flush", err))?;

    let mut reply = [0u8; 4];
    tcp.read_exact(&mut reply)
        .await
        .map_err(|err| map_io_err("socks5 connect read", err))?;
    if reply[0] != 0x05 {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("socks5 invalid version in connect reply"),
            is_timeout: false,
        });
    }
    if reply[1] != 0x00 {
        return Err(TransportError::Probe {
            reason: SmolStr::new(format!(
                "socks5 connect failed with code 0x{:02x}",
                reply[1]
            )),
            is_timeout: false,
        });
    }

    match reply[3] {
        0x01 => {
            let mut bnd = [0u8; 6];
            tcp.read_exact(&mut bnd)
                .await
                .map_err(|err| map_io_err("socks5 bind addr read", err))?;
        }
        0x04 => {
            let mut bnd = [0u8; 18];
            tcp.read_exact(&mut bnd)
                .await
                .map_err(|err| map_io_err("socks5 bind addr6 read", err))?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            tcp.read_exact(&mut len)
                .await
                .map_err(|err| map_io_err("socks5 bind domain len read", err))?;
            let mut bnd = vec![0u8; usize::from(len[0]) + 2];
            tcp.read_exact(&mut bnd)
                .await
                .map_err(|err| map_io_err("socks5 bind domain read", err))?;
        }
        atyp => {
            return Err(TransportError::Probe {
                reason: SmolStr::new(format!("socks5 unknown bind atyp 0x{atyp:02x}")),
                is_timeout: false,
            });
        }
    }

    Ok(tcp)
}

fn push_socks5_ip(buf: &mut Vec<u8>, ip: IpAddr) {
    match ip {
        IpAddr::V4(v4) => {
            buf.push(0x01);
            buf.extend_from_slice(&v4.octets());
        }
        IpAddr::V6(v6) => {
            buf.push(0x04);
            buf.extend_from_slice(&v6.octets());
        }
    }
}

async fn resolve_local_ip(host: &str, port: u16) -> Result<IpAddr, TransportError> {
    if dns::is_localhost_domain(host) {
        return Ok(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    let mut addrs = tokio::net::lookup_host((host, port))
        .await
        .map_err(|err| map_io_err("socks5 local dns lookup", err))?;
    addrs
        .next()
        .map(|addr| addr.ip())
        .ok_or_else(|| TransportError::Probe {
            reason: SmolStr::new_static("socks5 local dns returned no addresses"),
            is_timeout: false,
        })
}

fn format_authority(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn parse_connect_status(header_bytes: &[u8]) -> Result<u16, TransportError> {
    let line_end = header_bytes
        .windows(2)
        .position(|w| w == b"\r\n")
        .unwrap_or(header_bytes.len());
    let line =
        std::str::from_utf8(&header_bytes[..line_end]).map_err(|_| TransportError::Probe {
            reason: SmolStr::new_static("http connect invalid utf-8 status line"),
            is_timeout: false,
        })?;
    let rest = line
        .strip_prefix("HTTP/1.1 ")
        .or_else(|| line.strip_prefix("HTTP/1.0 "))
        .ok_or_else(|| TransportError::Probe {
            reason: SmolStr::new_static("http connect invalid status line"),
            is_timeout: false,
        })?;
    let code_str = rest.split_ascii_whitespace().next().unwrap_or("");
    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("http connect invalid status code"),
            is_timeout: false,
        });
    }
    code_str.parse::<u16>().map_err(|_| TransportError::Probe {
        reason: SmolStr::new_static("http connect invalid status code"),
        is_timeout: false,
    })
}

fn map_io_err(context: &str, err: io::Error) -> TransportError {
    TransportError::Probe {
        reason: SmolStr::new(format!("{context}: {err}")),
        is_timeout: false,
    }
}
