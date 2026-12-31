// OAuth 2.0 token manager for YouTube, Instagram, TikTok and Google Sheets.
//
// Tokens live in the OS keychain, one JSON blob per `platform:client_id`.
// The callback listens on 127.0.0.1:42069, or an OS-assigned port when that one
// cannot be bound; Instagram needs the registered URI, so it requires 42069.
// Google and TikTok use PKCE. Instagram's Business Login documents none.
//
// Stored tokens are discarded only when the provider rejects the grant itself,
// so a wrong client secret or an outage never costs a login.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use dashmap::DashMap;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::task::JoinSet;
use tokio::time::timeout;
use uuid::Uuid;

use crate::error::NodeError;

// ── Constants ─────────────────────────────────────────────────────────────────

const KEYCHAIN_SERVICE: &str = "aerini-oauth";
const OAUTH_PORT: u16 = 42069;
const CALLBACK_TIMEOUT_SECS: u64 = 60;
const MAX_CALLBACK_CONNECTIONS: usize = 32;
/// An unlock prompt left open blocks the keychain call indefinitely.
const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(60);
const LAUNCHER_GRACE: Duration = Duration::from_secs(2);
/// Run metadata flag a host sets when nobody is present to sign in.
pub const SIGN_IN_DISABLED_KEY: &str = "__oauth_sign_in_disabled";
const EXPIRY_MARGIN_SECS: u64 = 300;
/// Instagram long-lived token lifetime (60 days), stored with a 5-day safety margin.
const INSTAGRAM_LL_EXPIRY_SECS: u64 = 55 * 24 * 3600;
const TIKTOK_ACCESS_EXPIRY_SECS: u64 = 86400;
const GOOGLE_ACCESS_EXPIRY_SECS: u64 = 3600;

// ── Refresh mutex map ────────────────────────────────────────────────────

// Key = "{platform}:{client_id}". Ensures only one caller refreshes a token
// at a time; waiters re-read the keychain after acquiring, avoiding redundant
// refresh calls if the leader already completed.
static REFRESH_LOCKS: OnceLock<DashMap<String, Arc<Mutex<()>>>> = OnceLock::new();

fn refresh_locks() -> &'static DashMap<String, Arc<Mutex<()>>> {
    REFRESH_LOCKS.get_or_init(DashMap::new)
}

// One interactive sign-in at a time, so each gets the preferred port.
static SIGN_IN_FLOW: Mutex<()> = Mutex::const_new(());

fn refresh_lock(platform: &str, client_id: &str) -> Arc<Mutex<()>> {
    let key = format!("{}:{}", platform, client_id);
    refresh_locks()
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

// ── Token storage types ───────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
struct StoredTokens {
    access_token: String,
    /// Instagram issues none; it refreshes with the access token.
    refresh_token: Option<String>,
    /// Unix timestamp (seconds) when the access token expires.
    expires_at: u64,
}

#[derive(Clone)]
pub struct OAuthTokens {
    pub access_token: String,
}

// ── Keychain helpers ──────────────────────────────────────────────────────────

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

fn keychain_error(detail: impl std::fmt::Display) -> NodeError {
    NodeError::unrecoverable("OAUTH_KEYCHAIN_ERROR", format!("OS keychain: {detail}"))
}

/// Runs a blocking keychain operation on the credential's entry.
async fn keychain<T: Send + 'static>(
    platform: &str,
    client_id: &str,
    op: impl FnOnce(keyring::Entry) -> keyring::Result<T> + Send + 'static,
) -> Result<T, NodeError> {
    let user = format!("{platform}:{client_id}");
    let task = tokio::task::spawn_blocking(move || op(keyring::Entry::new(KEYCHAIN_SERVICE, &user)?));
    match timeout(KEYCHAIN_TIMEOUT, task).await {
        Ok(Ok(result)) => result.map_err(keychain_error),
        Ok(Err(e)) => Err(keychain_error(e)),
        Err(_) => Err(keychain_error("no answer, an unlock prompt may be waiting")),
    }
}

/// `None` means signed out: there is no entry, or what is stored cannot be
/// used and signing in again overwrites it.
fn stored_tokens(read: keyring::Result<String>) -> keyring::Result<Option<StoredTokens>> {
    match read {
        Ok(json) => Ok(serde_json::from_str(&json)
            .inspect_err(|e| tracing::warn!("Ignoring unreadable stored OAuth tokens: {e}"))
            .ok()),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(keyring::Error::BadEncoding(_)) => {
            tracing::warn!("Ignoring stored OAuth tokens that are not valid text");
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

async fn load_tokens(platform: &str, client_id: &str) -> Result<Option<StoredTokens>, NodeError> {
    keychain(platform, client_id, |entry| stored_tokens(entry.get_password())).await
}

/// A failed save only warns: the token is still good for this run.
async fn save_tokens(platform: &str, client_id: &str, tokens: &StoredTokens) {
    let saved = match serde_json::to_string(tokens) {
        Ok(json) => keychain(platform, client_id, move |entry| entry.set_password(&json)).await,
        Err(e) => Err(keychain_error(e)),
    };
    if let Err(e) = saved {
        tracing::warn!(
            "OAuth tokens for {platform} could not be saved ({}); the next run will have to sign in again",
            e.message
        );
    }
}

pub async fn clear_tokens(platform: &str, client_id: &str) {
    let cleared = keychain(platform, client_id, |entry| match entry.delete_credential() {
        Err(keyring::Error::NoEntry) => Ok(()),
        other => other,
    })
    .await;
    if let Err(e) = cleared {
        tracing::warn!("Stored OAuth tokens for {platform} could not be removed: {}", e.message);
    }
}

// ── Platform-specific token exchange & refresh ────────────────────────────────

async fn exchange_code(
    platform: &str,
    code: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    verifier: Option<&str>,
) -> Result<StoredTokens, NodeError> {
    match platform {
        "youtube" | "google_sheets" => {
            exchange_code_google(code, client_id, client_secret, redirect_uri, verifier).await
        }
        "instagram" => exchange_code_instagram(code, client_id, client_secret, redirect_uri).await,
        "tiktok" => exchange_code_tiktok(code, client_id, client_secret, redirect_uri, verifier).await,
        p => Err(unknown_platform(p)),
    }
}

async fn refresh_tokens(
    platform: &str,
    client_id: &str,
    client_secret: &str,
    stored: &StoredTokens,
) -> Result<StoredTokens, NodeError> {
    let mut renewed = match platform {
        "youtube" | "google_sheets" => refresh_tokens_google(client_id, client_secret, stored).await,
        "instagram" => refresh_tokens_instagram(stored).await,
        "tiktok" => refresh_tokens_tiktok(client_id, client_secret, stored).await,
        p => Err(unknown_platform(p)),
    }?;
    // A reply without a new refresh token leaves the old one in force.
    renewed.refresh_token = renewed.refresh_token.or_else(|| stored.refresh_token.clone());
    Ok(renewed)
}

fn unknown_platform(platform: &str) -> NodeError {
    NodeError::unrecoverable("UNKNOWN_PLATFORM", format!("Unknown OAuth platform: {platform}"))
}

async fn send(request: reqwest::RequestBuilder) -> Result<reqwest::Response, NodeError> {
    request
        .send()
        .await
        .map_err(|e| NodeError::recoverable("OAUTH_NETWORK_ERROR", crate::nodes::util::reqwest_err_msg(&e)))
}

async fn post_form(url: &str, params: &[(&str, &str)]) -> Result<reqwest::Response, NodeError> {
    send(super::shared_http_client().post(url).form(params)).await
}

fn refresh_token_of<'a>(stored: &'a StoredTokens, provider: &str) -> Result<&'a str, NodeError> {
    stored.refresh_token.as_deref().ok_or_else(|| {
        NodeError::unrecoverable(
            "OAUTH_NO_REFRESH_TOKEN",
            format!("No {provider} refresh token stored. Sign in again."),
        )
    })
}

// ─── Google (YouTube and Sheets) ─────────────────────────────────────────────

const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

async fn exchange_code_google(
    code: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    verifier: Option<&str>,
) -> Result<StoredTokens, NodeError> {
    let mut params = vec![
        ("code", code),
        ("client_id", client_id),
        ("client_secret", client_secret),
        ("redirect_uri", redirect_uri),
        ("grant_type", "authorization_code"),
    ];
    params.extend(verifier.map(|v| ("code_verifier", v)));
    parse_google_token_response(post_form(GOOGLE_TOKEN_URL, &params).await?).await
}

async fn refresh_tokens_google(
    client_id: &str,
    client_secret: &str,
    stored: &StoredTokens,
) -> Result<StoredTokens, NodeError> {
    let params = [
        ("client_id", client_id),
        ("client_secret", client_secret),
        ("refresh_token", refresh_token_of(stored, "Google")?),
        ("grant_type", "refresh_token"),
    ];
    parse_google_token_response(post_form(GOOGLE_TOKEN_URL, &params).await?).await
}

/// Classifies a failed token-endpoint reply. 429 and 5xx are transient.
/// `invalid_grant` (Google, TikTok) and Meta error 190 mean the stored grant is
/// dead. Anything else is a configuration problem that keeps the tokens.
fn endpoint_failure(provider: &str, status: u16, body: &Value) -> NodeError {
    let desc = body["error_description"]
        .as_str()
        .or_else(|| body["error"].as_str())
        .or_else(|| body["error_message"].as_str())
        .or_else(|| body["error"]["message"].as_str())
        .unwrap_or("request failed");
    let desc: String = desc.chars().take(300).collect();
    let message = format!("{provider} OAuth: {desc}");
    if status == 429 || (500..600).contains(&status) {
        NodeError::recoverable("OAUTH_TOKEN_EXCHANGE_FAILED", message)
    } else if body["error"] == "invalid_grant" || body["error"]["code"] == 190 {
        NodeError::unrecoverable("OAUTH_GRANT_REJECTED", format!("{message}. Sign in again."))
    } else {
        NodeError::unrecoverable(
            "OAUTH_TOKEN_EXCHANGE_FAILED",
            format!("{message}. Check the client ID and secret in node settings."),
        )
    }
}

/// True when the provider refused the stored credential itself, as opposed to
/// the refresh merely not completing.
fn requires_reauth(e: &NodeError) -> bool {
    matches!(e.code.as_str(), "OAUTH_NO_REFRESH_TOKEN" | "OAUTH_GRANT_REJECTED")
}

/// Reads a token-endpoint reply. A failure status with an unreadable body (an
/// HTML gateway page) is still classified by its status.
async fn read_token_reply(resp: reqwest::Response, provider: &str) -> Result<Value, NodeError> {
    let status = resp.status();
    let parsed = crate::nodes::util::read_json_response_capped(resp).await;
    if !status.is_success() {
        return Err(endpoint_failure(provider, status.as_u16(), &parsed.unwrap_or(Value::Null)));
    }
    parsed.map_err(|e| NodeError::unrecoverable("OAUTH_PARSE_ERROR", e))
}

fn expiry_after(expires_in: u64) -> u64 {
    now_secs().saturating_add(expires_in)
}

async fn parse_google_token_response(
    resp: reqwest::Response,
) -> Result<StoredTokens, NodeError> {
    let body = read_token_reply(resp, "Google").await?;
    let access_token = body["access_token"]
        .as_str()
        .ok_or_else(|| NodeError::unrecoverable("OAUTH_PARSE_ERROR", "No access_token in response"))?
        .to_string();
    let expires_in = body["expires_in"].as_u64().unwrap_or(GOOGLE_ACCESS_EXPIRY_SECS);
    let refresh_token = body["refresh_token"].as_str().map(str::to_string);

    Ok(StoredTokens {
        access_token,
        refresh_token,
        expires_at: expiry_after(expires_in),
    })
}

// ─── Instagram ────────────────────────────────────────────────────────────────

/// The short-lived exchange is documented as `{"data":[{..}]}`; the flat form
/// is still accepted.
fn instagram_short_token(body: &Value) -> Option<&str> {
    body["access_token"].as_str().or_else(|| body["data"][0]["access_token"].as_str())
}

async fn exchange_code_instagram(
    code: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
) -> Result<StoredTokens, NodeError> {
    let params = [
        ("client_id", client_id),
        ("client_secret", client_secret),
        ("grant_type", "authorization_code"),
        ("redirect_uri", redirect_uri),
        ("code", code),
    ];
    let short_resp = post_form("https://api.instagram.com/oauth/access_token", &params).await?;
    let short_body = read_token_reply(short_resp, "Instagram").await?;
    let short_token = instagram_short_token(&short_body)
        .ok_or_else(|| NodeError::unrecoverable("OAUTH_PARSE_ERROR", "No access_token in Instagram response"))?;

    let request = super::shared_http_client()
        .get("https://graph.instagram.com/access_token")
        .query(&[
            ("grant_type", "ig_exchange_token"),
            ("client_secret", client_secret),
            ("access_token", short_token),
        ]);
    instagram_long_lived(send(request).await?).await
}

async fn refresh_tokens_instagram(stored: &StoredTokens) -> Result<StoredTokens, NodeError> {
    let request = super::shared_http_client()
        .get("https://graph.instagram.com/refresh_access_token")
        .query(&[
            ("grant_type", "ig_refresh_token"),
            ("access_token", &stored.access_token),
        ]);
    instagram_long_lived(send(request).await?).await
}

async fn instagram_long_lived(resp: reqwest::Response) -> Result<StoredTokens, NodeError> {
    let body = read_token_reply(resp, "Instagram").await?;
    let access_token = body["access_token"]
        .as_str()
        .ok_or_else(|| NodeError::unrecoverable("OAUTH_PARSE_ERROR", "No long-lived access_token from Instagram"))?
        .to_string();

    Ok(StoredTokens {
        access_token,
        refresh_token: None,
        expires_at: expiry_after(INSTAGRAM_LL_EXPIRY_SECS),
    })
}

// ─── TikTok ───────────────────────────────────────────────────────────────────

const TIKTOK_TOKEN_URL: &str = "https://open.tiktokapis.com/v2/oauth/token/";

async fn exchange_code_tiktok(
    code: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    verifier: Option<&str>,
) -> Result<StoredTokens, NodeError> {
    // TikTok uses client_key instead of client_id.
    let mut params = vec![
        ("client_key", client_id),
        ("client_secret", client_secret),
        ("code", code),
        ("grant_type", "authorization_code"),
        ("redirect_uri", redirect_uri),
    ];
    params.extend(verifier.map(|v| ("code_verifier", v)));
    parse_tiktok_token_response(post_form(TIKTOK_TOKEN_URL, &params).await?).await
}

async fn refresh_tokens_tiktok(
    client_id: &str,
    client_secret: &str,
    stored: &StoredTokens,
) -> Result<StoredTokens, NodeError> {
    let params = [
        ("client_key", client_id),
        ("client_secret", client_secret),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token_of(stored, "TikTok")?),
    ];
    parse_tiktok_token_response(post_form(TIKTOK_TOKEN_URL, &params).await?).await
}

async fn parse_tiktok_token_response(
    resp: reqwest::Response,
) -> Result<StoredTokens, NodeError> {
    let status = resp.status().as_u16();
    let body = read_token_reply(resp, "TikTok").await?;

    // The endpoint documents its error body but not an HTTP status for it, so
    // a reply without an access token is a failure whatever the status was.
    let Some(access_token) = body["access_token"].as_str().filter(|t| !t.is_empty()) else {
        return Err(endpoint_failure("TikTok", status.max(400), &body));
    };
    let refresh_token = body["refresh_token"].as_str().map(str::to_string);
    let expires_in = body["expires_in"].as_u64().unwrap_or(TIKTOK_ACCESS_EXPIRY_SECS);

    Ok(StoredTokens {
        access_token: access_token.to_string(),
        refresh_token,
        expires_at: expiry_after(expires_in),
    })
}

// ── PKCE and authorization URL ───────────────────────────────────────────────

struct Pkce {
    verifier: String,
    challenge: String,
}

fn sha256(data: &[u8]) -> rustls::crypto::hash::Output {
    rustls::crypto::ring::cipher_suite::TLS13_AES_128_GCM_SHA256
        .tls13()
        .expect("TLS 1.3 cipher suite")
        .common
        .hash_provider
        .hash(data)
}

/// TikTok's desktop flow wants the challenge in hex; RFC 7636 (Google) wants
/// unpadded base64url.
fn pkce_challenge(platform: &str, verifier: &str) -> Option<String> {
    let digest = sha256(verifier.as_bytes());
    match platform {
        "youtube" | "google_sheets" => Some(URL_SAFE_NO_PAD.encode(digest.as_ref())),
        "tiktok" => Some(digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()),
        _ => None,
    }
}

fn new_pkce(platform: &str) -> Option<Pkce> {
    let mut random = [0u8; 32];
    OsRng.fill_bytes(&mut random);
    let verifier = URL_SAFE_NO_PAD.encode(random);
    let challenge = pkce_challenge(platform, &verifier)?;
    Some(Pkce { verifier, challenge })
}

fn build_auth_url(
    platform: &str,
    client_id: &str,
    state: &str,
    redirect_uri: &str,
    pkce: Option<&Pkce>,
) -> Result<String, NodeError> {
    const GOOGLE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
    const OFFLINE: &str = "&access_type=offline&prompt=consent";
    let (endpoint, id_param, scope, extra) = match platform {
        "youtube" => (GOOGLE, "client_id", "https://www.googleapis.com/auth/youtube.upload", OFFLINE),
        "google_sheets" => (GOOGLE, "client_id", "https://www.googleapis.com/auth/spreadsheets", OFFLINE),
        "instagram" => (
            "https://www.instagram.com/oauth/authorize",
            "client_id",
            "instagram_business_basic,instagram_business_content_publish",
            "",
        ),
        "tiktok" => ("https://www.tiktok.com/v2/auth/authorize/", "client_key", "video.publish", ""),
        p => return Err(unknown_platform(p)),
    };
    let mut url = format!(
        "{endpoint}?{id_param}={}&redirect_uri={}&response_type=code&scope={}{extra}&state={}",
        pct_encode(client_id),
        pct_encode(redirect_uri),
        pct_encode(scope),
        pct_encode(state),
    );
    if let Some(p) = pkce {
        url.push_str(&format!("&code_challenge={}&code_challenge_method=S256", p.challenge));
    }
    Ok(url)
}

fn pct_encode(s: &str) -> String {
    s.bytes().fold(String::new(), |mut acc, b| {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                acc.push(b as char);
            }
            _ => acc.push_str(&format!("%{:02X}", b)),
        }
        acc
    })
}

// ── Browser launch ───────────────────────────────────────────────────────────

/// The Windows launcher is `rundll32`, not `cmd /C start`: cmd treats the `&`
/// between query parameters as a command separator and cuts the URL.
fn browser_command(url: &str) -> std::io::Result<Command> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "browser launch refused: URL is not http(s)",
        ));
    }
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("open");
        command.arg(url);
        Ok(command)
    }
    #[cfg(target_os = "windows")]
    {
        let mut command = Command::new("rundll32");
        command.args(["url.dll,FileProtocolHandler", url]);
        Ok(command)
    }
    #[cfg(target_os = "linux")]
    {
        let mut command = Command::new("xdg-open");
        command.arg(url);
        crate::nodes::util::restore_host_library_env(&mut command);
        Ok(command)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no browser launcher for this platform"))
}

/// Fails when the launcher exits unsuccessfully at once. One still running
/// after the grace period is taken to be showing the page.
async fn launch(mut command: Command) -> std::io::Result<()> {
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    match timeout(LAUNCHER_GRACE, child.wait()).await {
        Ok(status) => {
            let status = status?;
            if status.success() {
                Ok(())
            } else {
                Err(std::io::Error::other(format!("browser launcher failed with {status}")))
            }
        }
        Err(_) => {
            tokio::spawn(async move { child.wait().await });
            Ok(())
        }
    }
}

// ── Local OAuth callback listener (closed on every exit path) ─────────────

/// Waits for the OAuth callback on an already-bound `TcpListener`.
/// The caller owns the listener; it is dropped when this function returns.
async fn listen_for_callback(
    listener: &TcpListener,
    expected_state: &str,
) -> Result<String, NodeError> {
    let result = timeout(
        Duration::from_secs(CALLBACK_TIMEOUT_SECS),
        accept_callback(listener, expected_state),
    )
    .await;

    match result {
        Ok(inner) => inner,
        Err(_) => Err(NodeError::unrecoverable(
            "OAUTH_TIMEOUT",
            format!(
                "No OAuth callback received within {} seconds. \
                Try again.",
                CALLBACK_TIMEOUT_SECS
            ),
        )),
    }
}

/// Keeps accepting connections until one carries a valid callback. Anything
/// else (a favicon request, a port scan, a wrong `state`, an idle socket) is
/// answered or dropped on its own task, so it can neither end the sign-in nor
/// hold up the real redirect.
async fn accept_callback(
    listener: &TcpListener,
    expected_state: &str,
) -> Result<String, NodeError> {
    let expected_state: Arc<str> = Arc::from(expected_state);
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept(), if connections.len() < MAX_CALLBACK_CONNECTIONS => match accepted {
                Ok((stream, _)) => {
                    connections.spawn(answer_connection(stream, expected_state.clone()));
                }
                // One aborted connection says nothing about the listener.
                Err(e) if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::Interrupted
                ) => {}
                Err(e) => return Err(listener_error(e)),
            },
            Some(answered) = connections.join_next() => {
                if let Ok(Some(outcome)) = answered {
                    return outcome;
                }
            }
        }
    }
}

async fn answer_connection(
    mut stream: tokio::net::TcpStream,
    expected_state: Arc<str>,
) -> Option<Result<String, NodeError>> {
    let request = timeout(Duration::from_secs(5), read_request_head(&mut stream))
        .await
        .ok()??;
    let (status_line, page, outcome) = classify_callback(&request, &expected_state);
    let response = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: text/html; charset=UTF-8\r\n\
        Content-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{}",
        page.len(),
        page
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
    outcome
}

/// Reads up to the end of the HTTP request head, capped at 16 KB (no
/// legitimate OAuth redirect needs more). `None` when nothing usable arrived.
async fn read_request_head(stream: &mut tokio::net::TcpStream) -> Option<String> {
    const MAX_HEADER_BYTES: usize = 16 * 1024;
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    loop {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= MAX_HEADER_BYTES {
            break;
        }
    }
    if buf.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&buf).into_owned())
    }
}

type CallbackDecision = (&'static str, &'static str, Option<Result<String, NodeError>>);

const PAGE_OK: &str = "<html><body style='font-family:sans-serif;padding:2rem'>\
    <h2>Authentication successful</h2>\
    <p>You can close this tab and return to Aerini.</p></body></html>";
const PAGE_FAILED: &str = "<html><body style='font-family:sans-serif;padding:2rem'>\
    <h2>Authentication failed</h2>\
    <p>Return to Aerini for details and try again.</p></body></html>";
const PAGE_NOT_FOUND: &str = "<html><body>Not found</body></html>";

/// Decides what to answer a request on the callback port and whether it ends
/// the wait. Only a `GET /callback` whose `state` matches can end it.
fn classify_callback(request: &str, expected_state: &str) -> CallbackDecision {
    let mut parts = request.lines().next().unwrap_or("").split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if method != "GET" || path != "/callback" {
        return ("404 Not Found", PAGE_NOT_FOUND, None);
    }

    let state_matches = extract_query_param(query, "state")
        .is_some_and(|s| super::util::secrets_equal(&s, expected_state));
    if !state_matches {
        return ("400 Bad Request", PAGE_FAILED, None);
    }

    if let Some(error) = extract_query_param(query, "error") {
        let detail = extract_query_param(query, "error_description").unwrap_or_default();
        let message: String = format!("The provider reported '{error}'. {detail}").chars().take(300).collect();
        return (
            "200 OK",
            PAGE_FAILED,
            Some(Err(NodeError::unrecoverable("OAUTH_DENIED", message.trim().to_string()))),
        );
    }

    match extract_query_param(query, "code") {
        // Instagram appends #_ to auth codes.
        Some(code) if !code.is_empty() => (
            "200 OK",
            PAGE_OK,
            Some(Ok(code.trim_end_matches("#_").to_string())),
        ),
        _ => (
            "200 OK",
            PAGE_FAILED,
            Some(Err(NodeError::unrecoverable(
                "OAUTH_NO_CODE",
                "No authorization code in OAuth callback.",
            ))),
        ),
    }
}

fn extract_query_param(qs: &str, key: &str) -> Option<String> {
    for pair in qs.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(pct_decode(v));
            }
        }
    }
    None
}

fn pct_decode(s: &str) -> String {
    let raw = s.as_bytes();
    let mut bytes: Vec<u8> = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        match raw[i] {
            b'%' => {
                let escaped = raw
                    .get(i + 1..i + 3)
                    .and_then(|h| std::str::from_utf8(h).ok())
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                match escaped {
                    Some(b) => {
                        bytes.push(b);
                        i += 3;
                    }
                    None => {
                        bytes.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                bytes.push(b' ');
                i += 1;
            }
            b => {
                bytes.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

// ── Full OAuth flow ───────────────────────────────────────────────────────────

fn listener_error(e: std::io::Error) -> NodeError {
    NodeError::unrecoverable("OAUTH_LISTENER_ERROR", e.to_string())
}

/// Binds the preferred port, falling back to an OS-assigned one on any error:
/// Windows reports a reserved port as access denied, not address in use.
async fn bind_oauth_listener() -> Result<TcpListener, NodeError> {
    match TcpListener::bind(("127.0.0.1", OAUTH_PORT)).await {
        Ok(listener) => Ok(listener),
        Err(_) => TcpListener::bind(("127.0.0.1", 0)).await.map_err(listener_error),
    }
}

/// The callback port a sign-in started now would use. The Setup Guide shows it
/// as the redirect URI to register; another process can take the port between
/// this probe and the sign-in.
pub async fn probe_redirect_port() -> Result<u16, NodeError> {
    let listener = bind_oauth_listener().await?;
    listener.local_addr().map(|addr| addr.port()).map_err(listener_error)
}

async fn run_full_oauth_flow(
    platform: &str,
    client_id: &str,
    client_secret: &str,
) -> Result<StoredTokens, NodeError> {
    let _flow = SIGN_IN_FLOW.lock().await;
    let listener = bind_oauth_listener().await?;
    let port = listener.local_addr().map_err(listener_error)?.port();
    if platform == "instagram" && port != OAUTH_PORT {
        return Err(NodeError::unrecoverable(
            "OAUTH_LISTENER_ERROR",
            format!(
                "Port {OAUTH_PORT} is not available. Instagram accepts only the redirect URI registered \
                 for the app; free the port and try again."
            ),
        ));
    }

    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let state = Uuid::new_v4().to_string();
    let pkce = new_pkce(platform);
    let auth_url = build_auth_url(platform, client_id, &state, &redirect_uri, pkce.as_ref())?;

    let opened = match browser_command(&auth_url) {
        Ok(command) => launch(command).await,
        Err(e) => Err(e),
    };
    opened.map_err(|e| {
        NodeError::unrecoverable(
            "OAUTH_BROWSER_UNAVAILABLE",
            format!(
                "Could not open a browser on this machine ({e}). Sign in from a machine with a desktop and a browser."
            ),
        )
    })?;

    let code = listen_for_callback(&listener, &state).await?;
    drop(listener);

    let verifier = pkce.as_ref().map(|p| p.verifier.as_str());
    exchange_code(platform, &code, client_id, client_secret, &redirect_uri, verifier)
        .await
        .map_err(|e| {
            NodeError::unrecoverable(
                "OAUTH_TOKEN_EXCHANGE_FAILED",
                format!("OAuth token exchange failed: {}", e.message),
            )
        })
}

// ── Public entry point ────────────────────────────────────────────────────────

/// Obtain a valid access token for the given platform credential.
///
/// Returns the stored token while it is fresh. Otherwise, holding the
/// per-credential lock, it re-reads the keychain, refreshes, and when there is
/// nothing usable signs in through the browser, so concurrent callers share one
/// sign-in. A transient refresh failure keeps the stored tokens.
/// With `allow_sign_in` false no browser is opened.
pub async fn get_tokens(
    platform: &str,
    client_id: &str,
    client_secret: &str,
    allow_sign_in: bool,
) -> Result<OAuthTokens, NodeError> {
    let fresh_enough = |t: &StoredTokens| t.expires_at > now_secs().saturating_add(EXPIRY_MARGIN_SECS);

    if let Some(stored) = load_tokens(platform, client_id).await? {
        if fresh_enough(&stored) {
            return Ok(OAuthTokens { access_token: stored.access_token });
        }
    }

    let lock = refresh_lock(platform, client_id);
    let _guard = lock.lock().await;

    if let Some(stored) = load_tokens(platform, client_id).await? {
        if fresh_enough(&stored) {
            return Ok(OAuthTokens { access_token: stored.access_token });
        }
        match refresh_tokens(platform, client_id, client_secret, &stored).await {
            Ok(new_tokens) => {
                save_tokens(platform, client_id, &new_tokens).await;
                return Ok(OAuthTokens { access_token: new_tokens.access_token });
            }
            Err(e) if !requires_reauth(&e) => return Err(e),
            Err(_) => clear_tokens(platform, client_id).await,
        }
    }

    if !allow_sign_in {
        return Err(NodeError::unrecoverable(
            "OAUTH_SIGN_IN_REQUIRED",
            format!(
                "{platform} needs a browser sign-in, which this run cannot do. \
                 Run the node once from the desktop app."
            ),
        ));
    }
    let tokens = run_full_oauth_flow(platform, client_id, client_secret).await?;
    save_tokens(platform, client_id, &tokens).await;
    Ok(OAuthTokens { access_token: tokens.access_token })
}

// ── Tests ───────────────────────────────────────
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn browser_command_refuses_non_http_schemes() {
        for url in ["file:///etc/passwd", "javascript:alert(1)", "ms-msdt:/id", ""] {
            let err = browser_command(url).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{url}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_launcher_that_exits_unsuccessfully_is_reported() {
        assert!(launch(Command::new("false")).await.is_err());
        assert!(launch(Command::new("true")).await.is_ok());
    }

    #[test]
    fn auth_url_has_the_platform_scope_and_a_challenge_where_pkce_applies() {
        let url = |platform| {
            let pkce = new_pkce(platform);
            build_auth_url(platform, "abc", "st", "http://127.0.0.1:42069/callback", pkce.as_ref()).unwrap()
        };
        let sheets = url("google_sheets");
        assert!(sheets.contains("scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fspreadsheets&"), "{sheets}");
        assert!(sheets.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A42069%2Fcallback&"), "{sheets}");
        assert!(url("tiktok").contains("client_key=abc&"));
        for platform in ["youtube", "google_sheets", "tiktok"] {
            assert!(url(platform).contains("&code_challenge_method=S256"), "{platform}");
        }
        let instagram = url("instagram");
        assert!(instagram.starts_with("https://www.instagram.com/oauth/authorize?"), "{instagram}");
        assert!(!instagram.contains("code_challenge"));
        assert_eq!(
            build_auth_url("bogus", "id", "st", "http://x/callback", None).unwrap_err().code,
            "UNKNOWN_PLATFORM"
        );
    }

    #[test]
    fn pkce_challenge_encoding_follows_each_provider() {
        // RFC 7636 appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            pkce_challenge("youtube", verifier).as_deref(),
            Some("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM")
        );
        assert_eq!(
            pkce_challenge("tiktok", verifier).as_deref(),
            Some("13d31e961a1ad8ec2f16b10c4c982e0876a878ad6df144566ee1894acb70f9c3")
        );
        assert_eq!(new_pkce("youtube").unwrap().verifier.len(), 43);
    }

    #[test]
    fn instagram_short_token_is_read_from_either_reply_shape() {
        for body in [json!({ "access_token": "t" }), json!({ "data": [{ "access_token": "t" }] })] {
            assert_eq!(instagram_short_token(&body), Some("t"), "{body}");
        }
        assert_eq!(instagram_short_token(&json!({ "data": [] })), None);
    }

    #[test]
    fn only_a_missing_or_unusable_entry_reads_as_signed_out() {
        assert!(stored_tokens(Err(keyring::Error::NoEntry)).unwrap().is_none());
        assert!(stored_tokens(Ok("not json".into())).unwrap().is_none());
        let locked = keyring::Error::NoStorageAccess("locked".into());
        assert!(stored_tokens(Err(locked)).is_err());
    }

    #[tokio::test]
    async fn probe_redirect_port_falls_back_then_recovers() {
        // The only test that binds 42069, so it cannot race another one.
        let held = TcpListener::bind(("127.0.0.1", OAUTH_PORT))
            .await
            .expect("test setup: must be able to bind 42069 when no other listener holds it");

        let fallback_port = probe_redirect_port()
            .await
            .expect("probe should fall back to an OS-assigned port, not fail");
        assert_ne!(fallback_port, OAUTH_PORT, "must not report the port it couldn't actually bind");
        assert_ne!(fallback_port, 0, "must report the real assigned port, not the wildcard");

        drop(held);

        let preferred_port = probe_redirect_port()
            .await
            .expect("probe should succeed once 42069 is free");
        assert_eq!(preferred_port, OAUTH_PORT);
    }

    fn is_ok_with(decision: &CallbackDecision, code: &str) -> bool {
        matches!(&decision.2, Some(Ok(c)) if c == code) && decision.0.starts_with("200")
    }

    #[test]
    fn only_a_get_callback_with_the_right_state_can_end_the_wait() {
        let req = |line: &str| format!("{line} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");

        assert!(is_ok_with(&classify_callback(&req("GET /callback?code=abc%2F1&state=S1"), "S1"), "abc/1"));
        assert!(is_ok_with(&classify_callback(&req("GET /callback?state=S1&code=x%23_"), "S1"), "x"));

        let ignored = [
            "GET /favicon.ico",
            "POST /callback?code=abc&state=S1",
            "GET /callback?code=abc&state=WRONG",
            "GET /callback?code=abc",
            "GET /callback?error=access_denied&state=WRONG",
            "",
        ];
        for line in ignored {
            let (status, _, outcome) = classify_callback(&req(line), "S1");
            assert!(outcome.is_none(), "{line:?} must not end the wait");
            assert!(status.starts_with('4'), "{line:?} -> {status}");
        }

        let denied = classify_callback(&req("GET /callback?error=access_denied&error_description=User+said+no&state=S1"), "S1");
        let err = denied.2.unwrap().unwrap_err();
        assert_eq!(err.code, "OAUTH_DENIED");
        assert!(err.message.contains("access_denied") && err.message.contains("User said no"), "{}", err.message);
        assert_eq!(denied.1, PAGE_FAILED, "a refused login must not show the success page");

        let no_code = classify_callback(&req("GET /callback?state=S1"), "S1");
        assert_eq!(no_code.2.unwrap().unwrap_err().code, "OAUTH_NO_CODE");
    }

    async fn http_get(port: u16, request: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut out = String::new();
        stream.read_to_string(&mut out).await.unwrap();
        out
    }

    #[tokio::test]
    async fn stray_connections_do_not_consume_the_single_callback() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let waiting = tokio::spawn(async move { accept_callback(&listener, "S1").await });

        let favicon = http_get(port, "GET /favicon.ico HTTP/1.1\r\n\r\n").await;
        assert!(favicon.starts_with("HTTP/1.1 404"), "{favicon}");
        let forged = http_get(port, "GET /callback?code=evil&state=guess HTTP/1.1\r\n\r\n").await;
        assert!(forged.starts_with("HTTP/1.1 400") && forged.contains("Authentication failed"), "{forged}");
        let _idle = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        assert!(!waiting.is_finished(), "the wait must survive stray requests");

        let real = timeout(Duration::from_secs(2), http_get(port, "GET /callback?code=GOOD&state=S1 HTTP/1.1\r\n\r\n"))
            .await
            .expect("an idle connection must not delay the callback");
        assert!(real.starts_with("HTTP/1.1 200") && real.contains("Authentication successful"), "{real}");
        assert_eq!(waiting.await.unwrap().unwrap(), "GOOD");
    }

    #[test]
    fn token_endpoint_failures_are_classified_and_only_a_rejected_grant_forces_sign_in() {
        let revoked = json!({ "error": "invalid_grant", "error_description": "Token has been revoked." });
        let meta = json!({ "error": { "message": "Invalid OAuth access token", "code": 190 } });
        let bad_secret = json!({ "error": "invalid_client" });
        let cases = [
            (400, &revoked, "OAUTH_GRANT_REJECTED", false, true),
            (400, &meta, "OAUTH_GRANT_REJECTED", false, true),
            (401, &bad_secret, "OAUTH_TOKEN_EXCHANGE_FAILED", false, false),
            (429, &revoked, "OAUTH_TOKEN_EXCHANGE_FAILED", true, false),
            (503, &Value::Null, "OAUTH_TOKEN_EXCHANGE_FAILED", true, false),
        ];
        for (status, body, code, recoverable, reauth) in cases {
            let e = endpoint_failure("Google", status, body);
            assert_eq!((e.code.as_str(), e.recoverable), (code, recoverable), "{status} {body}");
            assert_eq!(requires_reauth(&e), reauth, "{status} {body}");
        }
        assert!(endpoint_failure("Google", 400, &revoked).message.contains("Token has been revoked."));
        assert!(endpoint_failure("Google", 401, &bad_secret).message.contains("client ID and secret"));

        for code in ["OAUTH_PARSE_ERROR", "OAUTH_NETWORK_ERROR", "OAUTH_KEYCHAIN_ERROR"] {
            assert!(!requires_reauth(&NodeError::unrecoverable(code, "x")), "{code} must keep the stored tokens");
        }
        assert!(requires_reauth(&NodeError::unrecoverable("OAUTH_NO_REFRESH_TOKEN", "x")));
    }

    #[test]
    fn percent_decoding_keeps_malformed_escapes_literal() {
        let cases = [
            ("a%2Fb", "a/b"),
            ("a+b", "a b"),
            ("100%", "100%"),
            ("%zz", "%zz"),
            ("%4", "%4"),
            ("%E2%9C%93", "\u{2713}"),
        ];
        for (input, expected) in cases {
            assert_eq!(pct_decode(input), expected, "input: {input:?}");
        }
    }

    #[test]
    fn auth_url_encodes_client_id_so_it_cannot_inject_parameters() {
        let url = build_auth_url("youtube", "id&scope=evil#frag", "s", "http://127.0.0.1:1/callback", None).unwrap();
        assert!(url.contains("client_id=id%26scope%3Devil%23frag&"), "{url}");
        assert_eq!(url.matches("scope=").count(), 1);
    }

    #[test]
    fn expiry_arithmetic_saturates_on_hostile_lifetimes() {
        assert_eq!(expiry_after(u64::MAX), u64::MAX);
    }
}
