use url::Url;

use crate::endpoints::{
    CLIENT_ID, DASHBOARD_HANDOFF_PATH, KytrixEndpoints, ROUTE_ACCOUNT, ROUTE_KEY_ACCOUNT,
    ROUTE_KEY_KYTRIX, ROUTE_KEY_X_MEDIA, ROUTE_KYTRIX, ROUTE_X_MEDIA, SCOPE,
};

#[test]
fn endpoints_environments_and_urls() {
    assert_eq!(CLIENT_ID, "kytrix-desktop");
    assert_eq!(SCOPE, "realtime");
    assert_eq!(DASHBOARD_HANDOFF_PATH, "v1/account/dashboard-handoff");
    assert_eq!(ROUTE_KEY_ACCOUNT.as_str(), ROUTE_ACCOUNT);
    assert_eq!(ROUTE_KEY_KYTRIX.as_str(), ROUTE_KYTRIX);
    assert_eq!(ROUTE_KEY_X_MEDIA.as_str(), ROUTE_X_MEDIA);

    let default_ep = KytrixEndpoints::default_for_build();
    let dev = KytrixEndpoints::for_environment(false);
    let prod = KytrixEndpoints::for_environment(true);
    assert_eq!(
        default_ep,
        KytrixEndpoints::for_environment(cfg!(feature = "production"))
    );
    assert_ne!(dev, prod);
    assert_eq!(dev.clone(), dev);
    assert!(!format!("{dev:?}").is_empty());

    assert_eq!(dev.account_portal_url(), "http://account.localhost");
    assert_eq!(
        dev.oauth_token_url().as_str(),
        "http://account.localhost/oauth/token"
    );
    assert_eq!(
        dev.oauth_revoke_url().as_str(),
        "http://account.localhost/oauth/revoke"
    );
    assert_eq!(
        dev.dashboard_handoff_url().as_str(),
        "http://api.localhost/v1/account/dashboard-handoff"
    );
    assert_eq!(
        dev.dashboard_url_with_code("abc123").as_str(),
        "http://account.localhost/dashboard#abc123"
    );
    assert_eq!(dev.ws_dpop_htu().as_str(), "http://api.localhost/");

    assert_eq!(prod.account_portal_url(), "https://account.kytrix.xyz");
    assert_eq!(
        prod.oauth_token_url().as_str(),
        "https://account.kytrix.xyz/oauth/token"
    );
    assert_eq!(
        prod.oauth_revoke_url().as_str(),
        "https://account.kytrix.xyz/oauth/revoke"
    );
    assert_eq!(
        prod.dashboard_handoff_url().as_str(),
        "https://api.kytrix.xyz/v1/account/dashboard-handoff"
    );
    assert_eq!(
        prod.dashboard_url_with_code("xyz").as_str(),
        "https://account.kytrix.xyz/dashboard#xyz"
    );
    assert_eq!(prod.ws_dpop_htu().as_str(), "https://api.kytrix.xyz/");

    let auth_url = prod.authorize_url(
        "http://127.0.0.1:12345/oauth/callback",
        "state_val",
        "challenge_val",
        "jkt_val",
    );
    let parsed = Url::parse(auth_url.as_str()).expect("valid authorize url");
    assert_eq!(parsed.path(), "/login");
    let pairs: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
    assert!(pairs.contains(&("mode".to_owned(), "oauth".to_owned())));
    assert!(pairs.contains(&("client_id".to_owned(), CLIENT_ID.to_owned())));
    assert!(pairs.contains(&("response_type".to_owned(), "code".to_owned())));
    assert!(pairs.contains(&(
        "redirect_uri".to_owned(),
        "http://127.0.0.1:12345/oauth/callback".to_owned()
    )));
    assert!(pairs.contains(&("state".to_owned(), "state_val".to_owned())));
    assert!(pairs.contains(&("code_challenge".to_owned(), "challenge_val".to_owned())));
    assert!(pairs.contains(&("code_challenge_method".to_owned(), "S256".to_owned())));
    assert!(pairs.contains(&("resource".to_owned(), "https://api.kytrix.xyz/".to_owned())));
    assert!(pairs.contains(&("scope".to_owned(), SCOPE.to_owned())));
    assert!(pairs.contains(&("dpop_jkt".to_owned(), "jkt_val".to_owned())));

    let http_ws = KytrixEndpoints {
        account_origin: dev.account_origin,
        api_resource: dev.api_resource,
        ws_url: Url::parse("https://custom.example/ws?a=1#frag").expect("valid url"),
    };
    assert_eq!(http_ws.ws_dpop_htu().as_str(), "https://custom.example/ws");
}
