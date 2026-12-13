use super::{
    auth::{require_web_auth, security_headers},
    routes_openai::{chat, health, models, responses},
    routes_web_api::{
        add_account_token, auth_login, auth_logout, auth_status, delete_account, disable_account,
        enable_account, get_config, get_models_summary, get_status, import_account_json,
        list_accounts, oauth_callback, oauth_start, oauth_status, refresh_account,
        refresh_all_accounts, reset_account, reset_all_accounts, set_strategy, sse_handler,
        update_config,
    },
    web_assets::static_handler,
};
use crate::{logger, AppState};
use axum::{
    body::{to_bytes, Body, Bytes},
    extract::{Request, State},
    http::header,
    middleware::{self, Next},
    response::Response,
    routing::{delete, get, post},
    Router,
};
use futures_util::StreamExt;
use std::sync::Arc;

const MAX_LOGGED_BODY_BYTES: usize = 8 * 1024 * 1024;

pub fn router(state: Arc<AppState>) -> Router {
    let config = state.config.load();

    let openai_routes = Router::new()
        .route("/healthz", get(health))
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(chat))
        .route("/v1/responses", post(responses))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            log_downstream_traffic,
        ));

    let mut app = Router::new().merge(openai_routes);

    if config.server.enable_web {
        let protected_api = Router::new()
            .route("/api/auth/logout", post(auth_logout))
            .route("/api/status", get(get_status))
            .route("/api/sse", get(sse_handler))
            .route("/api/models", get(get_models_summary))
            .route("/api/accounts", get(list_accounts))
            .route("/api/accounts/refresh-all", post(refresh_all_accounts))
            .route("/api/accounts/reset-all", post(reset_all_accounts))
            .route("/api/accounts/token", post(add_account_token))
            .route("/api/accounts/import", post(import_account_json))
            .route("/api/accounts/{id}", delete(delete_account))
            .route("/api/accounts/{id}/enable", post(enable_account))
            .route("/api/accounts/{id}/disable", post(disable_account))
            .route("/api/accounts/{id}/refresh", post(refresh_account))
            .route("/api/accounts/{id}/reset", post(reset_account))
            .route("/api/oauth/start", post(oauth_start))
            .route("/api/oauth/callback", post(oauth_callback))
            .route("/api/oauth/status/{session_id}", get(oauth_status))
            .route("/api/config", get(get_config).post(update_config))
            .route("/api/strategy", post(set_strategy))
            .layer(middleware::from_fn_with_state(
                state.clone(),
                require_web_auth,
            ));

        let web_routes = Router::new()
            .route("/api/auth/status", get(auth_status))
            .route("/api/auth/login", post(auth_login))
            .merge(protected_api)
            .fallback(static_handler)
            .layer(middleware::from_fn(security_headers));

        app = app.merge(web_routes);
    }

    app.layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(state)
}

async fn log_downstream_traffic(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    if !logger::wire_debug_enabled() {
        return next.run(request).await;
    }
    let id = logger::next_request_id();
    let config = state.config.load();
    let redact = config.server.log_redact_secrets;
    let (parts, body) = request.into_parts();
    let bytes = match to_bytes(body, usize::MAX).await {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::debug!(
                target: "wire",
                id = id,
                "DOWNSTREAM -> {} {} headers={} body=<read failed: {err}>",
                parts.method,
                parts.uri,
                logger::format_axum_headers(&parts.headers, redact),
            );
            return axum::http::StatusCode::BAD_REQUEST.into_response_with_empty();
        }
    };
    let mut request = Request::from_parts(parts, Body::from(bytes.clone()));
    request.extensions_mut().insert(logger::WireRequestId(id));
    if crate::logger::wire_debug_enabled() {
        let header_str = crate::logger::format_axum_headers(request.headers(), redact);
        tracing::debug!(
            target: "wire",
            id = id,
            "DOWNSTREAM -> {} {} headers={} body={}",
            request.method(),
            request.uri(),
            header_str,
            format_logged_body(&bytes, false, redact)
        );
    }
    let response = next.run(request).await;
    let (parts, body) = response.into_parts();
    let is_sse = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"));
    if is_sse {
        let header_str = logger::format_axum_headers(&parts.headers, redact);
        tracing::debug!(
            target: "wire",
            id = id,
            "DOWNSTREAM <- HTTP {} headers={} stream=start",
            parts.status,
            header_str
        );
        let stream = async_stream::stream! {
            let mut inner = body.into_data_stream();
            while let Some(item) = inner.next().await {
                match item {
                    Ok(chunk) => {
                        tracing::debug!(
                            target: "wire",
                            id = id,
                            "DOWNSTREAM <- CHUNK {}",
                            format_body(&chunk)
                        );
                        yield Ok::<Bytes, axum::Error>(chunk);
                    }
                    Err(err) => {
                        tracing::debug!(
                            target: "wire",
                            id = id,
                            "DOWNSTREAM <- STREAM_ERROR {err}"
                        );
                        yield Err(err);
                        break;
                    }
                }
            }
            tracing::debug!(target: "wire", id = id, "DOWNSTREAM <- stream=end");
        };
        Response::from_parts(parts, Body::from_stream(stream))
    } else {
        let collected = match to_bytes(body, usize::MAX).await {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::debug!(
                    target: "wire",
                    id = id,
                    "DOWNSTREAM <- HTTP {} headers={} body=<read failed: {err}>",
                    parts.status,
                    logger::format_axum_headers(&parts.headers, redact)
                );
                return Response::from_parts(parts, Body::empty());
            }
        };
        let is_json = parts
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("json"));
        let body_text = format_logged_body(&collected, is_json, redact);
        tracing::debug!(
            target: "wire",
            id = id,
            "DOWNSTREAM <- HTTP {} headers={} body={}",
            parts.status,
            logger::format_axum_headers(&parts.headers, redact),
            body_text
        );
        Response::from_parts(parts, Body::from(collected))
    }
}

trait EmptyStatusExt {
    fn into_response_with_empty(self) -> Response;
}
impl EmptyStatusExt for axum::http::StatusCode {
    fn into_response_with_empty(self) -> Response {
        axum::response::IntoResponse::into_response(self)
    }
}

fn format_logged_body(bytes: &[u8], redact_json: bool, redact_secrets: bool) -> String {
    if bytes.len() > MAX_LOGGED_BODY_BYTES {
        return format!(
            "<{} bytes, exceeds wire log limit of {} bytes>",
            bytes.len(),
            MAX_LOGGED_BODY_BYTES
        );
    }
    let text = format_body(bytes);
    if redact_json {
        logger::redact_json_str(&text, redact_secrets)
    } else {
        text
    }
}

fn format_body(bytes: &[u8]) -> String {
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .unwrap_or_else(|_| format!("<binary {} bytes>", bytes.len()))
}
