use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use ahash::{AHashMap, AHashSet};
use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header::LOCATION};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use reqwest::dns::{Name, Resolve};
use smol_str::SmolStr;
use tokio::{io::AsyncWriteExt, net::TcpListener};
use tokio_util::sync::CancellationToken;
use url::Url;
use yawc::frame::OpCode;

use crate::{
    DefaultSystemProxy, HostAllowlist, HttpClientPool, HttpProfile, HttpRequest, LifecycleBarrier,
    ProxyAuth, ProxyEndpoint, ProxyRouter, ProxyRule, ProxyTable, ResolvedProxy, RouteKey,
    Socks5Endpoint, SystemProxyProvider, TransportError, TransportHub, TransportPolicy,
    WsClientPool, WsMessage,
    dns::{LocalhostDnsResolver, is_localhost_domain},
    http::{build_http_client, is_followable_redirect, validate_redirect_target},
    proxy::parse::{
        GnomeProxySettings, glob_match, normalize_host, pac_dns_domain_is, pac_dns_domain_levels,
        pac_is_in_net, pac_is_plain_host_name, pac_local_host_or_domain_is, parse_env_proxy,
        parse_gnome_proxy, parse_kde_kioslaverc, parse_pac_result, parse_proxy_url,
        parse_winhttp_proxy_list, should_bypass,
    },
    ws::{build_ws_client, decode_frame, validate_ws_scheme},
};

struct FakeSystemProxy {
    result: Result<ResolvedProxy, TransportError>,
    fp: AtomicU64,
}

impl SystemProxyProvider for FakeSystemProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        self.result.clone()
    }

    fn fingerprint(&self) -> u64 {
        self.fp.load(Ordering::Relaxed)
    }
}

#[test]
fn error_helpers_and_display() {
    let cases = vec![
        TransportError::InvalidProxy {
            reason: SmolStr::new_static("bad"),
        },
        TransportError::SystemProxy {
            reason: SmolStr::new_static("sys"),
        },
        TransportError::ClientBuild {
            reason: SmolStr::new_static("build"),
        },
        TransportError::Request {
            reason: SmolStr::new_static("conn"),
            is_connect: true,
            is_timeout: false,
        },
        TransportError::Request {
            reason: SmolStr::new_static("to"),
            is_connect: false,
            is_timeout: true,
        },
        TransportError::ResponseRead {
            reason: SmolStr::new_static("read"),
        },
        TransportError::ResponseBodyTooLarge {
            limit: 10,
            actual: Some(20),
        },
        TransportError::RedirectLimit { limit: 3 },
        TransportError::RedirectMissingLocation,
        TransportError::RedirectMalformedLocation {
            location: SmolStr::new_static(":::"),
        },
        TransportError::RedirectDisallowedScheme {
            scheme: SmolStr::new_static("ftp"),
        },
        TransportError::RedirectDowngrade,
        TransportError::RedirectDisallowedHost {
            host: SmolStr::new_static("evil.example"),
        },
        TransportError::Cancelled,
        TransportError::InvalidWebSocketScheme {
            scheme: SmolStr::new_static("http"),
        },
        TransportError::WebSocketConnect {
            reason: SmolStr::new_static("ws"),
            is_timeout: true,
        },
        TransportError::WebSocketIo {
            reason: SmolStr::new_static("io"),
        },
        TransportError::Closed,
    ];
    for e in &cases {
        assert!(!e.to_string().is_empty());
        assert!(!format!("{e:?}").is_empty());
        assert_eq!(e, &e.clone());
    }
    assert!(cases[0].is_connect_only());
    assert!(cases[1].is_connect_only());
    assert!(cases[2].is_connect_only());
    assert!(cases[3].is_connect_only());
    assert!(!cases[4].is_connect_only());
    assert!(cases[4].is_timeout());
    assert!(cases[15].is_timeout());
    assert!(!cases[3].is_timeout());
    assert!(cases[13].is_cancelled());
    assert!(cases[17].is_cancelled());
    assert!(!cases[0].is_cancelled());
}

#[test]
fn proxy_parsing_bypass_and_pac_helpers() {
    assert_eq!(
        normalize_host("  Example.COM ").unwrap().as_str(),
        "example.com"
    );
    assert_eq!(normalize_host("[::1]").unwrap().as_str(), "::1");
    assert!(normalize_host("   ").is_err());
    assert!(normalize_host("[]").is_err());
    assert!(normalize_host("bad host").is_err());
    assert!(normalize_host("bad/host").is_err());
    assert!(normalize_host("user@host").is_err());

    let http_url = Url::parse("http://api.example.com:8080/v1").unwrap();
    let https_url = Url::parse("https://api.example.com/v1").unwrap();
    let local_url = Url::parse("http://intranet/path").unwrap();
    let loopback_url = Url::parse("http://127.0.0.1:9000/").unwrap();
    let ip_v4_url = Url::parse("http://10.1.2.3:8080/").unwrap();
    let ip_v6_url = Url::parse("http://[fe80::1]:8080/").unwrap();
    let no_host_url = Url::parse("data:text/plain,hi").unwrap();

    assert!(!should_bypass(&no_host_url, "*"));
    assert!(should_bypass(&http_url, "*"));
    assert!(should_bypass(&local_url, ", ; <local>"));
    assert!(should_bypass(&loopback_url, "<local>"));
    assert!(should_bypass(
        &Url::parse("http://api.localhost/").unwrap(),
        "<local>"
    ));
    assert!(should_bypass(
        &Url::parse("ws://api.localhost/").unwrap(),
        "<local>"
    ));
    assert!(should_bypass(
        &Url::parse("http://sub.api.localhost./").unwrap(),
        "<local>"
    ));
    assert!(should_bypass(
        &Url::parse("http://localhost./").unwrap(),
        "<local>"
    ));
    assert!(!should_bypass(
        &Url::parse("http://notlocalhost.example/").unwrap(),
        "<local>"
    ));
    assert!(!should_bypass(
        &Url::parse("http://localhost.example.com/").unwrap(),
        "<local>"
    ));
    assert!(!should_bypass(&https_url, "<local>"));
    assert!(should_bypass(&ip_v4_url, "10.0.0.0/8"));
    assert!(should_bypass(&ip_v4_url, "0.0.0.0/0"));
    assert!(!should_bypass(&ip_v4_url, "192.168.0.0/16"));
    assert!(should_bypass(&ip_v6_url, "fe80::/10"));
    assert!(should_bypass(&ip_v6_url, "::/0"));
    assert!(!should_bypass(&ip_v6_url, "2001::/16"));
    assert!(!should_bypass(&ip_v6_url, "10.0.0.0/8"));
    assert!(!should_bypass(&ip_v4_url, "10.0.0.0/33"));
    assert!(!should_bypass(&ip_v4_url, "not-an-ip/8"));
    assert!(!should_bypass(&ip_v4_url, "10.0.0.0/bad"));
    assert!(should_bypass(&http_url, "api.example.com:8080"));
    assert!(!should_bypass(&http_url, "api.example.com:9090"));
    assert!(should_bypass(&ip_v6_url, "[fe80::1]:8080"));
    assert!(should_bypass(&ip_v6_url, "[fe80::1]"));
    assert!(should_bypass(&http_url, "*.example.com"));
    assert!(should_bypass(
        &http_url,
        "api.?.example.com,api.example.com"
    ));
    assert!(!should_bypass(&http_url, "api.?.example.com"));
    assert!(should_bypass(&https_url, ".example.com"));
    assert!(!should_bypass(&https_url, ".other.com"));
    assert!(should_bypass(
        &Url::parse("https://example.com").unwrap(),
        ".example.com"
    ));
    assert!(should_bypass(&https_url, "example.com"));
    assert!(!should_bypass(&https_url, "other.com"));

    assert!(glob_match("abc", "a?c"));
    assert!(glob_match("abcdef", "a*f**"));
    assert!(glob_match("abcbd", "a*bd"));
    assert!(!glob_match("abc", "a*d"));

    assert!(parse_proxy_url("   ", "http").is_err());
    assert!(parse_proxy_url("http://[::1", "http").is_err());
    assert!(parse_proxy_url("file:///tmp", "http").is_err());
    assert!(parse_proxy_url("http://example.com", "http").is_err());
    assert!(parse_proxy_url("ftp://example.com:2121", "http").is_err());
    assert!(parse_proxy_url("http://bad host:8080", "http").is_err());

    let p_http = parse_proxy_url("http://u%201:p%3A2@127.0.0.1:8080", "http").unwrap();
    assert!(!p_http.is_direct());
    assert!(
        p_http
            .endpoint_url()
            .unwrap()
            .contains("u%201:p%3A2@127.0.0.1:8080")
    );
    let p_s5 = parse_proxy_url("socks5://127.0.0.1:1080", "http").unwrap();
    assert_eq!(p_s5.endpoint_url().unwrap(), "socks5://127.0.0.1:1080");
    let p_s5h = parse_proxy_url("socks5h://[::1]:1080", "http").unwrap();
    assert_eq!(p_s5h.endpoint_url().unwrap(), "socks5h://[::1]:1080");
    let p_user_only = parse_proxy_url("http://alice@127.0.0.1:8080", "http").unwrap();
    assert!(p_user_only.endpoint_url().unwrap().contains("alice:@"));
    assert!(ResolvedProxy::Direct.is_direct());
    assert!(ResolvedProxy::Direct.endpoint_url().is_none());

    assert_eq!(
        parse_winhttp_proxy_list("  ", &https_url).unwrap(),
        ResolvedProxy::Direct
    );
    assert_eq!(
        parse_winhttp_proxy_list(
            "http=127.0.0.1:8080;;https=127.0.0.1:8443;socks=127.0.0.1:1080",
            &https_url
        )
        .unwrap()
        .endpoint_url()
        .unwrap(),
        "http://127.0.0.1:8443"
    );
    assert_eq!(
        parse_winhttp_proxy_list("http=127.0.0.1:8080", &https_url)
            .unwrap()
            .endpoint_url()
            .unwrap(),
        "http://127.0.0.1:8080"
    );
    assert_eq!(
        parse_winhttp_proxy_list("socks=127.0.0.1:1080", &http_url)
            .unwrap()
            .endpoint_url()
            .unwrap(),
        "socks5h://127.0.0.1:1080"
    );
    assert_eq!(
        parse_winhttp_proxy_list("127.0.0.1:3128 127.0.0.1:3129", &http_url)
            .unwrap()
            .endpoint_url()
            .unwrap(),
        "http://127.0.0.1:3128"
    );
    assert_eq!(
        parse_winhttp_proxy_list("ftp=127.0.0.1:21", &http_url).unwrap(),
        ResolvedProxy::Direct
    );

    assert_eq!(
        parse_pac_result(";; DIRECT").unwrap(),
        ResolvedProxy::Direct
    );
    assert_eq!(
        parse_pac_result("PROXY 127.0.0.1:8080")
            .unwrap()
            .endpoint_url()
            .unwrap(),
        "http://127.0.0.1:8080"
    );
    assert_eq!(
        parse_pac_result("SOCKS5 127.0.0.1:1080")
            .unwrap()
            .endpoint_url()
            .unwrap(),
        "socks5h://127.0.0.1:1080"
    );
    assert_eq!(
        parse_pac_result("GARBAGE; UNKNOWN 127.0.0.1:1").unwrap(),
        ResolvedProxy::Direct
    );

    let env_map = |pairs: &[(&str, &str)]| {
        let map: AHashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k: &str| map.get(k).cloned()
    };
    assert_eq!(
        parse_env_proxy(
            &https_url,
            &env_map(&[
                ("NO_PROXY", "example.com"),
                ("HTTPS_PROXY", "127.0.0.1:8080")
            ]),
        )
        .unwrap(),
        Some(ResolvedProxy::Direct)
    );
    assert_eq!(
        parse_env_proxy(&https_url, &env_map(&[("https_proxy", "127.0.0.1:8443")]))
            .unwrap()
            .unwrap()
            .endpoint_url()
            .unwrap(),
        "http://127.0.0.1:8443"
    );
    assert_eq!(
        parse_env_proxy(
            &http_url,
            &env_map(&[
                ("http_proxy", "  "),
                ("ALL_PROXY", "socks5://127.0.0.1:1080")
            ]),
        )
        .unwrap()
        .unwrap()
        .endpoint_url()
        .unwrap(),
        "socks5://127.0.0.1:1080"
    );
    assert!(parse_env_proxy(&http_url, &env_map(&[("http_proxy", "ftp://a:2121")])).is_err());
    assert_eq!(parse_env_proxy(&http_url, &env_map(&[])).unwrap(), None);

    let kde = "\n# comment\n[Other]\nProxyType=1\n[Proxy Settings]\nno-equals-line\nProxyType=1\nhttpProxy=127.0.0.1 8080\nhttpsProxy=127.0.0.1 8443\nsocksProxy=127.0.0.1 1080\nNoProxyFor=localhost\nIgnored=1\n";
    assert_eq!(
        parse_kde_kioslaverc(kde, &https_url)
            .unwrap()
            .unwrap()
            .endpoint_url()
            .unwrap(),
        "http://127.0.0.1:8443"
    );
    assert_eq!(
        parse_kde_kioslaverc(kde, &http_url)
            .unwrap()
            .unwrap()
            .endpoint_url()
            .unwrap(),
        "http://127.0.0.1:8080"
    );
    assert_eq!(
        parse_kde_kioslaverc(kde, &Url::parse("http://localhost/").unwrap()).unwrap(),
        Some(ResolvedProxy::Direct)
    );
    assert_eq!(
        parse_kde_kioslaverc(
            "[Proxy Settings]\nProxyType=1\nsocksProxy=127.0.0.1 1080\n",
            &https_url
        )
        .unwrap()
        .unwrap()
        .endpoint_url()
        .unwrap(),
        "socks5h://127.0.0.1:1080"
    );
    assert_eq!(
        parse_kde_kioslaverc("[Proxy Settings]\nProxyType=1\n", &https_url).unwrap(),
        None
    );
    assert_eq!(
        parse_kde_kioslaverc("[Proxy Settings]\nProxyType=0\n", &https_url).unwrap(),
        None
    );
    assert!(
        parse_kde_kioslaverc(
            "[Proxy Settings]\nProxyType=1\nhttpProxy=ftp://a:2121\n",
            &http_url
        )
        .is_err()
    );

    assert_eq!(
        parse_gnome_proxy(
            &GnomeProxySettings {
                mode: "'none'",
                http_host: "",
                http_port: 0,
                https_host: "",
                https_port: 0,
                socks_host: "",
                socks_port: 0,
                ignore_hosts: "",
            },
            &https_url,
        )
        .unwrap(),
        None
    );
    assert_eq!(
        parse_gnome_proxy(
            &GnomeProxySettings {
                mode: "'manual'",
                http_host: "127.0.0.1",
                http_port: 8080,
                https_host: "127.0.0.1",
                https_port: 8443,
                socks_host: "",
                socks_port: 0,
                ignore_hosts: "example.com",
            },
            &https_url,
        )
        .unwrap(),
        Some(ResolvedProxy::Direct)
    );
    assert_eq!(
        parse_gnome_proxy(
            &GnomeProxySettings {
                mode: "'manual'",
                http_host: "127.0.0.1",
                http_port: 8080,
                https_host: "127.0.0.1",
                https_port: 8443,
                socks_host: "",
                socks_port: 0,
                ignore_hosts: "",
            },
            &https_url,
        )
        .unwrap()
        .unwrap()
        .endpoint_url()
        .unwrap(),
        "http://127.0.0.1:8443"
    );
    assert!(
        parse_gnome_proxy(
            &GnomeProxySettings {
                mode: "'manual'",
                http_host: "",
                http_port: 0,
                https_host: "bad host",
                https_port: 8443,
                socks_host: "",
                socks_port: 0,
                ignore_hosts: "",
            },
            &https_url,
        )
        .is_err()
    );
    assert_eq!(
        parse_gnome_proxy(
            &GnomeProxySettings {
                mode: "'manual'",
                http_host: "127.0.0.1",
                http_port: 8080,
                https_host: "",
                https_port: 0,
                socks_host: "",
                socks_port: 0,
                ignore_hosts: "",
            },
            &http_url,
        )
        .unwrap()
        .unwrap()
        .endpoint_url()
        .unwrap(),
        "http://127.0.0.1:8080"
    );
    assert!(
        parse_gnome_proxy(
            &GnomeProxySettings {
                mode: "'manual'",
                http_host: "bad host",
                http_port: 8080,
                https_host: "",
                https_port: 0,
                socks_host: "",
                socks_port: 0,
                ignore_hosts: "",
            },
            &http_url,
        )
        .is_err()
    );
    assert_eq!(
        parse_gnome_proxy(
            &GnomeProxySettings {
                mode: "'manual'",
                http_host: "",
                http_port: 0,
                https_host: "",
                https_port: 0,
                socks_host: "127.0.0.1",
                socks_port: 1080,
                ignore_hosts: "",
            },
            &http_url,
        )
        .unwrap()
        .unwrap()
        .endpoint_url()
        .unwrap(),
        "socks5h://127.0.0.1:1080"
    );
    assert!(
        parse_gnome_proxy(
            &GnomeProxySettings {
                mode: "'manual'",
                http_host: "",
                http_port: 0,
                https_host: "",
                https_port: 0,
                socks_host: "bad host",
                socks_port: 1080,
                ignore_hosts: "",
            },
            &http_url,
        )
        .is_err()
    );
    assert_eq!(
        parse_gnome_proxy(
            &GnomeProxySettings {
                mode: "'manual'",
                http_host: "",
                http_port: 0,
                https_host: "",
                https_port: 0,
                socks_host: "",
                socks_port: 0,
                ignore_hosts: "",
            },
            &http_url,
        )
        .unwrap(),
        None
    );

    assert!(pac_dns_domain_is("api.example.com", ".example.com"));
    assert!(pac_is_plain_host_name("localhost"));
    assert!(!pac_is_plain_host_name("a.b"));
    assert_eq!(pac_dns_domain_levels("a.b.c"), 2);
    assert!(pac_local_host_or_domain_is("api", "api.example.com"));
    assert!(pac_local_host_or_domain_is(
        "api.example.com",
        "API.EXAMPLE.COM"
    ));
    assert!(pac_is_in_net("10.1.2.3", "10.0.0.0", "255.0.0.0"));
    assert!(pac_is_in_net("fe80::1", "fe80::", "ffff::"));
    assert!(!pac_is_in_net("not-an-ip", "10.0.0.0", "255.0.0.0"));
}

#[test]
fn default_system_proxy_resolve_and_fingerprint() {
    let real = DefaultSystemProxy::default();
    let url = Url::parse("https://example.com/").unwrap();
    let _ = real.fingerprint();
    let _ = real.resolve(&url);
}

#[cfg(windows)]
#[test]
fn windows_system_proxy_real_and_injected_paths() {
    use windows::{
        Win32::System::Memory::{GMEM_FIXED, GlobalAlloc},
        core::PWSTR,
    };

    use crate::proxy::os_windows::{
        WinHttpBackend, WinHttpProxyConfig, WindowsSystemProxy, build_winhttp_config, take_pwstr,
    };

    struct FakeWinHttp {
        cfg: Option<WinHttpProxyConfig>,
        env: AHashMap<String, String>,
    }

    impl WinHttpBackend for FakeWinHttp {
        fn query_ie_proxy_config(&self) -> Option<WinHttpProxyConfig> {
            self.cfg.clone()
        }

        fn get_env(&self, key: &str) -> Option<String> {
            self.env.get(key).cloned()
        }
    }

    let url = Url::parse("https://example.com/").unwrap();

    assert!(build_winhttp_config(false, false, None, None, None).is_none());
    let built = build_winhttp_config(true, true, Some("http://pac".into()), None, None).unwrap();
    assert_eq!(built, built.clone());
    assert!(!format!("{built:?}").is_empty());

    assert_eq!(take_pwstr(PWSTR::null()), None);
    let wide: Vec<u16> = "127.0.0.1:8080\0".encode_utf16().collect();
    let mem = unsafe { GlobalAlloc(GMEM_FIXED, wide.len() * 2) }.unwrap();
    unsafe {
        std::ptr::copy_nonoverlapping(wide.as_ptr(), mem.0.cast::<u16>(), wide.len());
    }
    let decoded = take_pwstr(PWSTR(mem.0.cast::<u16>()));
    assert_eq!(decoded.as_deref(), Some("127.0.0.1:8080"));

    let manual = WindowsSystemProxy::with_backend(FakeWinHttp {
        cfg: Some(WinHttpProxyConfig {
            auto_detect: false,
            auto_config_url: None,
            proxy: Some("http=127.0.0.1:8080".to_owned()),
            proxy_bypass: Some("localhost".to_owned()),
        }),
        env: AHashMap::new(),
    });
    assert_eq!(
        manual.resolve(&url).unwrap().endpoint_url().unwrap(),
        "http://127.0.0.1:8080"
    );
    assert_eq!(
        manual
            .resolve(&Url::parse("http://localhost/").unwrap())
            .unwrap(),
        ResolvedProxy::Direct
    );
    assert_ne!(manual.fingerprint(), 0);

    let env_fallback = WindowsSystemProxy::with_backend(FakeWinHttp {
        cfg: None,
        env: [("HTTPS_PROXY".to_owned(), "127.0.0.1:9000".to_owned())]
            .into_iter()
            .collect(),
    });
    assert_eq!(
        env_fallback.resolve(&url).unwrap().endpoint_url().unwrap(),
        "http://127.0.0.1:9000"
    );

    let env_bad = WindowsSystemProxy::with_backend(FakeWinHttp {
        cfg: None,
        env: [("HTTPS_PROXY".to_owned(), "ftp://bad:2121".to_owned())]
            .into_iter()
            .collect(),
    });
    assert!(env_bad.resolve(&url).is_err());

    let direct = WindowsSystemProxy::with_backend(FakeWinHttp {
        cfg: Some(WinHttpProxyConfig::default()),
        env: AHashMap::new(),
    });
    assert_eq!(direct.resolve(&url).unwrap(), ResolvedProxy::Direct);
}

#[test]
fn proxy_router_and_pools() {
    let auth = ProxyAuth {
        username: SmolStr::new_static("u"),
        password: SmolStr::new_static("secret"),
    };
    let dbg = format!("{auth:?}");
    assert!(dbg.contains("<redacted>"));
    assert!(!dbg.contains("secret"));

    let k1 = RouteKey::new("venue:binance");
    let k2 = RouteKey::new_static("service:news");
    assert_eq!(k1.as_str(), "venue:binance");
    assert_eq!(k2.as_str(), "service:news");
    let mut keys = AHashSet::new();
    keys.insert(k1.clone());
    keys.insert(k2.clone());
    assert_eq!(keys.len(), 2);

    let http_ep = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: 8080,
        auth: Some(auth.clone()),
    };
    let socks_ep = Socks5Endpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: 1080,
        auth: None,
        resolve_dns_at_remote: true,
    };

    let table = ProxyTable::default()
        .with_default(ProxyRule::System)
        .with_override(k1.clone(), ProxyRule::Http(http_ep.clone()))
        .with_override(k2.clone(), ProxyRule::Socks5(socks_ep.clone()))
        .with_override(RouteKey::new_static("direct"), ProxyRule::Direct);

    let sys = Arc::new(FakeSystemProxy {
        result: Ok(ResolvedProxy::Direct),
        fp: AtomicU64::new(77),
    });
    let router = ProxyRouter::new(table.clone(), sys.clone());
    let rx = router.subscribe();
    assert_eq!(router.current_table().generation, 1);
    assert_eq!(rx.borrow().generation, 1);

    let url = Url::parse("https://example.com").unwrap();
    let r_sys = router
        .resolve(&RouteKey::new_static("other"), &url)
        .unwrap();
    assert_eq!(r_sys.os_fingerprint, 77);
    assert_eq!(router.os_fingerprint(), 77);
    sys.fp.store(88, Ordering::Relaxed);
    assert_eq!(router.refresh_os_fingerprint(), 88);

    let err_router = ProxyRouter::new(
        table,
        Arc::new(FakeSystemProxy {
            result: Err(TransportError::SystemProxy {
                reason: SmolStr::new_static("failed"),
            }),
            fp: AtomicU64::new(1),
        }),
    );
    assert!(
        err_router
            .resolve(&RouteKey::new_static("other"), &url)
            .is_err()
    );

    let r_http = router.resolve(&k1, &url).unwrap();
    assert_eq!(r_http.proxy, ResolvedProxy::Http(http_ep));
    let r_s5 = router.resolve(&k2, &url).unwrap();
    assert_eq!(r_s5.proxy, ResolvedProxy::Socks5(socks_ep));
    let r_dir = router
        .resolve(&RouteKey::new_static("direct"), &url)
        .unwrap();
    assert_eq!(r_dir.proxy, ResolvedProxy::Direct);

    let gen2 = router.update_table(ProxyTable::default());
    assert_eq!(gen2, 2);
    assert_eq!(rx.borrow().generation, 2);

    let policy = TransportPolicy::default();
    assert!(!policy.allow_plaintext);
    let http_pool = HttpClientPool::with_capacity(policy.clone(), 1);
    assert!(http_pool.is_empty());
    let _c1 = http_pool.client(&r_dir, HttpProfile::api()).unwrap();
    assert_eq!(http_pool.len(), 1);
    let _c1_hit = http_pool.client(&r_dir, HttpProfile::api()).unwrap();
    let _c2 = http_pool.client(&r_http, HttpProfile::media()).unwrap();
    assert_eq!(http_pool.len(), 1);
    let _c2_reinsert = http_pool.client(&r_http, HttpProfile::metadata()).unwrap();
    let _c3 = http_pool
        .client(&r_s5, HttpProfile::download(1024))
        .unwrap();
    http_pool.evict_stale(99);
    assert!(http_pool.is_empty());

    let bad_cert_policy = TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: vec![Bytes::from_static(b"not-a-der-cert")],
        user_agent: SmolStr::new_static("KytrixTest/0"),
    };
    assert!(
        build_http_client(&bad_cert_policy, &ResolvedProxy::Direct, HttpProfile::api()).is_err()
    );
    assert!(build_ws_client(&bad_cert_policy, &ResolvedProxy::Direct, None).is_err());

    let bad_ua_policy = TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("Bad\nUA"),
    };
    assert!(build_http_client(&bad_ua_policy, &ResolvedProxy::Direct, HttpProfile::api()).is_err());
    assert!(build_ws_client(&bad_ua_policy, &ResolvedProxy::Direct, None).is_err());

    assert!(
        build_http_client(
            &policy,
            &ResolvedProxy::Http(ProxyEndpoint {
                host: SmolStr::new_static("bad host"),
                port: 8080,
                auth: None,
            }),
            HttpProfile::api(),
        )
        .is_err()
    );
    assert!(
        build_ws_client(
            &policy,
            &ResolvedProxy::Http(ProxyEndpoint {
                host: SmolStr::new_static("bad host"),
                port: 8080,
                auth: None,
            }),
            None,
        )
        .is_err()
    );

    let ws_pool = WsClientPool::with_capacity(policy.clone(), 1);
    assert!(ws_pool.is_empty());
    let _w1 = ws_pool.client(&r_dir).unwrap();
    assert_eq!(ws_pool.len(), 1);
    let _w1_hit = ws_pool.client(&r_dir).unwrap();
    let _w2 = ws_pool.client(&r_http).unwrap();
    assert_eq!(ws_pool.len(), 1);
    ws_pool.evict_stale(99);
    assert!(ws_pool.is_empty());

    assert!(validate_ws_scheme(&Url::parse("wss://a.com").unwrap(), false).is_ok());
    assert!(validate_ws_scheme(&Url::parse("ws://a.com").unwrap(), true).is_ok());
    assert!(validate_ws_scheme(&Url::parse("ws://a.com").unwrap(), false).is_err());
    assert!(validate_ws_scheme(&Url::parse("https://a.com").unwrap(), true).is_err());

    assert!(is_followable_redirect(StatusCode::FOUND));
    assert!(!is_followable_redirect(StatusCode::NOT_MODIFIED));
    assert!(!is_followable_redirect(StatusCode::OK));

    let https_from = Url::parse("https://a.com/1").unwrap();
    let http_to = Url::parse("http://a.com/2").unwrap();
    let ftp_to = Url::parse("ftp://a.com/2").unwrap();
    let https_to = Url::parse("https://b.com/2").unwrap();
    assert!(matches!(
        validate_redirect_target(&https_from, &ftp_to, None),
        Err(TransportError::RedirectDisallowedScheme { .. })
    ));
    assert!(matches!(
        validate_redirect_target(&https_from, &http_to, None),
        Err(TransportError::RedirectDowngrade)
    ));
    let allow: HostAllowlist = Arc::new(|u| u.host_str() == Some("a.com"));
    assert!(matches!(
        validate_redirect_target(&https_from, &https_to, Some(&allow)),
        Err(TransportError::RedirectDisallowedHost { .. })
    ));
    assert!(validate_redirect_target(&https_from, &https_from, Some(&allow)).is_ok());

    assert_eq!(
        decode_frame(OpCode::Text, Bytes::from_static(b"hi")).unwrap(),
        WsMessage::Text(SmolStr::new_static("hi"))
    );
    assert!(decode_frame(OpCode::Text, Bytes::from_static(&[0xFF])).is_err());
    assert_eq!(
        decode_frame(OpCode::Binary, Bytes::from_static(b"bin")).unwrap(),
        WsMessage::Binary(Bytes::from_static(b"bin"))
    );
    assert_eq!(
        decode_frame(OpCode::Ping, Bytes::from_static(b"p")).unwrap(),
        WsMessage::Ping(Bytes::from_static(b"p"))
    );
    assert_eq!(
        decode_frame(OpCode::Pong, Bytes::from_static(b"q")).unwrap(),
        WsMessage::Pong(Bytes::from_static(b"q"))
    );
    assert_eq!(
        decode_frame(OpCode::Close, Bytes::new()).unwrap(),
        WsMessage::Close
    );
    assert!(decode_frame(OpCode::Continuation, Bytes::new()).is_err());
}

async fn spawn_test_http_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(|req: Request<Incoming>| async move {
                            let path = req.uri().path().to_owned();
                            let resp = match path.as_str() {
                                "/ok" => Response::builder()
                                    .status(StatusCode::OK)
                                    .body(String::from("hello world"))
                                    .unwrap(),
                                "/big" => Response::builder()
                                    .status(StatusCode::OK)
                                    .body("x".repeat(128))
                                    .unwrap(),
                                "/redir-ok" => Response::builder()
                                    .status(StatusCode::FOUND)
                                    .header(LOCATION, "/ok")
                                    .body(String::new())
                                    .unwrap(),
                                "/redir-loop" => Response::builder()
                                    .status(StatusCode::FOUND)
                                    .header(LOCATION, "/redir-loop")
                                    .body(String::new())
                                    .unwrap(),
                                "/redir-missing" => Response::builder()
                                    .status(StatusCode::FOUND)
                                    .body(String::new())
                                    .unwrap(),
                                "/redir-bad" => Response::builder()
                                    .status(StatusCode::FOUND)
                                    .header(LOCATION, "http://[::1")
                                    .body(String::new())
                                    .unwrap(),
                                "/redir-ftp" => Response::builder()
                                    .status(StatusCode::FOUND)
                                    .header(LOCATION, "ftp://example.com/a")
                                    .body(String::new())
                                    .unwrap(),
                                "/not-modified" => Response::builder()
                                    .status(StatusCode::NOT_MODIFIED)
                                    .body(String::new())
                                    .unwrap(),
                                "/slow" => {
                                    tokio::time::sleep(Duration::from_secs(5)).await;
                                    Response::builder()
                                        .status(StatusCode::OK)
                                        .body(String::from("late"))
                                        .unwrap()
                                }
                                _ => Response::builder()
                                    .status(StatusCode::NOT_FOUND)
                                    .body(String::new())
                                    .unwrap(),
                            };
                            Ok::<_, hyper::Error>(resp)
                        }),
                    )
                    .await;
            });
        }
    });
    addr
}

async fn spawn_raw_tcp_server(raw_response: &'static [u8], hold_open: bool) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut scratch = [0u8; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut scratch).await;
                if !raw_response.is_empty() {
                    let _ = stream.write_all(raw_response).await;
                    let _ = stream.flush().await;
                }
                if hold_open {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            });
        }
    });
    addr
}

async fn spawn_test_ws_server(close_after_first: bool) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| async move {
                            let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                            tokio::spawn(async move {
                                let mut ws = fut.await.unwrap();
                                while let Some(frame) = ws.next().await {
                                    match frame.opcode() {
                                        OpCode::Text | OpCode::Binary | OpCode::Pong => {
                                            let _ = ws.send(frame).await;
                                            if close_after_first {
                                                break;
                                            }
                                        }
                                        OpCode::Ping => {}
                                        OpCode::Close => break,
                                        OpCode::Continuation => {}
                                    }
                                }
                            });
                            Ok::<_, hyper::Error>(resp)
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });
    addr
}

#[tokio::test]
async fn http_executor_lifecycle_and_websocket_roundtrip() {
    let barrier = Arc::new(LifecycleBarrier::default());
    let child = barrier.child();
    assert!(!child.is_cancelled());
    let permit = barrier.begin().unwrap();
    let permit2 = barrier.begin().unwrap();
    assert_eq!(barrier.active_count(), 2);
    drop(permit2);
    assert_eq!(barrier.active_count(), 1);
    assert!(!barrier.shutdown_and_wait(Duration::from_millis(10)).await);
    let wait_task = {
        let b = Arc::clone(&barrier);
        tokio::spawn(async move { b.shutdown_and_wait(Duration::from_secs(2)).await })
    };
    tokio::time::sleep(Duration::from_millis(15)).await;
    drop(permit);
    assert!(wait_task.await.unwrap());
    assert!(barrier.shutdown_and_wait(Duration::from_secs(1)).await);
    assert!(barrier.is_cancelled());
    assert!(child.is_cancelled());
    assert!(matches!(barrier.begin(), Err(TransportError::Closed)));

    let b2 = Arc::new(LifecycleBarrier::new());
    b2.cancel();
    assert!(b2.is_cancelled());

    let http_addr = spawn_test_http_server().await;
    let ws_addr = spawn_test_ws_server(false).await;
    let ws_eof_addr = spawn_test_ws_server(true).await;
    let chunked_addr = spawn_raw_tcp_server(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\n0123456789abcdef\r\n0\r\n\r\n",
        false,
    )
    .await;
    let truncated_addr = spawn_raw_tcp_server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhello",
        false,
    )
    .await;
    let stall_addr = spawn_raw_tcp_server(b"", true).await;

    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);

    let policy = TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("KytrixTest/0.1"),
    };
    let hub = TransportHub::with_system_proxy(
        policy.clone(),
        ProxyTable::default(),
        Arc::new(FakeSystemProxy {
            result: Ok(ResolvedProxy::Direct),
            fp: AtomicU64::new(1),
        }),
    );
    assert_eq!(hub.policy(), &policy);
    assert!(hub.http_pool().is_empty());
    assert!(hub.ws_pool().is_empty());

    let hub_default = TransportHub::new(policy.clone());
    let _ = hub_default.router().current_table();

    let exec = hub.http();
    let route = RouteKey::new_static("test");
    let cancel = CancellationToken::new();

    let resp = exec
        .send(
            HttpRequest {
                route_key: route.clone(),
                method: Method::POST,
                url: Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                profile: HttpProfile::api(),
                headers: HeaderMap::new(),
                body: Some(Bytes::from_static(b"body")),
            },
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.content_length(), Some(11));
    let body = resp.read_bytes_limited(64, &cancel).await.unwrap();
    assert_eq!(body.as_ref(), b"hello world");

    let mut resp_chunk = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    let first = resp_chunk.next_chunk(&cancel).await.unwrap();
    assert_eq!(first.unwrap().as_ref(), b"hello world");
    drop(resp_chunk);

    let resp_stream = exec
        .get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/redir-ok")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    let mut collected = Vec::new();
    let count = resp_stream
        .stream_limited(64, &cancel, &mut |chunk| {
            collected.extend_from_slice(&chunk);
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(count, 11);
    assert_eq!(collected, b"hello world");

    let resp_cb_err = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_cb_err
            .stream_limited(64, &cancel, &mut |_| Err(TransportError::Cancelled))
            .await,
        Err(TransportError::Cancelled)
    ));

    let resp_big = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/big")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_big.read_bytes_limited(32, &cancel).await,
        Err(TransportError::ResponseBodyTooLarge { .. })
    ));

    let resp_big_stream = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/big")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_big_stream
            .stream_limited(32, &cancel, &mut |_| Ok(()))
            .await,
        Err(TransportError::ResponseBodyTooLarge { .. })
    ));

    let resp_chunked_big = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{chunked_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_chunked_big.read_bytes_limited(8, &cancel).await,
        Err(TransportError::ResponseBodyTooLarge { .. })
    ));

    let resp_chunked_stream_big = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{chunked_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_chunked_stream_big
            .stream_limited(8, &cancel, &mut |_| Ok(()))
            .await,
        Err(TransportError::ResponseBodyTooLarge { .. })
    ));

    let resp_trunc = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{truncated_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_trunc.read_bytes_limited(1024, &cancel).await,
        Err(TransportError::ResponseRead { .. })
    ));

    let resp_trunc_stream = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{truncated_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_trunc_stream
            .stream_limited(1024, &cancel, &mut |_| Ok(()))
            .await,
        Err(TransportError::ResponseRead { .. })
    ));

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();

    let resp_read_cancel = exec
        .send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        resp_read_cancel
            .read_bytes_limited(64, &pre_cancelled)
            .await,
        Err(TransportError::Cancelled)
    ));

    let resp_304 = exec
        .get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/not-modified")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(resp_304.status, StatusCode::NOT_MODIFIED);
    drop(resp_304);

    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/redir-loop")).unwrap(),
            HttpProfile {
                max_redirects: 1,
                ..HttpProfile::metadata()
            },
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await,
        Err(TransportError::RedirectLimit { limit: 1 })
    ));

    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/redir-missing")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await,
        Err(TransportError::RedirectMissingLocation)
    ));

    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/redir-bad")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await,
        Err(TransportError::RedirectMalformedLocation { .. })
    ));

    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/redir-ftp")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await,
        Err(TransportError::RedirectDisallowedScheme { .. })
    ));

    let deny_host: HostAllowlist = Arc::new(|_| false);
    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            Some(&deny_host),
            &cancel,
        )
        .await,
        Err(TransportError::RedirectDisallowedHost { .. })
    ));

    assert!(matches!(
        exec.get_with_redirects(
            &route,
            Url::parse(&format!("http://{closed_addr}/")).unwrap(),
            HttpProfile::metadata(),
            HeaderMap::new(),
            None,
            &cancel,
        )
        .await,
        Err(TransportError::Request { .. })
    ));

    assert!(matches!(
        exec.send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{closed_addr}/")).unwrap(),
                HttpProfile::api(),
            ),
            &cancel,
        )
        .await,
        Err(TransportError::Request { .. })
    ));

    assert!(matches!(
        exec.send(
            HttpRequest::get(
                route.clone(),
                Url::parse(&format!("http://{http_addr}/slow")).unwrap(),
                HttpProfile::api(),
            ),
            &pre_cancelled,
        )
        .await,
        Err(TransportError::Cancelled)
    ));

    let bad_sys_hub = TransportHub::with_system_proxy(
        policy.clone(),
        ProxyTable::default().with_default(ProxyRule::System),
        Arc::new(FakeSystemProxy {
            result: Err(TransportError::SystemProxy {
                reason: SmolStr::new_static("nope"),
            }),
            fp: AtomicU64::new(1),
        }),
    );
    assert!(matches!(
        bad_sys_hub
            .http()
            .send(
                HttpRequest::get(
                    route.clone(),
                    Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                    HttpProfile::api(),
                ),
                &cancel,
            )
            .await,
        Err(TransportError::SystemProxy { .. })
    ));
    assert!(matches!(
        bad_sys_hub
            .ws_pool()
            .connect(
                bad_sys_hub.router(),
                bad_sys_hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::SystemProxy { .. })
    ));

    let bad_ua_hub = TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("Bad\nUA"),
    });
    assert!(matches!(
        bad_ua_hub
            .http()
            .send(
                HttpRequest::get(
                    route.clone(),
                    Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                    HttpProfile::api(),
                ),
                &cancel,
            )
            .await,
        Err(TransportError::ClientBuild { .. })
    ));
    assert!(matches!(
        bad_ua_hub
            .ws_pool()
            .connect(
                bad_ua_hub.router(),
                bad_ua_hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::ClientBuild { .. })
    ));
    let mut bad_hdrs = HeaderMap::new();
    bad_hdrs.insert("x-a", HeaderValue::from_static("1"));
    assert!(matches!(
        bad_ua_hub
            .ws_pool()
            .connect(
                bad_ua_hub.router(),
                bad_ua_hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
                bad_hdrs,
                &cancel,
            )
            .await,
        Err(TransportError::ClientBuild { .. })
    ));

    let mid_cancel_hub = TransportHub::new(policy.clone());
    let mid_exec = mid_cancel_hub.http();
    let mid_route = route.clone();
    let mid_url = Url::parse(&format!("http://{http_addr}/slow")).unwrap();
    let mid_cancel = cancel.clone();
    let mid_task = tokio::spawn(async move {
        mid_exec
            .send(
                HttpRequest::get(mid_route, mid_url, HttpProfile::api()),
                &mid_cancel,
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    mid_cancel_hub.lifecycle().cancel();
    assert!(matches!(
        mid_task.await.unwrap(),
        Err(TransportError::Closed)
    ));
    assert!(matches!(
        mid_cancel_hub
            .http()
            .send(
                HttpRequest::get(
                    route.clone(),
                    Url::parse(&format!("http://{http_addr}/ok")).unwrap(),
                    HttpProfile::api(),
                ),
                &cancel,
            )
            .await,
        Err(TransportError::Closed)
    ));
    assert!(matches!(
        mid_cancel_hub
            .ws_pool()
            .connect(
                mid_cancel_hub.router(),
                mid_cancel_hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::Closed)
    ));

    let ws_no_hdr = hub
        .ws_pool()
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    ws_no_hdr.close().await;

    let mut headers = HeaderMap::new();
    headers.insert("x-test", HeaderValue::from_static("1"));
    let mut ws = hub
        .ws_pool()
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
            headers,
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(ws.route().proxy, ResolvedProxy::Direct);

    ws.send_text("ping-text", &cancel).await.unwrap();
    assert_eq!(
        ws.recv(&cancel).await.unwrap(),
        Some(WsMessage::Text(SmolStr::new_static("ping-text")))
    );
    ws.send_binary(Bytes::from_static(b"abc"), &cancel)
        .await
        .unwrap();
    assert_eq!(
        ws.recv(&cancel).await.unwrap(),
        Some(WsMessage::Binary(Bytes::from_static(b"abc")))
    );
    ws.send_ping(Bytes::from_static(b"1234"), &cancel)
        .await
        .unwrap();
    assert_eq!(
        ws.recv(&cancel).await.unwrap(),
        Some(WsMessage::Pong(Bytes::from_static(b"1234")))
    );
    ws.send_pong(Bytes::from_static(b"5678"), &cancel)
        .await
        .unwrap();
    assert_eq!(
        ws.recv(&cancel).await.unwrap(),
        Some(WsMessage::Pong(Bytes::from_static(b"5678")))
    );
    assert!(matches!(
        ws.send_text("x", &pre_cancelled).await,
        Err(TransportError::Cancelled)
    ));
    assert!(matches!(
        ws.recv(&pre_cancelled).await,
        Err(TransportError::Cancelled)
    ));
    ws.close().await;

    let mut ws_eof = hub
        .ws_pool()
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{ws_eof_addr}/ws")).unwrap(),
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    ws_eof.send_text("bye", &cancel).await.unwrap();
    let _ = ws_eof.recv(&cancel).await.unwrap();
    assert_eq!(ws_eof.recv(&cancel).await.unwrap(), None);
    let mut write_failed = false;
    for _ in 0..8 {
        if ws_eof.send_text("after-eof", &cancel).await.is_err() {
            write_failed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(write_failed);
    drop(ws_eof);

    let fast_ws_pool =
        WsClientPool::new(policy.clone()).with_timeouts(Duration::from_millis(30), Duration::ZERO);
    assert!(matches!(
        fast_ws_pool
            .connect(
                hub.router(),
                hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{http_addr}/ok")).unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::WebSocketConnect {
            is_timeout: false,
            ..
        })
    ));
    assert!(matches!(
        fast_ws_pool
            .connect(
                hub.router(),
                hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{stall_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::WebSocketConnect {
            is_timeout: true,
            ..
        })
    ));
    assert!(matches!(
        fast_ws_pool
            .connect(
                hub.router(),
                hub.lifecycle(),
                &route,
                Url::parse(&format!("ws://{stall_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &pre_cancelled,
            )
            .await,
        Err(TransportError::Cancelled)
    ));
    assert!(matches!(
        fast_ws_pool
            .connect(
                hub.router(),
                hub.lifecycle(),
                &route,
                Url::parse("http://not-ws").unwrap(),
                HeaderMap::new(),
                &cancel,
            )
            .await,
        Err(TransportError::InvalidWebSocketScheme { .. })
    ));

    let zero_write_pool =
        WsClientPool::new(policy.clone()).with_timeouts(Duration::from_secs(5), Duration::ZERO);
    let mut ws_zero = zero_write_pool
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    let big_payload = Bytes::from(vec![b'a'; 2 * 1024 * 1024]);
    let mut timed_out = false;
    for _ in 0..8 {
        if let Err(TransportError::WebSocketIo { reason }) =
            ws_zero.send_binary(big_payload.clone(), &cancel).await
            && reason.as_str().contains("timed out")
        {
            timed_out = true;
            break;
        }
    }
    assert!(timed_out);
    drop(ws_zero);

    let ws_close_hub = TransportHub::new(policy);
    let ws_close_pool = Arc::clone(ws_close_hub.ws_pool());
    let ws_close_router = Arc::clone(ws_close_hub.router());
    let ws_close_life = Arc::clone(ws_close_hub.lifecycle());
    let ws_connect_abort = tokio::spawn(async move {
        ws_close_pool
            .connect(
                &ws_close_router,
                &ws_close_life,
                &RouteKey::new_static("t"),
                Url::parse(&format!("ws://{stall_addr}/ws")).unwrap(),
                HeaderMap::new(),
                &CancellationToken::new(),
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    ws_close_hub.lifecycle().cancel();
    assert!(matches!(
        ws_connect_abort.await.unwrap(),
        Err(TransportError::Closed)
    ));

    let ws_io_close_hub = TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    });
    let mut ws_io = ws_io_close_hub
        .ws_pool()
        .connect(
            ws_io_close_hub.router(),
            ws_io_close_hub.lifecycle(),
            &route,
            Url::parse(&format!("ws://{ws_addr}/ws")).unwrap(),
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    ws_io_close_hub.lifecycle().cancel();
    assert!(matches!(
        ws_io.send_text("x", &cancel).await,
        Err(TransportError::Closed)
    ));
    assert!(matches!(
        ws_io.recv(&cancel).await,
        Err(TransportError::Closed)
    ));
    drop(ws_io);

    assert!(hub.shutdown(Duration::from_secs(2)).await);
}

#[test]
fn localhost_domain_matching() {
    for valid in [
        "localhost",
        "LOCALHOST",
        "localhost.",
        "LocalHost.",
        "api.localhost",
        "API.LOCALHOST",
        "api.localhost.",
        "sub.api.localhost",
        "a.b.c.localhost.",
    ] {
        assert!(is_localhost_domain(valid), "expected match for {valid}");
    }

    for invalid in [
        "",
        ".",
        "..",
        ".localhost",
        "..localhost",
        "localhost..",
        "foo..localhost",
        "a..b.localhost",
        "notlocalhost",
        "notlocalhost.",
        "localhost.example.com",
        "api.localhost.example.com",
        "测试域名测试域名",
        "测试.example.com",
    ] {
        assert!(
            !is_localhost_domain(invalid),
            "expected no match for {invalid}"
        );
    }
}

#[tokio::test]
async fn localhost_dns_resolver_returns_loopback_addrs() {
    let expected = vec![
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
        SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0)),
    ];

    for host in [
        "localhost",
        "LOCALHOST.",
        "api.localhost",
        "API.LOCALHOST.",
        "sub.api.localhost",
    ] {
        let name: Name = host.parse().unwrap();
        let addrs: Vec<SocketAddr> = LocalhostDnsResolver.resolve(name).await.unwrap().collect();
        assert_eq!(addrs, expected, "unexpected loopback addrs for {host}");
    }
}

#[tokio::test]
async fn http_executor_resolves_localhost_subdomains_to_loopback() {
    let addr = spawn_test_http_server().await;
    let hub = TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        ProxyTable::default().with_default(ProxyRule::Direct),
        Arc::new(FakeSystemProxy {
            result: Ok(ResolvedProxy::Direct),
            fp: AtomicU64::new(1),
        }),
    );
    let cancel = CancellationToken::new();
    let route = RouteKey::new_static("service:kytrix");

    for host in ["api.localhost", "sub.api.localhost"] {
        let url = Url::parse(&format!("http://{host}:{}/ok", addr.port())).unwrap();
        let resp = hub
            .http()
            .send(
                HttpRequest::get(route.clone(), url, HttpProfile::api()),
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(resp.status, StatusCode::OK);
        let body = resp.read_bytes_limited(1024, &cancel).await.unwrap();
        assert_eq!(body, Bytes::from_static(b"hello world"));
    }

    if let Ok(v6_listener) = TcpListener::bind("[::1]:0").await {
        let v6_port = v6_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((stream, _)) = v6_listener.accept().await {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(|_req: Request<Incoming>| async move {
                            Ok::<_, hyper::Error>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .body(String::from("v6 ok"))
                                    .unwrap(),
                            )
                        }),
                    )
                    .await;
            }
        });
        let v6_url = Url::parse(&format!("http://api.localhost:{v6_port}/ok")).unwrap();
        let resp = hub
            .http()
            .send(HttpRequest::get(route, v6_url, HttpProfile::api()), &cancel)
            .await
            .unwrap();
        assert_eq!(resp.status, StatusCode::OK);
        let body = resp.read_bytes_limited(1024, &cancel).await.unwrap();
        assert_eq!(body, Bytes::from_static(b"v6 ok"));
    }

    assert!(hub.shutdown(Duration::from_secs(2)).await);
}

#[tokio::test]
async fn ws_pool_resolves_localhost_subdomains_to_loopback() {
    let ws_addr = spawn_test_ws_server(false).await;
    let hub = TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        ProxyTable::default().with_default(ProxyRule::Direct),
        Arc::new(FakeSystemProxy {
            result: Ok(ResolvedProxy::Direct),
            fp: AtomicU64::new(1),
        }),
    );
    let cancel = CancellationToken::new();
    let route = RouteKey::new_static("service:kytrix");
    let ws_url = Url::parse(&format!("ws://api.localhost:{}/ws", ws_addr.port())).unwrap();

    let mut ws = hub
        .ws_pool()
        .connect(
            hub.router(),
            hub.lifecycle(),
            &route,
            ws_url,
            HeaderMap::new(),
            &cancel,
        )
        .await
        .unwrap();
    ws.send_text("ping", &cancel).await.unwrap();
    let echoed = ws.recv(&cancel).await.unwrap();
    assert_eq!(echoed, Some(WsMessage::Text(SmolStr::new_static("ping"))));
    ws.close().await;

    assert!(hub.shutdown(Duration::from_secs(2)).await);
}
