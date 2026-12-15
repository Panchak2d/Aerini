use std::collections::HashMap;
use std::sync::OnceLock;

mod records;

/// What an AI provider can do, for callers that filter providers by capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    TextGen,
    ImageGen,
    Embedding,
}

/// How a provider authenticates API requests.
///
/// `apply_auth` handles `BearerToken` (`Authorization: Bearer <key>`) and
/// `HeaderKey(h)` (`<h>: <key>`). `BasicAuth` (A1111) and `None` (ComfyUI) are
/// handled by the node function.
#[derive(Debug)]
pub enum AuthStyle {
    BearerToken,
    HeaderKey(&'static str),
    BasicAuth,
    None,
}

/// Static metadata for one AI provider.
pub struct ProviderRecord {
    pub id: &'static str,
    pub display_name: &'static str,
    pub capabilities: &'static [Capability],
    pub default_base_url: &'static str,
    pub auth_style: AuthStyle,
    pub requires_key: bool,
    /// Fixed headers appended to every request (e.g. `anthropic-version`).
    pub extra_headers: &'static [(&'static str, &'static str)],
}

pub struct ProviderRegistry {
    providers: HashMap<&'static str, ProviderRecord>,
}

static REGISTRY: OnceLock<ProviderRegistry> = OnceLock::new();

impl ProviderRegistry {
    /// Returns the process-wide registry, initialising it on first call.
    pub fn global() -> &'static ProviderRegistry {
        REGISTRY.get_or_init(|| ProviderRegistry {
            providers: records::built_in(),
        })
    }

    /// Look up a provider by id. Returns `None` for unknown ids.
    pub fn get(&self, id: &str) -> Option<&ProviderRecord> {
        self.providers.get(id)
    }

    /// Apply the provider's auth style to a `RequestBuilder`, then its `extra_headers`.
    ///
    /// `BearerToken` and `HeaderKey` add their header only when `api_key` is non-empty,
    /// marked sensitive so `Debug` output and HTTP/2 header compression do not expose it.
    /// `BasicAuth` and `None` add nothing.
    pub fn apply_auth(
        record: &ProviderRecord,
        mut builder: reqwest::RequestBuilder,
        api_key: &str,
    ) -> reqwest::RequestBuilder {
        if !api_key.is_empty() {
            match &record.auth_style {
                AuthStyle::BearerToken => {
                    builder = sensitive_header(builder, "Authorization", &format!("Bearer {}", api_key));
                }
                AuthStyle::HeaderKey(header_name) => {
                    builder = sensitive_header(builder, header_name, api_key);
                }
                AuthStyle::BasicAuth | AuthStyle::None => {}
            }
        }
        for (name, value) in record.extra_headers {
            builder = builder.header(*name, *value);
        }
        builder
    }

    /// Detect the provider id from `base_url` for `provider = "auto"`.
    ///
    /// Returns `"local"` for the host `localhost` or an IP literal that
    /// `check_ssrf_ip` rejects under `SsrfPolicy::Strict`, `"anthropic"` or
    /// `"gemini"` when the host is (a subdomain of) their API domain, and
    /// `"openai"` otherwise. Only the host is inspected, never the path or query.
    ///
    /// No DNS lookup is done: this runs synchronously before the async SSRF
    /// check, so a name like `myollama.local` is not detected as local.
    pub fn detect_from_url(base_url: &str) -> &'static str {
        let parsed = url::Url::parse(base_url)
            .or_else(|_| url::Url::parse(&format!("https://{}", base_url.trim())))
            .ok();
        match parsed.as_ref().and_then(|u| u.host()) {
            Some(url::Host::Domain(d)) => classify_domain(&d.to_ascii_lowercase()),
            Some(url::Host::Ipv4(ip)) => classify_ip(std::net::IpAddr::V4(ip)),
            Some(url::Host::Ipv6(ip)) => classify_ip(std::net::IpAddr::V6(ip)),
            None => "openai",
        }
    }

    /// Resolve the effective base URL for a provider.
    ///
    /// A non-blank `user_url` wins, with surrounding whitespace and trailing slashes
    /// removed. Otherwise the record's `default_base_url` is used (empty for
    /// `local`, `a1111` and `comfyui`, which have no cloud default), and ids
    /// that are not registered fall back to the OpenAI URL.
    ///
    /// For `anthropic` a trailing `/v1` is also removed, because its API paths
    /// already start with `/v1` (`/v1/messages`).
    pub fn resolve_base_url(provider_id: &str, user_url: &str) -> String {
        let user_url = user_url.trim().trim_end_matches('/');
        let raw = if !user_url.is_empty() {
            user_url.to_string()
        } else {
            Self::global()
                .get(provider_id)
                .map(|r| r.default_base_url.to_string())
                .unwrap_or_else(|| "https://api.openai.com/v1".to_string())
        };
        if provider_id == "anthropic" {
            raw.trim_end_matches("/v1").to_string()
        } else {
            raw
        }
    }
}

fn sensitive_header(builder: reqwest::RequestBuilder, name: &'static str, value: &str) -> reqwest::RequestBuilder {
    match reqwest::header::HeaderValue::from_str(value) {
        Ok(mut v) => {
            v.set_sensitive(true);
            builder.header(name, v)
        }
        Err(_) => builder.header(name, value),
    }
}

fn is_domain_or_subdomain(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|p| p.ends_with('.'))
}

fn classify_domain(host: &str) -> &'static str {
    if host == "localhost" {
        "local"
    } else if is_domain_or_subdomain(host, "anthropic.com") {
        "anthropic"
    } else if is_domain_or_subdomain(host, "googleapis.com") || host.contains("generativelanguage") {
        "gemini"
    } else {
        "openai"
    }
}

fn classify_ip(ip: std::net::IpAddr) -> &'static str {
    if crate::nodes::util::check_ssrf_ip(ip, crate::nodes::util::SsrfPolicy::Strict).is_err() {
        "local"
    } else {
        "openai"
    }
}

static SHARED_AI_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static SHARED_REMOTE_AI_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn build_ai_client(policy: crate::nodes::util::SsrfPolicy) -> reqwest::Client {
    crate::nodes::util::guarded_client_builder(policy)
        .timeout(std::time::Duration::from_secs(120))
        .pool_max_idle_per_host(20)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("AI HTTP client init failed")
}

/// Process-wide HTTP client shared by all AI nodes.
///
/// 120 s timeout (`gen_a1111` overrides it per request), no redirects (a redirect
/// to another host would skip the checks made on the configured `base_url`), and
/// connections filtered against the `AllowLocal` SSRF policy at connect time:
/// loopback and private ranges stay reachable for local model servers, while
/// link-local, cloud-metadata and shared address space are refused even when a
/// hostname resolves there after the pre-check.
///
/// Use [`shared_remote_ai_client`] for cloud-only providers.
///
/// Panics if the TLS backend cannot initialise; a node panic fails only that node.
pub fn shared_ai_client() -> reqwest::Client {
    SHARED_AI_CLIENT
        .get_or_init(|| build_ai_client(crate::nodes::util::SsrfPolicy::AllowLocal))
        .clone()
}

/// Same as [`shared_ai_client`] but filtered against the `Strict` SSRF policy,
/// for cloud image providers whose endpoints and result URLs must never be a
/// loopback or private address.
pub fn shared_remote_ai_client() -> reqwest::Client {
    SHARED_REMOTE_AI_CLIENT
        .get_or_init(|| build_ai_client(crate::nodes::util::SsrfPolicy::Strict))
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(auth_style: AuthStyle, extra_headers: &'static [(&'static str, &'static str)]) -> ProviderRecord {
        ProviderRecord {
            id: "test",
            display_name: "Test",
            capabilities: &[Capability::TextGen],
            default_base_url: "",
            auth_style,
            requires_key: false,
            extra_headers,
        }
    }

    fn authed(record: &ProviderRecord, key: &str) -> reqwest::Request {
        let builder = reqwest::Client::new().get("https://example.com");
        ProviderRegistry::apply_auth(record, builder, key).build().unwrap()
    }

    #[test]
    fn global_returns_same_instance() {
        let a = ProviderRegistry::global() as *const ProviderRegistry;
        let b = ProviderRegistry::global() as *const ProviderRegistry;
        assert_eq!(a, b);
    }

    #[test]
    fn known_providers_are_present() {
        let r = ProviderRegistry::global();
        for id in &["openai", "anthropic", "gemini", "local", "gpt_image_1", "gpt_image_2",
                    "dalle3", "nano_banana", "imagen4", "flux_pro", "flux_2_pro",
                    "a1111", "comfyui"] {
            assert!(r.get(id).is_some(), "missing provider: {}", id);
        }
    }

    #[test]
    fn unknown_provider_returns_none() {
        assert!(ProviderRegistry::global().get("does_not_exist").is_none());
    }

    #[test]
    fn auto_is_not_a_registered_provider() {
        assert!(ProviderRegistry::global().get("auto").is_none());
    }

    #[test]
    fn detect_from_url_anthropic() {
        assert_eq!(ProviderRegistry::detect_from_url("https://api.anthropic.com"), "anthropic");
        assert_eq!(ProviderRegistry::detect_from_url("https://eu.api.anthropic.com/v1"), "anthropic");
        assert_eq!(ProviderRegistry::detect_from_url("api.anthropic.com/v1"), "anthropic");
    }

    #[test]
    fn detect_from_url_gemini() {
        assert_eq!(ProviderRegistry::detect_from_url("https://generativelanguage.googleapis.com/v1beta"), "gemini");
        assert_eq!(ProviderRegistry::detect_from_url("https://generativelanguage.example.com"), "gemini");
    }

    #[test]
    fn detect_from_url_openai_default() {
        assert_eq!(ProviderRegistry::detect_from_url("https://api.openai.com/v1"), "openai");
        assert_eq!(ProviderRegistry::detect_from_url("https://api.groq.com"), "openai");
    }

    #[test]
    fn detect_from_url_ignores_provider_names_outside_the_host() {
        for url in [
            "https://proxy.example/anthropic.com",
            "https://proxy.example/v1?upstream=googleapis.com",
            "https://user:pw@proxy.example/generativelanguage",
            "https://notanthropic.com",
        ] {
            assert_eq!(ProviderRegistry::detect_from_url(url), "openai", "{}", url);
        }
    }

    #[test]
    fn detect_from_url_domain_needing_dns_stays_openai() {
        assert_eq!(ProviderRegistry::detect_from_url("http://myollama.local:11434"), "openai");
    }

    #[test]
    fn detect_from_url_local_for_localhost_hostname_any_case() {
        assert_eq!(ProviderRegistry::detect_from_url("http://localhost:11434"), "local");
        assert_eq!(ProviderRegistry::detect_from_url("http://LocalHost:11434"), "local");
    }

    #[test]
    fn detect_from_url_local_for_loopback_ip_literal() {
        assert_eq!(ProviderRegistry::detect_from_url("http://127.0.0.1:11434"), "local");
    }

    #[test]
    fn detect_from_url_local_for_private_range_ip_literal() {
        assert_eq!(ProviderRegistry::detect_from_url("http://192.168.1.50:11434"), "local");
    }

    #[test]
    fn detect_from_url_public_ip_literal_stays_openai() {
        assert_eq!(ProviderRegistry::detect_from_url("http://8.8.8.8:443"), "openai");
    }

    #[test]
    fn apply_auth_sends_the_key_as_a_sensitive_header() {
        let bearer = authed(&record(AuthStyle::BearerToken, &[]), "sk-test");
        let value = bearer.headers().get("authorization").unwrap();
        assert_eq!(value.to_str().unwrap(), "Bearer sk-test");
        assert!(value.is_sensitive());

        let keyed = authed(&record(AuthStyle::HeaderKey("x-api-key"), &[]), "sk-real-key");
        let value = keyed.headers().get("x-api-key").unwrap();
        assert_eq!(value.to_str().unwrap(), "sk-real-key");
        assert!(value.is_sensitive());
    }

    #[test]
    fn apply_auth_with_empty_key_omits_auth_header_but_keeps_extra_headers() {
        for style in [AuthStyle::BearerToken, AuthStyle::HeaderKey("x-api-key")] {
            let req = authed(&record(style, &[("anthropic-version", "2023-06-01")]), "");
            assert!(req.headers().get("authorization").is_none());
            assert!(req.headers().get("x-api-key").is_none());
            assert_eq!(req.headers().get("anthropic-version").unwrap().to_str().unwrap(), "2023-06-01");
        }
    }

    #[test]
    fn aliases_have_correct_auth_style() {
        let r = ProviderRegistry::global();
        for id in ["dalle3", "gpt_image_1"] {
            assert!(matches!(r.get(id).unwrap().auth_style, AuthStyle::BearerToken), "{}", id);
        }
        for id in ["imagen4", "nano_banana"] {
            assert!(matches!(r.get(id).unwrap().auth_style, AuthStyle::HeaderKey("x-goog-api-key")), "{}", id);
        }
    }

    #[test]
    fn local_provider_has_no_cloud_default_and_keyless_bearer_auth() {
        let local = ProviderRegistry::global().get("local").unwrap();
        assert_eq!(local.default_base_url, "");
        assert!(matches!(local.auth_style, AuthStyle::BearerToken));
        assert!(!local.requires_key);
        assert!(local.capabilities.contains(&Capability::TextGen));
    }

    #[test]
    fn resolve_base_url_strips_trailing_v1_for_anthropic() {
        for url in ["https://api.anthropic.com/v1", "https://api.anthropic.com", "https://api.anthropic.com/v1/"] {
            assert_eq!(ProviderRegistry::resolve_base_url("anthropic", url), "https://api.anthropic.com");
        }
    }

    #[test]
    fn resolve_base_url_empty_falls_back_to_registry_default() {
        assert_eq!(ProviderRegistry::resolve_base_url("anthropic", ""), "https://api.anthropic.com");
        assert_eq!(
            ProviderRegistry::resolve_base_url("gemini", ""),
            "https://generativelanguage.googleapis.com/v1beta"
        );
    }

    #[test]
    fn resolve_base_url_user_override_wins() {
        assert_eq!(
            ProviderRegistry::resolve_base_url("openai", "https://my.proxy.com/v1"),
            "https://my.proxy.com/v1"
        );
    }

    #[test]
    fn resolve_base_url_unknown_provider_falls_back_to_openai() {
        assert_eq!(ProviderRegistry::resolve_base_url("unknown_xyz", ""), "https://api.openai.com/v1");
    }

    #[test]
    fn resolve_base_url_trims_whitespace_and_trailing_slash() {
        assert_eq!(
            ProviderRegistry::resolve_base_url("openai", "https://api.openai.com/v1/"),
            "https://api.openai.com/v1"
        );
        assert_eq!(ProviderRegistry::resolve_base_url("openai", " https://x.com/v1/ "), "https://x.com/v1");
        assert_eq!(ProviderRegistry::resolve_base_url("gemini", "  /  "), "https://generativelanguage.googleapis.com/v1beta");
        assert_eq!(ProviderRegistry::resolve_base_url("local", "   "), "");
    }
}
