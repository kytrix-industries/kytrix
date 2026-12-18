use std::{
    sync::{Arc, OnceLock},
    time::{Duration, SystemTime},
};

use bytes::Bytes;
use http::{HeaderValue, StatusCode, header::LOCATION};
use kytrix_model::{error::KytrixError, ports::MediaStore};
use smol_str::SmolStr;
use tempfile::TempDir;
use tokio::runtime::{Handle, Runtime};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
};
use url::Url;

use crate::{
    fake_server_tests::{FakeHttpReply, FakeKytrixServer},
    media::{
        XMediaStore, XMediaStoreConfig, cache_path_for, default_x_media_cache_dir,
        evict_lru_locked, is_allowed_x_media_url, map_media_transport_error, touch_mtime,
        validate_media_body,
    },
};

fn test_rt() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build media test runtime")
    })
}

fn test_handle() -> Handle {
    test_rt().handle().clone()
}

fn plaintext_transport() -> Arc<TransportHub> {
    Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("KytrixMediaTest/0.1"),
    }))
}

#[test]
fn url_allowlist_and_body_validation() {
    assert!(!default_x_media_cache_dir().as_os_str().is_empty());

    assert!(is_allowed_x_media_url(
        &Url::parse("https://pbs.twimg.com/media/1.jpg").unwrap()
    ));
    assert!(is_allowed_x_media_url(
        &Url::parse("https://pbs.twimg.com:443/media/1.jpg").unwrap()
    ));
    assert!(is_allowed_x_media_url(
        &Url::parse("https://video.twimg.com/ext_tw_video/1.mp4").unwrap()
    ));
    assert!(!is_allowed_x_media_url(
        &Url::parse("http://pbs.twimg.com/media/1.jpg").unwrap()
    ));
    assert!(!is_allowed_x_media_url(
        &Url::parse("https://pbs.twimg.com:8443/media/1.jpg").unwrap()
    ));
    assert!(!is_allowed_x_media_url(
        &Url::parse("https://user@pbs.twimg.com/media/1.jpg").unwrap()
    ));
    assert!(!is_allowed_x_media_url(
        &Url::parse("https://:pass@pbs.twimg.com/media/1.jpg").unwrap()
    ));
    assert!(!is_allowed_x_media_url(
        &Url::parse("https://evil.example/media/1.jpg").unwrap()
    ));
    assert!(!is_allowed_x_media_url(
        &Url::parse(&format!("https://pbs.twimg.com/{}", "a".repeat(2040))).unwrap()
    ));

    assert!(validate_media_body(&Bytes::from_static(b"ok"), Some(2)).is_ok());
    assert!(validate_media_body(&Bytes::from_static(b"ok"), None).is_ok());
    assert!(matches!(
        validate_media_body(&Bytes::new(), Some(0)),
        Err(KytrixError::Protocol { .. })
    ));
    assert!(matches!(
        validate_media_body(&Bytes::from_static(b"ok"), Some(5)),
        Err(KytrixError::Protocol { .. })
    ));

    let cfg = XMediaStoreConfig::default();
    assert_eq!(cfg.max_cache_files, 512);
    let default_store = XMediaStore::new(plaintext_transport());
    assert_eq!(default_store.cache_dir(), default_x_media_cache_dir());
}

#[test]
fn transport_error_mapping() {
    assert_eq!(
        map_media_transport_error(TransportError::Cancelled),
        KytrixError::Cancelled
    );
    assert_eq!(
        map_media_transport_error(TransportError::Closed),
        KytrixError::Closed
    );
    assert!(matches!(
        map_media_transport_error(TransportError::ResponseBodyTooLarge {
            limit: 10,
            actual: Some(20),
        }),
        KytrixError::Protocol { .. }
    ));
    for redir_err in [
        TransportError::RedirectLimit { limit: 4 },
        TransportError::RedirectMissingLocation,
        TransportError::RedirectMalformedLocation {
            location: SmolStr::new_static("x"),
        },
        TransportError::RedirectDisallowedScheme {
            scheme: SmolStr::new_static("ftp"),
        },
        TransportError::RedirectDowngrade,
        TransportError::RedirectDisallowedHost {
            host: SmolStr::new_static("bad"),
        },
    ] {
        assert!(matches!(
            map_media_transport_error(redir_err),
            KytrixError::Protocol { .. }
        ));
    }
    assert_eq!(
        map_media_transport_error(TransportError::Request {
            reason: SmolStr::new_static("to"),
            is_connect: false,
            is_timeout: true,
        }),
        KytrixError::Timeout
    );
    assert!(matches!(
        map_media_transport_error(TransportError::ResponseRead {
            reason: SmolStr::new_static("io"),
        }),
        KytrixError::Network { .. }
    ));
}

#[test]
fn fetch_cache_hit_bypass_eviction_and_error_recovery() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let base = server.http_base_url();
        let base_host = Url::parse(base.as_str())
            .unwrap()
            .host_str()
            .unwrap()
            .to_owned();

        {
            let mut st = server.state().lock();
            st.media_routes.insert(
                SmolStr::new_static("/img1"),
                FakeHttpReply::status_body(StatusCode::OK, Bytes::from_static(b"image-one-bytes")),
            );
            st.media_routes.insert(
                SmolStr::new_static("/redir"),
                FakeHttpReply {
                    status: StatusCode::FOUND,
                    headers: vec![(LOCATION, HeaderValue::from_static("/img1"))],
                    body: Bytes::new(),
                    delay: Duration::ZERO,
                },
            );
            st.media_routes.insert(
                SmolStr::new_static("/redir-evil"),
                FakeHttpReply {
                    status: StatusCode::FOUND,
                    headers: vec![(LOCATION, HeaderValue::from_static("https://evil.example/x"))],
                    body: Bytes::new(),
                    delay: Duration::ZERO,
                },
            );
            st.media_routes.insert(
                SmolStr::new_static("/empty"),
                FakeHttpReply::status_body(StatusCode::OK, Bytes::new()),
            );
            st.media_routes.insert(
                SmolStr::new_static("/big"),
                FakeHttpReply::status_body(StatusCode::OK, Bytes::from(vec![b'x'; 256])),
            );
            st.media_routes.insert(
                SmolStr::new_static("/429"),
                FakeHttpReply::status_body(StatusCode::TOO_MANY_REQUESTS, Bytes::new()),
            );
            st.media_routes.insert(
                SmolStr::new_static("/500"),
                FakeHttpReply::status_body(StatusCode::INTERNAL_SERVER_ERROR, Bytes::new()),
            );
            st.media_routes.insert(
                SmolStr::new_static("/403"),
                FakeHttpReply::status_body(StatusCode::FORBIDDEN, Bytes::new()),
            );
            st.media_routes.insert(
                SmolStr::new_static("/slow"),
                FakeHttpReply {
                    status: StatusCode::OK,
                    headers: Vec::new(),
                    body: Bytes::from_static(b"late"),
                    delay: Duration::from_millis(250),
                },
            );
        }

        let tmp = TempDir::new().unwrap();
        let store = XMediaStore::with_config(
            plaintext_transport(),
            tmp.path().join("cache"),
            XMediaStoreConfig {
                overall_deadline: Duration::from_millis(120),
                max_body_bytes: 128,
                max_redirects: 4,
                max_cache_files: 4,
                max_cache_bytes: 1024,
                url_allowlist: Arc::new(move |u: &Url| u.host_str() == Some(base_host.as_str())),
            },
        );
        let cancel = CancellationToken::new();

        assert!(matches!(
            store.fetch(&"a".repeat(2050), false, &cancel).await,
            Err(KytrixError::InvalidArgument { .. })
        ));
        assert!(matches!(
            store.fetch("not a url", false, &cancel).await,
            Err(KytrixError::InvalidArgument { .. })
        ));
        assert!(matches!(
            store
                .fetch("https://evil.example/a.jpg", false, &cancel)
                .await,
            Err(KytrixError::InvalidArgument { .. })
        ));

        let pre_cancel = CancellationToken::new();
        pre_cancel.cancel();
        let url1 = format!("{base}/img1");
        assert_eq!(
            store.fetch(&url1, false, &pre_cancel).await,
            Err(KytrixError::Cancelled)
        );

        let b1 = store
            .fetch(&url1, false, &cancel)
            .await
            .expect("fetch img1");
        assert_eq!(b1.as_ref(), b"image-one-bytes");

        server.state().lock().media_routes.insert(
            SmolStr::new_static("/img1"),
            FakeHttpReply::status_body(StatusCode::OK, Bytes::from_static(b"updated-one")),
        );
        let cached = store.fetch(&url1, false, &cancel).await.expect("cache hit");
        assert_eq!(cached.as_ref(), b"image-one-bytes");

        let bypassed = store
            .fetch(&url1, true, &cancel)
            .await
            .expect("bypass cache");
        assert_eq!(bypassed.as_ref(), b"updated-one");

        store.evict(&url1).await;
        assert!(!cache_path_for(store.cache_dir(), &url1).exists());

        let redir_url = format!("{base}/redir");
        let rb = store
            .fetch(&redir_url, false, &cancel)
            .await
            .expect("redirect ok");
        assert_eq!(rb.as_ref(), b"updated-one");

        assert!(matches!(
            store
                .fetch(&format!("{base}/redir-evil"), false, &cancel)
                .await,
            Err(KytrixError::Protocol { .. })
        ));
        assert!(matches!(
            store.fetch(&format!("{base}/empty"), false, &cancel).await,
            Err(KytrixError::Protocol { .. })
        ));
        assert!(matches!(
            store.fetch(&format!("{base}/big"), false, &cancel).await,
            Err(KytrixError::Protocol { .. })
        ));
        assert_eq!(
            store
                .fetch(&format!("{base}/missing"), false, &cancel)
                .await,
            Err(KytrixError::NotFound)
        );
        assert_eq!(
            store.fetch(&format!("{base}/429"), false, &cancel).await,
            Err(KytrixError::RateLimited)
        );
        assert_eq!(
            store.fetch(&format!("{base}/500"), false, &cancel).await,
            Err(KytrixError::UpstreamUnavailable)
        );
        assert!(matches!(
            store.fetch(&format!("{base}/403"), false, &cancel).await,
            Err(KytrixError::Protocol { .. })
        ));
        assert_eq!(
            store.fetch(&format!("{base}/slow"), false, &cancel).await,
            Err(KytrixError::Timeout)
        );

        let recovered = store.fetch(&url1, false, &cancel).await.expect("recover");
        assert_eq!(recovered.as_ref(), b"updated-one");
    });
}

#[test]
fn concurrent_fetches_preserve_cache_integrity() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let base = server.http_base_url();
        let base_host = Url::parse(base.as_str())
            .unwrap()
            .host_str()
            .unwrap()
            .to_owned();

        {
            let mut st = server.state().lock();
            for idx in 0..6 {
                st.media_routes.insert(
                    SmolStr::new(format!("/c/{idx}")),
                    FakeHttpReply {
                        status: StatusCode::OK,
                        headers: Vec::new(),
                        body: Bytes::from(format!("payload-{idx}")),
                        delay: Duration::from_millis(10),
                    },
                );
            }
        }

        let tmp = TempDir::new().unwrap();
        let store = Arc::new(XMediaStore::with_config(
            plaintext_transport(),
            tmp.path().join("concurrent"),
            XMediaStoreConfig {
                max_cache_files: 16,
                max_cache_bytes: 64 * 1024,
                url_allowlist: Arc::new(move |u: &Url| u.host_str() == Some(base_host.as_str())),
                ..XMediaStoreConfig::default()
            },
        ));
        let cancel = CancellationToken::new();

        let mut handles = Vec::new();
        for round in 0..2 {
            for idx in 0..6 {
                let s = Arc::clone(&store);
                let url = format!("{base}/c/{idx}");
                let tok = cancel.clone();
                handles.push(test_handle().spawn(async move {
                    let data = s.fetch(&url, round == 1 && idx == 0, &tok).await?;
                    Ok::<(usize, Bytes), KytrixError>((idx, data))
                }));
            }
        }

        for h in handles {
            let (idx, bytes) = h.await.unwrap().expect("concurrent fetch succeeds");
            assert_eq!(bytes.as_ref(), format!("payload-{idx}").as_bytes());
        }

        let mut entries = tokio::fs::read_dir(store.cache_dir()).await.unwrap();
        while let Some(entry) = entries.next_entry().await.unwrap() {
            assert_ne!(
                entry.path().extension().and_then(|e| e.to_str()),
                Some("tmp")
            );
        }
    });
}

#[test]
fn lru_eviction_limits_tie_breaking_and_io_errors() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let base = server.http_base_url();
        let base_host = Url::parse(base.as_str())
            .unwrap()
            .host_str()
            .unwrap()
            .to_owned();

        {
            let mut st = server.state().lock();
            st.media_routes.insert(
                SmolStr::new_static("/img1"),
                FakeHttpReply::status_body(StatusCode::OK, Bytes::from_static(b"image-one-bytes")),
            );
            st.media_routes.insert(
                SmolStr::new_static("/img2"),
                FakeHttpReply::status_body(StatusCode::OK, Bytes::from_static(b"image-two-bytes")),
            );
            st.media_routes.insert(
                SmolStr::new_static("/img3"),
                FakeHttpReply::status_body(
                    StatusCode::OK,
                    Bytes::from_static(b"image-three-bytes"),
                ),
            );
        }

        let tmp = TempDir::new().unwrap();
        let store = XMediaStore::with_config(
            plaintext_transport(),
            tmp.path().join("cache"),
            XMediaStoreConfig {
                max_cache_files: 2,
                max_cache_bytes: 1024,
                url_allowlist: Arc::new(move |u: &Url| u.host_str() == Some(base_host.as_str())),
                ..XMediaStoreConfig::default()
            },
        );
        let cancel = CancellationToken::new();

        let url1 = format!("{base}/img1");
        let url2 = format!("{base}/img2");
        let url3 = format!("{base}/img3");

        let _ = store.fetch(&url1, false, &cancel).await.unwrap();
        tokio::fs::write(store.cache_dir().join("leftover.tmp"), b"tmp")
            .await
            .unwrap();
        tokio::fs::create_dir_all(store.cache_dir().join("subdir"))
            .await
            .unwrap();
        let p1_path = cache_path_for(store.cache_dir(), &url1);
        let old_file = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&p1_path)
            .await
            .unwrap();
        old_file
            .set_modified(SystemTime::now() - Duration::from_secs(60))
            .await
            .unwrap();
        drop(old_file);

        let _ = store.fetch(&url2, false, &cancel).await.unwrap();
        let _ = store.fetch(&url3, false, &cancel).await.unwrap();
        assert!(!p1_path.exists());
        assert!(cache_path_for(store.cache_dir(), &url3).exists());

        let tight_dir = TempDir::new().unwrap();
        let tight = XMediaStore::with_config(
            plaintext_transport(),
            tight_dir.path().to_path_buf(),
            XMediaStoreConfig {
                max_cache_files: 10,
                max_cache_bytes: 10,
                ..XMediaStoreConfig::default()
            },
        );
        let p1 = cache_path_for(tight.cache_dir(), "u1");
        let p2 = cache_path_for(tight.cache_dir(), "u2");
        tight.store_cached(&p1, b"12345678").await.unwrap();
        let f1 = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&p1)
            .await
            .unwrap();
        f1.set_modified(SystemTime::now() - Duration::from_secs(30))
            .await
            .unwrap();
        drop(f1);
        tight.store_cached(&p2, b"abcdefgh").await.unwrap();
        assert!(!p1.exists());
        assert!(p2.exists());

        let keep_only = cache_path_for(tight.cache_dir(), "u3");
        tight
            .store_cached(&keep_only, b"0123456789012345")
            .await
            .unwrap();
        assert!(keep_only.exists());

        assert!(
            touch_mtime(&tight_dir.path().join("does-not-exist"))
                .await
                .is_err()
        );

        let dir_target = tight_dir.path().join("target_is_dir");
        tokio::fs::create_dir_all(&dir_target).await.unwrap();
        assert!(tight.store_cached(&dir_target, b"abc").await.is_err());

        let tie_dir = TempDir::new().unwrap();
        let tie_store = XMediaStore::with_config(
            plaintext_transport(),
            tie_dir.path().to_path_buf(),
            XMediaStoreConfig {
                max_cache_files: 1,
                max_cache_bytes: 1024,
                ..XMediaStoreConfig::default()
            },
        );
        let same_time = SystemTime::now() - Duration::from_secs(10);
        let ta = tie_dir.path().join("aaaa");
        let tb = tie_dir.path().join("bbbb");
        let tc = tie_dir.path().join("cccc");
        tokio::fs::write(&ta, b"1").await.unwrap();
        tokio::fs::write(&tb, b"2").await.unwrap();
        for p in [&ta, &tb] {
            let f = tokio::fs::OpenOptions::new()
                .write(true)
                .open(p)
                .await
                .unwrap();
            f.set_modified(same_time).await.unwrap();
        }
        tie_store.store_cached(&tc, b"3").await.unwrap();
        assert!(!ta.exists());
        assert!(!tb.exists());
        assert!(tc.exists());

        assert!(
            evict_lru_locked(&tie_dir.path().join("missing-dir"), &tc, 1, 1024)
                .await
                .is_err()
        );
    });
}
