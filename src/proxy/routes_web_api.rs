use crate::{
    config::{self, ConfigPatch},
    proxy::{
        auth::{
            clear_session_cookie_header, client_key, is_https_request, session_cookie_header,
            WebAuthState,
        },
        events::ServerSseEvent,
    },
    upstream, AppState,
};
use axum::{
    extract::{ConnectInfo, Extension, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use futures_util::stream::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, convert::Infallible, net::SocketAddr, sync::Arc, time::Duration};
use tokio_stream::{wrappers::BroadcastStream, StreamExt};

fn api_error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

async fn emit_accounts_update(state: &AppState) {
    let accounts = state.accounts.list_web().await;
    let config = state.config.load();
    state.events.emit(ServerSseEvent::Update(json!({
        "accounts": accounts,
        "strategy": state.accounts.strategy(),
        "upstream_transport": config.server.upstream_transport,
    })));
}

pub async fn auth_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let config = state.config.load();
    let source = WebAuthState::auth_source(&config);
    let auth_required = source != "none";
    let authenticated = state.auth.is_authenticated(&headers, &config);
    Json(json!({
        "authenticated": authenticated,
        "auth_required": auth_required,
        "auth_source": source,
        "version": env!("CARGO_PKG_VERSION"),
        "commit": env!("CODEX_PROXY_GIT_COMMIT"),
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct LoginPayload {
    pub password: Option<String>,
    pub api_key: Option<String>,
}

pub async fn auth_login(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Json(body): Json<LoginPayload>,
) -> Response {
    let ip = client_key(&headers, peer.map(|Extension(c)| c.0));
    if !state.auth.check_rate_limit(&ip) {
        return api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many failed login attempts; try again later",
        );
    }
    let config = state.config.load();
    let provided = body
        .password
        .as_deref()
        .or(body.api_key.as_deref())
        .unwrap_or("");
    if !WebAuthState::verify_login_password(&config, provided) {
        state.auth.record_failure(&ip);
        let _ = state
            .logs
            .send(format!("[AUTH] Failed web login from {ip}"));
        return api_error(StatusCode::UNAUTHORIZED, "invalid credentials");
    }
    state.auth.clear_failures(&ip);
    let token = state.auth.create_session();
    let cookie = session_cookie_header(&token, is_https_request(&headers));
    let _ = state
        .logs
        .send(format!("[AUTH] Web session started from {ip}"));
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(json!({ "status": "ok" })),
    )
        .into_response()
}

pub async fn auth_logout(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    state.auth.revoke_from_headers(&headers);
    let cookie = clear_session_cookie_header(is_https_request(&headers));
    let _ = state.logs.send("[AUTH] Web session logged out".to_owned());
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(json!({ "status": "ok" })),
    )
        .into_response()
}

pub async fn get_status(State(state): State<Arc<AppState>>) -> Response {
    let accounts = state.accounts.list_web().await;
    let models = state.accounts.cached_models_summary().await;
    let config = state.config.load();
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "commit": env!("CODEX_PROXY_GIT_COMMIT"),
        "accounts": accounts,
        "strategy": state.accounts.strategy(),
        "upstream_transport": config.server.upstream_transport,
        "models": models,
        "server_time": chrono::Utc::now().timestamp(),
    }))
    .into_response()
}

pub async fn list_accounts(State(state): State<Arc<AppState>>) -> Response {
    let accounts = state.accounts.list_web().await;
    Json(json!({ "accounts": accounts })).into_response()
}

pub async fn enable_account(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    if let Err(err) = state.accounts.set_enabled(&id, true).await {
        return api_error(StatusCode::NOT_FOUND, err.to_string());
    }
    let _ = state.logs.send(format!("[ACCOUNT] Enabled account {id}"));
    let _ = state.accounts.refresh(Some(&id)).await;
    emit_accounts_update(&state).await;
    Json(json!({ "status": "ok" })).into_response()
}

pub async fn disable_account(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    if let Err(err) = state.accounts.set_enabled(&id, false).await {
        return api_error(StatusCode::NOT_FOUND, err.to_string());
    }
    let _ = state.logs.send(format!("[ACCOUNT] Disabled account {id}"));
    emit_accounts_update(&state).await;
    Json(json!({ "status": "ok" })).into_response()
}

pub async fn refresh_account(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let result = state.accounts.refresh(Some(&id)).await;
    if let Some(view) = state.accounts.account_view(&id).await {
        let _ = state.logs.send(crate::console::quota_summary(&view));
    }
    emit_accounts_update(&state).await;
    match result {
        Ok(()) => Json(json!({ "status": "ok" })).into_response(),
        Err(err) => {
            let status = if err.to_string().contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_GATEWAY
            };
            api_error(status, err.to_string())
        }
    }
}

pub async fn refresh_all_accounts(State(state): State<Arc<AppState>>) -> Response {
    let result = state.accounts.refresh_all().await;
    for view in state.accounts.list().await {
        let _ = state.logs.send(crate::console::quota_summary(&view));
    }
    emit_accounts_update(&state).await;
    match result {
        Ok(()) => Json(json!({ "status": "ok" })).into_response(),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, err.to_string()),
    }
}

pub async fn reset_account(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    if let Err(err) = state.accounts.reset(Some(&id)).await {
        return api_error(StatusCode::BAD_REQUEST, err.to_string());
    }
    let _ = state
        .logs
        .send(format!("[ACCOUNT] Cleared cooldown for {id}"));
    emit_accounts_update(&state).await;
    Json(json!({ "status": "ok" })).into_response()
}

pub async fn reset_all_accounts(State(state): State<Arc<AppState>>) -> Response {
    if let Err(err) = state.accounts.reset(None).await {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    let _ = state
        .logs
        .send("[ACCOUNT] Cleared cooldowns for all accounts".to_owned());
    emit_accounts_update(&state).await;
    Json(json!({ "status": "ok" })).into_response()
}

pub async fn delete_account(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    if let Err(err) = state.accounts.remove(&id).await {
        return api_error(StatusCode::NOT_FOUND, err.to_string());
    }
    let _ = state.logs.send(format!("[ACCOUNT] Removed account {id}"));
    emit_accounts_update(&state).await;
    let models = state.accounts.cached_models_summary().await;
    state
        .events
        .emit(ServerSseEvent::Models(json!({ "models": models })));
    Json(json!({ "status": "ok" })).into_response()
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct OAuthStartPayload {
    pub try_local_listener: Option<bool>,
}

pub async fn oauth_start(
    State(state): State<Arc<AppState>>,
    body: Option<Json<OAuthStartPayload>>,
) -> Response {
    let config = state.config.load();
    let try_local = body.and_then(|b| b.0.try_local_listener).unwrap_or(true);
    let (session_id, auth_url, local_listener_active) = state
        .oauth
        .start(
            try_local,
            state.http_client.clone(),
            state.accounts.clone(),
            state.events.clone(),
            state.logs.clone(),
            config.server.log_redact_secrets,
        )
        .await;
    Json(json!({
        "session_id": session_id,
        "auth_url": auth_url,
        "redirect_uri": upstream::oauth_redirect_uri(),
        "local_listener_active": local_listener_active,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct OAuthCallbackPayload {
    pub session_id: Option<String>,
    pub callback_url: Option<String>,
    pub code: Option<String>,
    pub state: Option<String>,
}

fn parse_callback_params(
    payload: &OAuthCallbackPayload,
) -> Result<(String, Option<String>), String> {
    if let Some(raw_url) = payload
        .callback_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let parsed = if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
            url::Url::parse(raw_url).map_err(|_| "invalid callback URL".to_owned())?
        } else if raw_url.starts_with('/') || raw_url.starts_with('?') {
            let suffix = raw_url.strip_prefix('/').unwrap_or(raw_url);
            let full = if suffix.starts_with('?') {
                format!("http://127.0.0.1:1455/auth/callback{suffix}")
            } else {
                format!("http://127.0.0.1:1455/{suffix}")
            };
            url::Url::parse(&full).map_err(|_| "invalid callback query".to_owned())?
        } else {
            url::Url::parse(&format!("http://127.0.0.1:1455/auth/callback?{raw_url}"))
                .map_err(|_| "invalid callback parameters".to_owned())?
        };
        let query: HashMap<String, String> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if let Some(err) = query.get("error") {
            return Err(format!("authorization denied: {err}"));
        }
        let code = query
            .get("code")
            .cloned()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "callback URL does not contain an authorization code".to_owned())?;
        let state = query.get("state").cloned().filter(|s| !s.is_empty());
        return Ok((code, state));
    }
    let code = payload
        .code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "specify callback_url or code".to_owned())?;
    let state = payload
        .state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok((code, state))
}

pub async fn oauth_callback(
    State(state): State<Arc<AppState>>,
    Json(body): Json<OAuthCallbackPayload>,
) -> Response {
    let (code, callback_state) = match parse_callback_params(&body) {
        Ok(pair) => pair,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, err),
    };

    let (session_id, session) =
        if let Some(sid) = body.session_id.as_deref().filter(|s| !s.is_empty()) {
            let Some(sess) = state.oauth.take_pending(sid) else {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "OAuth session not found, expired, or already completed",
                );
            };
            if let Some(ref st) = callback_state {
                if st != &sess.state {
                    return api_error(StatusCode::BAD_REQUEST, "OAuth state mismatch");
                }
            }
            (sid.to_owned(), sess)
        } else if let Some(ref st) = callback_state {
            match state.oauth.take_pending_by_state(st) {
                Some(pair) => pair,
                None => {
                    return api_error(
                        StatusCode::BAD_REQUEST,
                        "matching pending OAuth session not found or expired",
                    )
                }
            }
        } else {
            return api_error(
                StatusCode::BAD_REQUEST,
                "missing session_id or OAuth state parameter",
            );
        };

    let redact = state.config.load().server.log_redact_secrets;
    let token_res =
        match upstream::exchange_code(&state.http_client, &code, &session.verifier, redact).await {
            Ok(v) => v,
            Err(err) => {
                state.oauth.mark_failed(&session_id, err.clone());
                return api_error(StatusCode::BAD_GATEWAY, err);
            }
        };

    let identity = match state.accounts.add_token_response(&token_res).await {
        Ok(id) => id,
        Err(err) => {
            state.oauth.mark_failed(&session_id, err.to_string());
            return api_error(StatusCode::BAD_REQUEST, err.to_string());
        }
    };
    let _ = state.accounts.refresh(Some(&identity.id)).await;
    let _ = state.accounts.models_for_account(&identity.id).await;
    state.oauth.mark_completed(&session_id, identity.clone());
    let _ = state.logs.send(format!(
        "[ACCOUNT] Added account {} via OAuth",
        identity.email
    ));
    emit_accounts_update(&state).await;
    let models = state.accounts.cached_models_summary().await;
    state
        .events
        .emit(ServerSseEvent::Models(json!({ "models": models })));
    Json(json!({ "status": "ok", "account": identity })).into_response()
}

pub async fn oauth_status(
    State(state): State<Arc<AppState>>,
    Path(session_id): Path<String>,
) -> Response {
    let Some(sess) = state.oauth.status(&session_id) else {
        return api_error(StatusCode::NOT_FOUND, "OAuth session not found or expired");
    };
    Json(json!({
        "status": sess.status,
        "error": sess.error,
        "account": sess.account,
        "local_listener_active": sess.local_listener_active,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct AddTokenPayload {
    pub refresh_token: String,
}

pub async fn add_account_token(
    State(state): State<Arc<AppState>>,
    Json(body): Json<AddTokenPayload>,
) -> Response {
    let refresh_token = body.refresh_token.trim();
    if refresh_token.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "refresh_token cannot be empty");
    }
    let redact = state.config.load().server.log_redact_secrets;
    let token_res = match upstream::refresh(&state.http_client, refresh_token, redact).await {
        Ok(v) => v,
        Err(err) => return api_error(StatusCode::BAD_GATEWAY, err),
    };
    let identity = match state.accounts.add_token_response(&token_res).await {
        Ok(id) => id,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, err.to_string()),
    };
    let _ = state.accounts.refresh(Some(&identity.id)).await;
    let _ = state.accounts.models_for_account(&identity.id).await;
    let _ = state.logs.send(format!(
        "[ACCOUNT] Added account {} via refresh token",
        identity.email
    ));
    emit_accounts_update(&state).await;
    let models = state.accounts.cached_models_summary().await;
    state
        .events
        .emit(ServerSseEvent::Models(json!({ "models": models })));
    Json(json!({ "status": "ok", "account": identity })).into_response()
}

pub async fn import_account_json(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Response {
    let identity = match state.accounts.add_token_response(&body).await {
        Ok(id) => id,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, err.to_string()),
    };
    let _ = state.accounts.refresh(Some(&identity.id)).await;
    let _ = state.accounts.models_for_account(&identity.id).await;
    let _ = state
        .logs
        .send(format!("[ACCOUNT] Imported account {}", identity.email));
    emit_accounts_update(&state).await;
    let models = state.accounts.cached_models_summary().await;
    state
        .events
        .emit(ServerSseEvent::Models(json!({ "models": models })));
    Json(json!({ "status": "ok", "account": identity })).into_response()
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ModelsQuery {
    pub refresh: Option<bool>,
}

pub async fn get_models_summary(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ModelsQuery>,
) -> Response {
    let models = if query.refresh.unwrap_or(false) {
        let refreshed = state.accounts.refresh_models_all().await;
        state
            .events
            .emit(ServerSseEvent::Models(json!({ "models": refreshed })));
        emit_accounts_update(&state).await;
        refreshed
    } else {
        let cached = state.accounts.cached_models_summary().await;
        if cached.is_empty() {
            let refreshed = state.accounts.refresh_models_all().await;
            state
                .events
                .emit(ServerSseEvent::Models(json!({ "models": refreshed })));
            refreshed
        } else {
            cached
        }
    };
    Json(json!({ "models": models })).into_response()
}

pub async fn get_config(State(state): State<Arc<AppState>>) -> Response {
    let config = state.config.load();
    Json(config.redacted_view()).into_response()
}

pub async fn update_config(
    State(state): State<Arc<AppState>>,
    Json(patch): Json<ConfigPatch>,
) -> Response {
    let current = state.config.load();
    let (next, restart_required) = match current.apply_patch(patch) {
        Ok(pair) => pair,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, err.to_string()),
    };
    if let Err(err) = config::save_atomic(&state.config_path, &next) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to persist configuration: {err}"),
        );
    }
    if let Err(err) = state.accounts.set_strategy(&next.rotation.strategy) {
        return api_error(StatusCode::BAD_REQUEST, err.to_string());
    }
    let refresh_changed = next.quota.refresh_interval_ms != current.quota.refresh_interval_ms;
    state.config.store(Arc::new(next.clone()));
    if refresh_changed {
        state.quota_notify.notify_one();
    }
    let _ = state.logs.send(format!(
        "[CONFIG] Updated configuration (strategy={}, transport={})",
        next.rotation.strategy, next.server.upstream_transport
    ));
    emit_accounts_update(&state).await;
    Json(json!({
        "status": "ok",
        "config": next.redacted_view(),
        "restart_required": restart_required,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct StrategyPayload {
    pub strategy: String,
}

pub async fn set_strategy(
    State(state): State<Arc<AppState>>,
    Json(body): Json<StrategyPayload>,
) -> Response {
    let current = state.config.load();
    let mut next = (**current).clone();
    next.rotation.strategy = body.strategy.trim().to_owned();
    if let Err(err) = next.validate() {
        return api_error(StatusCode::BAD_REQUEST, err.to_string());
    }
    if let Err(err) = config::save_atomic(&state.config_path, &next) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to persist strategy: {err}"),
        );
    }
    let _ = state.accounts.set_strategy(&next.rotation.strategy);
    state.config.store(Arc::new(next.clone()));
    let _ = state.logs.send(format!(
        "[CONFIG] Strategy switched to {}",
        next.rotation.strategy
    ));
    emit_accounts_update(&state).await;
    Json(json!({ "status": "ok", "strategy": next.rotation.strategy })).into_response()
}

pub async fn sse_handler(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let accounts = state.accounts.list_web().await;
    let models = state.accounts.cached_models_summary().await;
    let logs = state.events.recent_logs();
    let config = state.config.load();

    let init_payload = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "commit": env!("CODEX_PROXY_GIT_COMMIT"),
        "accounts": accounts,
        "strategy": state.accounts.strategy(),
        "upstream_transport": config.server.upstream_transport,
        "models": models,
        "logs": logs,
        "server_time": chrono::Utc::now().timestamp(),
    });
    let init_event = Event::default()
        .event("init")
        .data(serde_json::to_string(&init_payload).unwrap_or_default());

    let rx = state.events.subscribe();
    let stream = async_stream::stream! {
        yield Ok(init_event);

        let mut bstream = BroadcastStream::new(rx);
        while let Some(item) = bstream.next().await {
            if let Ok(event) = item {
                match event {
                    ServerSseEvent::Log(entry) => {
                        let data = serde_json::to_string(&entry).unwrap_or_default();
                        yield Ok(Event::default().event("log").data(data));
                    }
                    ServerSseEvent::Update(payload) => {
                        let data = serde_json::to_string(&payload).unwrap_or_default();
                        yield Ok(Event::default().event("update").data(data));
                    }
                    ServerSseEvent::Flash(payload) => {
                        let data = serde_json::to_string(&payload).unwrap_or_default();
                        yield Ok(Event::default().event("flash").data(data));
                    }
                    ServerSseEvent::Models(payload) => {
                        let data = serde_json::to_string(&payload).unwrap_or_default();
                        yield Ok(Event::default().event("models").data(data));
                    }
                }
            }
        }
    };

    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}
