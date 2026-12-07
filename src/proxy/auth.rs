use crate::{
    account::{AccountIdentity, AccountManager},
    config::AppConfig,
    proxy::events::{EventBus, ServerSseEvent},
    upstream, AppState,
};
use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderMap, Request, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::{rngs::OsRng, RngCore};
use serde_json::json;
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::broadcast,
};

pub const SESSION_COOKIE_NAME: &str = "codex_proxy_session";
const SESSION_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const RATE_LIMIT_MAX_ATTEMPTS: u32 = 10;
const OAUTH_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub struct WebAuthState {
    sessions: RwLock<HashMap<String, Instant>>,
    attempts: Mutex<HashMap<String, (u32, Instant)>>,
}

impl WebAuthState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn auth_source(config: &AppConfig) -> &'static str {
        if config
            .server
            .web_password
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        {
            "web_password"
        } else if config
            .server
            .api_key
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        {
            "api_key"
        } else {
            "none"
        }
    }

    pub fn verify_secret(expected: &str, provided: &str) -> bool {
        expected.as_bytes().ct_eq(provided.as_bytes()).into()
    }

    pub fn verify_login_password(config: &AppConfig, provided: &str) -> bool {
        match config.effective_web_password() {
            Some(expected) => Self::verify_secret(expected, provided),
            None => true,
        }
    }

    pub fn create_session(&self) -> String {
        let mut bytes = [0_u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let token = URL_SAFE_NO_PAD.encode(bytes);
        let now = Instant::now();
        let mut sessions = self.sessions.write().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, exp| *exp > now);
        sessions.insert(token.clone(), now + SESSION_TTL);
        token
    }

    pub fn revoke_from_headers(&self, headers: &HeaderMap) {
        if let Some(token) = extract_cookie(headers, SESSION_COOKIE_NAME) {
            let mut sessions = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            sessions.remove(&token);
        }
    }

    pub fn is_authenticated(&self, headers: &HeaderMap, config: &AppConfig) -> bool {
        if config.effective_web_password().is_none() {
            return true;
        }
        if let Some(bearer) = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
        {
            if config
                .server
                .api_key
                .as_deref()
                .filter(|s| !s.is_empty())
                .is_some_and(|k| Self::verify_secret(k, bearer))
            {
                return true;
            }
            if config
                .server
                .web_password
                .as_deref()
                .filter(|s| !s.is_empty())
                .is_some_and(|p| Self::verify_secret(p, bearer))
            {
                return true;
            }
        }
        let Some(token) = extract_cookie(headers, SESSION_COOKIE_NAME) else {
            return false;
        };
        let now = Instant::now();
        let mut sessions = self.sessions.write().unwrap_or_else(|e| e.into_inner());
        match sessions.get_mut(&token) {
            Some(exp) if *exp > now => {
                *exp = now + SESSION_TTL;
                true
            }
            Some(_) => {
                sessions.remove(&token);
                false
            }
            None => false,
        }
    }

    pub fn check_rate_limit(&self, client_key: &str) -> bool {
        let now = Instant::now();
        let mut attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        attempts.retain(|_, (_, reset_at)| *reset_at > now);
        attempts
            .get(client_key)
            .is_none_or(|(count, _)| *count < RATE_LIMIT_MAX_ATTEMPTS)
    }

    pub fn record_failure(&self, client_key: &str) {
        let now = Instant::now();
        let mut attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        match attempts.get_mut(client_key) {
            Some((count, reset_at)) if *reset_at > now => {
                *count = count.saturating_add(1);
            }
            _ => {
                attempts.insert(client_key.to_owned(), (1, now + RATE_LIMIT_WINDOW));
            }
        }
    }

    pub fn clear_failures(&self, client_key: &str) {
        let mut attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        attempts.remove(client_key);
    }
}

pub fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    for value in headers.get_all(header::COOKIE) {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            let trimmed = part.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                if k.trim() == name && !v.trim().is_empty() {
                    return Some(v.trim().to_owned());
                }
            }
        }
    }
    None
}

pub fn client_key(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    if let Some(ip) = headers
        .get("x-real-ip")
        .or_else(|| headers.get("x-forwarded-for"))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ip.to_owned();
    }
    peer.map(|addr| addr.ip().to_string())
        .unwrap_or_else(|| "unknown".into())
}

pub fn is_https_request(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

pub fn session_cookie_header(token: &str, secure: bool) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}{secure_attr}",
        SESSION_TTL.as_secs()
    )
}

pub fn clear_session_cookie_header(secure: bool) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0{secure_attr}")
}

pub async fn require_web_auth(
    State(state): State<Arc<AppState>>,
    request: Request<Body>,
    next: Next,
) -> Response {
    let config = state.config.load();
    if state.auth.is_authenticated(request.headers(), &config) {
        return next.run(request).await;
    }
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "authentication required" })),
    )
        .into_response()
}

pub async fn security_headers(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        header::HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::HeaderName::from_static("x-frame-options"),
        header::HeaderValue::from_static("DENY"),
    );
    headers.insert(
        header::HeaderName::from_static("referrer-policy"),
        header::HeaderValue::from_static("no-referrer"),
    );
    response
}

#[derive(Clone)]
pub struct OAuthSession {
    pub state: String,
    pub verifier: String,
    pub auth_url: String,
    pub status: String,
    pub error: Option<String>,
    pub account: Option<AccountIdentity>,
    pub created_at: Instant,
    pub local_listener_active: bool,
}

#[derive(Default)]
pub struct OAuthSessionStore {
    sessions: Mutex<HashMap<String, OAuthSession>>,
}

impl OAuthSessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn start(
        self: &Arc<Self>,
        try_local_listener: bool,
        client: reqwest::Client,
        accounts: Arc<AccountManager>,
        events: Arc<EventBus>,
        logs: broadcast::Sender<String>,
        redact_secrets: bool,
    ) -> (String, String, bool) {
        let (auth_url, state, verifier) = upstream::auth_url();
        let session_id = uuid::Uuid::new_v4().to_string();

        let listener = if try_local_listener {
            tokio::net::TcpListener::bind("127.0.0.1:1455").await.ok()
        } else {
            None
        };
        let local_listener_active = listener.is_some();

        {
            let now = Instant::now();
            let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            map.retain(|_, s| now.duration_since(s.created_at) < OAUTH_TTL);
            map.insert(
                session_id.clone(),
                OAuthSession {
                    state: state.clone(),
                    verifier: verifier.clone(),
                    auth_url: auth_url.clone(),
                    status: "pending".into(),
                    error: None,
                    account: None,
                    created_at: now,
                    local_listener_active,
                },
            );
        }

        if let Some(listener) = listener {
            let store = self.clone();
            let sid = session_id.clone();
            let expected_state = state.clone();
            tokio::spawn(async move {
                let outcome = async {
                    let (mut stream, _) =
                        tokio::time::timeout(Duration::from_secs(300), listener.accept())
                            .await
                            .map_err(|_| "OAuth local callback timed out".to_owned())?
                            .map_err(|e| format!("OAuth callback accept error: {e}"))?;
                    let mut buf = vec![0; 8192];
                    let n = tokio::time::timeout(Duration::from_secs(15), stream.read(&mut buf))
                        .await
                        .map_err(|_| "OAuth callback read timed out".to_owned())?
                        .map_err(|e| format!("OAuth callback read error: {e}"))?;
                    let req = std::str::from_utf8(&buf[..n])
                        .map_err(|_| "invalid UTF-8 in OAuth callback".to_owned())?;
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .ok_or_else(|| "invalid OAuth callback request".to_owned())?;
                    let parsed = url::Url::parse(&format!("http://127.0.0.1:1455{path}"))
                        .map_err(|e| format!("invalid OAuth callback URL: {e}"))?;
                    if parsed.path() != "/auth/callback" {
                        return Err("unexpected OAuth callback path".to_owned());
                    }
                    let query: HashMap<String, String> = parsed
                        .query_pairs()
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect();
                    if query.get("state") != Some(&expected_state) {
                        return Err("OAuth state mismatch".to_owned());
                    }
                    let code = query
                        .get("code")
                        .cloned()
                        .ok_or_else(|| "authorization returned no code".to_owned())?;
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n<h1>Authorization Successful</h1><p>You can close this window and return to Codex Proxy.</p>")
                        .await;
                    Ok::<String, String>(code)
                }
                .await;

                let code = match outcome {
                    Ok(code) => code,
                    Err(err) => {
                        store.mark_failed(&sid, err);
                        return;
                    }
                };

                // Atomically consume pending session so manual paste cannot double-submit.
                let Some(session) = store.take_pending(&sid) else {
                    return;
                };
                match upstream::exchange_code(&client, &code, &session.verifier, redact_secrets)
                    .await
                {
                    Ok(token_res) => match accounts.add_token_response(&token_res).await {
                        Ok(identity) => {
                            let _ = accounts.refresh(Some(&identity.id)).await;
                            let _ = accounts.models_for_account(&identity.id).await;
                            let _ = logs.send(format!(
                                "[ACCOUNT] Added account {} via local OAuth callback",
                                identity.email
                            ));
                            let list = accounts.list_web().await;
                            events.emit(ServerSseEvent::Update(json!({
                                "accounts": list,
                                "strategy": accounts.strategy(),
                            })));
                            store.mark_completed(&sid, identity);
                        }
                        Err(e) => store.mark_failed(&sid, e.to_string()),
                    },
                    Err(e) => store.mark_failed(&sid, e),
                }
            });
        }

        (session_id, auth_url, local_listener_active)
    }

    pub fn take_pending(&self, session_id: &str) -> Option<OAuthSession> {
        let now = Instant::now();
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, s| now.duration_since(s.created_at) < OAUTH_TTL);
        let session = map.get(session_id)?.clone();
        if session.status != "pending" {
            return None;
        }
        map.remove(session_id);
        Some(session)
    }

    pub fn take_pending_by_state(&self, state: &str) -> Option<(String, OAuthSession)> {
        let now = Instant::now();
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, s| now.duration_since(s.created_at) < OAUTH_TTL);
        let key = map
            .iter()
            .find(|(_, s)| s.status == "pending" && s.state == state)
            .map(|(k, _)| k.clone())?;
        let session = map.remove(&key)?;
        Some((key, session))
    }

    pub fn mark_completed(&self, session_id: &str, account: AccountIdentity) {
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(
            session_id.to_owned(),
            OAuthSession {
                state: String::new(),
                verifier: String::new(),
                auth_url: String::new(),
                status: "completed".into(),
                error: None,
                account: Some(account),
                created_at: Instant::now(),
                local_listener_active: false,
            },
        );
    }

    pub fn mark_failed(&self, session_id: &str, error: String) {
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(
            session_id.to_owned(),
            OAuthSession {
                state: String::new(),
                verifier: String::new(),
                auth_url: String::new(),
                status: "failed".into(),
                error: Some(error),
                account: None,
                created_at: Instant::now(),
                local_listener_active: false,
            },
        );
    }

    pub fn status(&self, session_id: &str) -> Option<OAuthSession> {
        let now = Instant::now();
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, s| now.duration_since(s.created_at) < OAUTH_TTL);
        map.get(session_id).cloned()
    }
}
