use proptest::prelude::*;
use url::Url;

use crate::endpoints::{
    CLIENT_ID, DASHBOARD_HANDOFF_PATH, KytrixEndpoints, ROUTE_ACCOUNT, ROUTE_KEY_ACCOUNT,
    ROUTE_KEY_KYTRIX, ROUTE_KEY_X_MEDIA, ROUTE_KYTRIX, ROUTE_X_MEDIA, SCOPE,
};

#[test]
fn route_constants_and_default_environments() {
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

proptest! {
    #[test]
    fn prop_ws_dpop_htu_normalizes_scheme_and_strips_query_fragment(
        scheme in prop_oneof![Just("ws"), Just("wss"), Just("http"), Just("https")],
        host in "[a-z]{3,10}\\.[a-z]{2,5}",
        path in "[a-z0-9/_]{0,16}",
        query in "[a-z0-9=&]{1,12}",
        frag in "[a-z0-9]{1,12}",
    ) {
        let raw = format!("{scheme}://{host}/{path}?{query}#{frag}");
        let ep = KytrixEndpoints {
            account_origin: Url::parse("https://account.kytrix.xyz").unwrap(),
            api_resource: Url::parse("https://api.kytrix.xyz/").unwrap(),
            ws_url: Url::parse(&raw).unwrap(),
        };
        let htu = ep.ws_dpop_htu();
        let parsed = Url::parse(htu.as_str()).unwrap();
        let expected_scheme = match scheme {
            "ws" => "http",
            "wss" => "https",
            other => other,
        };
        prop_assert_eq!(parsed.scheme(), expected_scheme);
        prop_assert!(parsed.query().is_none());
        prop_assert!(parsed.fragment().is_none());
        prop_assert_eq!(parsed.host_str(), Some(host.as_str()));
    }

    #[test]
    fn prop_authorize_url_and_dashboard_url_preserve_parameters(
        port in 1024u16..65535u16,
        state in "[A-Za-z0-9_-]{8,43}",
        challenge in "[A-Za-z0-9_-]{8,43}",
        jkt in "[A-Za-z0-9_-]{8,43}",
        code in "[A-Za-z0-9_-]{8,43}",
    ) {
        let ep = KytrixEndpoints::for_environment(true);
        let redirect_uri = format!("http://127.0.0.1:{port}/oauth/callback");
        let auth_url = ep.authorize_url(&redirect_uri, &state, &challenge, &jkt);
        let parsed = Url::parse(auth_url.as_str()).unwrap();
        let pairs: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
        prop_assert!(pairs.contains(&("redirect_uri".to_owned(), redirect_uri)));
        prop_assert!(pairs.contains(&("state".to_owned(), state)));
        prop_assert!(pairs.contains(&("code_challenge".to_owned(), challenge)));
        prop_assert!(pairs.contains(&("dpop_jkt".to_owned(), jkt)));

        let dash = ep.dashboard_url_with_code(&code);
        let dash_parsed = Url::parse(dash.as_str()).unwrap();
        prop_assert_eq!(dash_parsed.path(), "/dashboard");
        prop_assert_eq!(dash_parsed.fragment(), Some(code.as_str()));
    }
}
