use url::Url;

use crate::endpoints::{CLIENT_ID, KytrixEndpoints, SCOPE};

#[test]
fn production_endpoints_match_expected_urls() {
    let ep = KytrixEndpoints::for_environment(true);
    assert_eq!(ep.account_portal_url(), "https://account.kytrix.xyz");
    assert_eq!(
        ep.oauth_token_url().as_str(),
        "https://api.kytrix.xyz/oauth/token"
    );
    assert_eq!(
        ep.oauth_revoke_url().as_str(),
        "https://api.kytrix.xyz/oauth/revoke"
    );
    assert_eq!(
        ep.dashboard_handoff_url().as_str(),
        "https://api.kytrix.xyz/v1/account/dashboard-handoff"
    );
    assert_eq!(
        ep.dashboard_url_with_code("handoff-123").as_str(),
        "https://account.kytrix.xyz/account#handoff-123"
    );
    assert_eq!(ep.ws_url.as_str(), "wss://api.kytrix.xyz/ws");
    assert_eq!(ep.ws_dpop_htu().as_str(), "https://api.kytrix.xyz/ws");
}

#[test]
fn development_endpoints_use_localhost_defaults_and_honor_overrides() {
    let dev = KytrixEndpoints::development_with_overrides(None, None, None);
    assert_eq!(dev.account_portal_url(), "http://localhost:8080");
    assert_eq!(
        dev.oauth_token_url().as_str(),
        "http://localhost:8080/oauth/token"
    );
    assert_eq!(
        dev.oauth_revoke_url().as_str(),
        "http://localhost:8080/oauth/revoke"
    );
    assert_eq!(
        dev.dashboard_handoff_url().as_str(),
        "http://localhost:8080/v1/account/dashboard-handoff"
    );
    assert_eq!(
        dev.dashboard_url_with_code("abc").as_str(),
        "http://localhost:8080/account#abc"
    );
    assert_eq!(dev.ws_url.as_str(), "ws://localhost:8080/ws");
    assert_eq!(dev.ws_dpop_htu().as_str(), "http://localhost:8080/ws");

    let overridden = KytrixEndpoints::development_with_overrides(
        Some("https://portal.dev.local:9443"),
        Some("https://api.dev.local:9443"),
        Some("wss://api.dev.local:9443/ws"),
    );
    assert_eq!(
        overridden.account_portal_url(),
        "https://portal.dev.local:9443"
    );
    assert_eq!(
        overridden.oauth_token_url().as_str(),
        "https://api.dev.local:9443/oauth/token"
    );
    assert_eq!(
        overridden.ws_dpop_htu().as_str(),
        "https://api.dev.local:9443/ws"
    );

    let fallback =
        KytrixEndpoints::development_with_overrides(Some("   "), Some("not-a-valid-url"), Some(""));
    assert_eq!(fallback, dev);
}

#[test]
fn default_for_build_matches_feature_gate() {
    let ep = KytrixEndpoints::default_for_build();
    let expected = KytrixEndpoints::for_environment(cfg!(feature = "production"));
    assert_eq!(ep, expected);
}

#[test]
fn authorize_url_omits_legacy_resource_param_and_includes_oauth_fields() {
    let ep = KytrixEndpoints::for_environment(true);
    let url_str = ep.authorize_url(
        "http://127.0.0.1:43123/callback",
        "state-xyz",
        "challenge-123",
        "thumb-456",
    );
    let parsed = Url::parse(&url_str).expect("valid authorize url");
    assert_eq!(parsed.path(), "/login");
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert!(pairs.contains(&("mode".to_owned(), "oauth".to_owned())));
    assert!(pairs.contains(&("client_id".to_owned(), CLIENT_ID.to_owned())));
    assert!(pairs.contains(&("response_type".to_owned(), "code".to_owned())));
    assert!(pairs.contains(&(
        "redirect_uri".to_owned(),
        "http://127.0.0.1:43123/callback".to_owned()
    )));
    assert!(pairs.contains(&("state".to_owned(), "state-xyz".to_owned())));
    assert!(pairs.contains(&("code_challenge".to_owned(), "challenge-123".to_owned())));
    assert!(pairs.contains(&("code_challenge_method".to_owned(), "S256".to_owned())));
    assert!(pairs.contains(&("scope".to_owned(), SCOPE.to_owned())));
    assert!(pairs.contains(&("dpop_jkt".to_owned(), "thumb-456".to_owned())));
    assert_eq!(pairs.len(), 9);
}

#[test]
fn ws_dpop_htu_maps_schemes_and_strips_query_and_fragment() {
    let mut ep = KytrixEndpoints::for_environment(false);
    ep.ws_url = Url::parse("ws://127.0.0.1:9000/ws?foo=bar#frag").expect("ws url");
    assert_eq!(ep.ws_dpop_htu().as_str(), "http://127.0.0.1:9000/ws");

    ep.ws_url = Url::parse("https://api.kytrix.xyz/ws?foo=bar").expect("https url");
    assert_eq!(ep.ws_dpop_htu().as_str(), "https://api.kytrix.xyz/ws");
}
