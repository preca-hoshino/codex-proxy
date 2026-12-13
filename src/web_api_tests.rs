use crate::{
    account::AccountManager,
    config::AppConfig,
    proxy::{
        auth::{OAuthSessionStore, WebAuthState},
        events::EventBus,
        server,
    },
    AppState,
};
use arc_swap::ArcSwap;
use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::{broadcast, Notify};
use tower::ServiceExt;

fn test_state(
    dir: &tempfile::TempDir,
    api_key: Option<&str>,
    web_password: Option<&str>,
) -> Arc<AppState> {
    let mut config = AppConfig::default();
    config.server.accounts_file = dir.path().join("accounts.json");
    config.server.api_key = api_key.map(str::to_owned);
    config.server.web_password = web_password.map(str::to_owned);
    let config_path = dir.path().join("config.toml");
    crate::config::save_atomic(&config_path, &config).unwrap();

    let fast_client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(50))
        .build()
        .unwrap();
    let accounts = AccountManager::open(
        config.server.accounts_file.clone(),
        fast_client.clone(),
        config.rotation.strategy.clone(),
    )
    .unwrap();
    let (logs, _) = broadcast::channel(64);
    Arc::new(AppState {
        accounts,
        config: Arc::new(ArcSwap::from_pointee(config)),
        config_path,
        http_client: fast_client.clone(),
        upstream_http_client: fast_client,
        events: Arc::new(EventBus::new()),
        auth: Arc::new(WebAuthState::new()),
        oauth: Arc::new(OAuthSessionStore::new()),
        quota_notify: Arc::new(Notify::new()),
        test_upstream_url: None,
        logs,
    })
}

async fn json_body(res: axum::response::Response) -> Value {
    let bytes = to_bytes(res.into_body(), 2 * 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn web_auth_login_cookie_logout_and_rate_limit() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(&dir, Some("api-secret"), Some("web-secret"));
    let app = server::router(state.clone());

    // Unauthenticated API request is rejected.
    let res = app
        .clone()
        .oneshot(Request::get("/api/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // Public auth status reports web_password source.
    let res = app
        .clone()
        .oneshot(
            Request::get("/api/auth/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["authenticated"], false);
    assert_eq!(body["auth_required"], true);
    assert_eq!(body["auth_source"], "web_password");

    // Wrong password fails and triggers rate limiting after 10 attempts.
    for i in 0..11 {
        let res = app
            .clone()
            .oneshot(
                Request::post("/api/auth/login")
                    .header("content-type", "application/json")
                    .header("x-real-ip", "203.0.113.10")
                    .body(Body::from(r#"{"password":"wrong"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        if i < 10 {
            assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        } else {
            assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
        }
    }

    // Valid login from another IP issues HttpOnly cookie.
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/auth/login")
                .header("content-type", "application/json")
                .header("x-real-ip", "203.0.113.11")
                .body(Body::from(r#"{"password":"web-secret"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let set_cookie = res
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
    let cookie_pair = set_cookie.split(';').next().unwrap().to_owned();

    // Cookie grants access to /api/status.
    let res = app
        .clone()
        .oneshot(
            Request::get("/api/status")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Logout revokes session.
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/auth/logout")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .oneshot(
            Request::get("/api/status")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn account_lifecycle_redacts_tokens_and_persists_changes() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(&dir, Some("secret-key"), None);
    let app = server::router(state.clone());

    let res = app
        .clone()
        .oneshot(
            Request::post("/api/accounts/import")
                .header("authorization", "Bearer secret-key")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "tokens": {
                            "account_id": "acc-web-1",
                            "access_token": "super-secret-access",
                            "refresh_token": "super-secret-refresh"
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Status never exposes raw tokens.
    let res = app
        .clone()
        .oneshot(
            Request::get("/api/accounts")
                .header("authorization", "Bearer secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let text = String::from_utf8(
        to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(!text.contains("super-secret-access"));
    assert!(!text.contains("super-secret-refresh"));
    assert!(text.contains("acc-web-1"));
    assert!(text.contains(r#""enabled":true"#));

    // Disable -> Enable -> Delete
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/accounts/acc-web-1/disable")
                .header("authorization", "Bearer secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(state.accounts.list_web().await[0].status, "disabled");

    let res = app
        .clone()
        .oneshot(
            Request::post("/api/accounts/acc-web-1/enable")
                .header("authorization", "Bearer secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(state.accounts.list_web().await[0].status, "ready");

    let res = app
        .oneshot(
            Request::delete("/api/accounts/acc-web-1")
                .header("authorization", "Bearer secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(state.accounts.list_web().await.is_empty());
}

#[tokio::test]
async fn config_update_strategy_switch_and_oauth_state_validation() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(&dir, Some("secret-key"), None);
    let app = server::router(state.clone());

    // Redacted config never returns raw api_key.
    let res = app
        .clone()
        .oneshot(
            Request::get("/api/config")
                .header("authorization", "Bearer secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let cfg_text = String::from_utf8(
        to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(!cfg_text.contains("secret-key"));
    assert!(cfg_text.contains(r#""api_key_configured":true"#));

    // Strategy switch applies immediately and persists.
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/strategy")
                .header("authorization", "Bearer secret-key")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"strategy":"priority"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(state.accounts.strategy(), "priority");
    let reloaded = AppConfig::load(&state.config_path).unwrap();
    assert_eq!(reloaded.rotation.strategy, "priority");

    // Hot-reload config patch vs restart-required field.
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/config")
                .header("authorization", "Bearer secret-key")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"retry":{"max_attempts":7},"server":{"port":9999}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["restart_required"], json!(["server.port"]));
    assert_eq!(state.config.load().retry.max_attempts, 7);

    // OAuth start + mismatched state rejection.
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/oauth/start")
                .header("authorization", "Bearer secret-key")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"try_local_listener":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let started = json_body(res).await;
    let sid = started["session_id"].as_str().unwrap();

    let res = app
        .oneshot(
            Request::post("/api/oauth/callback")
                .header("authorization", "Bearer secret-key")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "session_id": sid,
                        "callback_url": "http://127.0.0.1:1455/auth/callback?code=abc&state=wrong-state"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn static_assets_and_api_404_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(&dir, None, None);
    let app = server::router(state);

    let res = app
        .clone()
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let html = String::from_utf8(
        to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(html.contains("Codex Proxy Console"));

    let res = app
        .clone()
        .oneshot(Request::get("/css/styles.css").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .oneshot(
            Request::get("/api/nonexistent")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn web_api_accepts_request_bodies_larger_than_2mib() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(&dir, Some("secret-key"), None);
    let app = server::router(state);
    let large_padding = "a".repeat(3 * 1024 * 1024);

    let res = app
        .oneshot(
            Request::post("/api/accounts/import")
                .header("authorization", "Bearer secret-key")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "tokens": {
                            "account_id": "acc-large-1",
                            "access_token": "large-access",
                            "refresh_token": "large-refresh"
                        },
                        "note": large_padding
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}
