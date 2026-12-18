use smol_str::SmolStr;
use transport::proxy::router::RouteKey;
use url::Url;

pub const CLIENT_ID: &str = "kytrix-desktop";
pub const SCOPE: &str = "realtime";
pub const DASHBOARD_HANDOFF_PATH: &str = "v1/account/dashboard-handoff";
pub const ROUTE_ACCOUNT: &str = "service:account";
pub const ROUTE_KYTRIX: &str = "service:kytrix";
pub const ROUTE_X_MEDIA: &str = "service:x_media";
pub const ROUTE_KEY_ACCOUNT: RouteKey = RouteKey::new_static(ROUTE_ACCOUNT);
pub const ROUTE_KEY_KYTRIX: RouteKey = RouteKey::new_static(ROUTE_KYTRIX);
pub const ROUTE_KEY_X_MEDIA: RouteKey = RouteKey::new_static(ROUTE_X_MEDIA);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KytrixEndpoints {
    pub account_origin: Url,
    pub api_resource: Url,
    pub ws_url: Url,
}

impl KytrixEndpoints {
    pub fn default_for_build() -> Self {
        Self::for_environment(cfg!(feature = "production"))
    }

    pub fn for_environment(production: bool) -> Self {
        if production {
            Self {
                account_origin: Url::parse("https://account.kytrix.xyz")
                    .expect("valid production account origin"),
                api_resource: Url::parse("https://api.kytrix.xyz/")
                    .expect("valid production api resource"),
                ws_url: Url::parse("wss://api.kytrix.xyz").expect("valid production ws url"),
            }
        } else {
            Self {
                account_origin: Url::parse("http://account.localhost")
                    .expect("valid development account origin"),
                api_resource: Url::parse("http://api.localhost/")
                    .expect("valid development api resource"),
                ws_url: Url::parse("ws://api.localhost").expect("valid development ws url"),
            }
        }
    }

    pub fn account_portal_url(&self) -> &str {
        self.account_origin.as_str().trim_end_matches('/')
    }

    pub fn oauth_token_url(&self) -> Url {
        self.account_origin
            .join("/oauth/token")
            .expect("valid oauth token url")
    }

    pub fn oauth_revoke_url(&self) -> Url {
        self.account_origin
            .join("/oauth/revoke")
            .expect("valid oauth revoke url")
    }

    pub fn dashboard_handoff_url(&self) -> Url {
        self.api_resource
            .join(DASHBOARD_HANDOFF_PATH)
            .expect("valid dashboard handoff url")
    }

    pub fn dashboard_url_with_code(&self, code: &str) -> SmolStr {
        let mut url = self
            .account_origin
            .join("/dashboard")
            .expect("valid dashboard url");
        url.set_fragment(Some(code));
        SmolStr::new(url.as_str())
    }

    pub fn authorize_url(
        &self,
        redirect_uri: &str,
        state: &str,
        code_challenge: &str,
        dpop_jkt: &str,
    ) -> SmolStr {
        let mut url = self.account_origin.join("/login").expect("valid login url");
        url.query_pairs_mut()
            .append_pair("mode", "oauth")
            .append_pair("client_id", CLIENT_ID)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("state", state)
            .append_pair("code_challenge", code_challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("resource", self.api_resource.as_str())
            .append_pair("scope", SCOPE)
            .append_pair("dpop_jkt", dpop_jkt);
        SmolStr::new(url.as_str())
    }

    pub fn ws_dpop_htu(&self) -> SmolStr {
        let mut htu = self.ws_url.clone();
        htu.set_fragment(None);
        htu.set_query(None);
        let mapped = match htu.scheme() {
            "ws" => Some("http"),
            "wss" => Some("https"),
            _ => None,
        };
        if let Some(scheme) = mapped {
            let _ = htu.set_scheme(scheme);
        }
        SmolStr::new(htu.as_str())
    }
}
