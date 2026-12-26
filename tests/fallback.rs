use std::net::SocketAddr;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;

use llm_gateway::app::build_router;
use llm_gateway::circuit::CircuitBreaker;
use llm_gateway::config::{AuthMode, Config, ProviderConfig};
use llm_gateway::metrics::Metrics;
use llm_gateway::state::{AppState, ProviderRuntime};

async fn spawn(app: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

fn provider(name: &str, base_url: String) -> ProviderConfig {
    ProviderConfig {
        name: name.to_string(),
        base_url,
        api_key: "test-upstream-key".to_string(),
        connect_timeout: Duration::from_secs(1),
        read_timeout: Duration::from_secs(5),
    }
}

async fn start_gateway(providers: Vec<ProviderConfig>) -> SocketAddr {
    let config = Config {
        listen_addr: "127.0.0.1:0".to_string(),
        providers,
        max_body_bytes: 10 * 1024 * 1024,
        auth_mode: AuthMode::Disabled,
        cache_enabled: false,
        cache_ttl: std::time::Duration::from_secs(300),
        retry_max_attempts: 2,
        circuit_breaker_failure_threshold: 0,
        circuit_breaker_cooldown: std::time::Duration::from_secs(0),
        stale_reservation_reaper_interval: std::time::Duration::from_secs(0),
        stale_reservation_max_age: std::time::Duration::from_secs(300),
        admin_token: None,
        allow_insecure_admin: true,
        demo_enabled: true,
        default_max_tokens: 256,
        max_tokens_cap: 8192,
        max_n: 10,
        max_messages: 256,
        database_url: None,
        redis_url: None,
    };
    let mut runtimes = Vec::new();
    for p in &config.providers {
        let client = reqwest::Client::builder()
            .connect_timeout(p.connect_timeout)
            .read_timeout(p.read_timeout)
            .build()
            .unwrap();
        runtimes.push(ProviderRuntime {
            config: p.clone(),
            client,
        });
    }
    let state = AppState {
        config: Arc::new(config),
        providers: Arc::new(runtimes),
        metrics: Metrics::new(),
        circuit: CircuitBreaker::disabled(),
        stores: None,
        active_reservations: Arc::new(tokio::sync::Mutex::new(std::collections::HashSet::new())),
    };
    spawn(build_router(state)).await
}

async fn ok_handler() -> Response {
    Json(json!({
        "id": "chatcmpl-ok",
        "object": "chat.completion",
        "choices": [{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],
        "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}
    }))
    .into_response()
}

#[tokio::test]
async fn falls_back_to_second_provider_on_500_before_body() {
    let primary_hits = Arc::new(AtomicUsize::new(0));
    let fallback_hits = Arc::new(AtomicUsize::new(0));

    let primary_hits_clone = primary_hits.clone();
    let primary = spawn(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let primary_hits_clone = primary_hits_clone.clone();
            async move {
                primary_hits_clone.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error":"boom"})),
                )
                    .into_response()
            }
        }),
    ))
    .await;

    let fallback_hits_clone = fallback_hits.clone();
    let fallback = spawn(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let fallback_hits_clone = fallback_hits_clone.clone();
            async move {
                fallback_hits_clone.fetch_add(1, Ordering::SeqCst);
                ok_handler().await
            }
        }),
    ))
    .await;

    let gateway = start_gateway(vec![
        provider("primary", format!("http://{primary}")),
        provider("fallback", format!("http://{fallback}")),
    ])
    .await;

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({
            "model": "fake-model",
            "messages": [{"role":"user","content":"Hello"}],
            "stream": false
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "ok");
    assert!(primary_hits.load(Ordering::SeqCst) >= 1);
    assert_eq!(fallback_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn falls_back_on_transport_error_before_body() {
    let fallback_hits = Arc::new(AtomicUsize::new(0));
    let fallback_hits_clone = fallback_hits.clone();
    let fallback = spawn(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let fallback_hits_clone = fallback_hits_clone.clone();
            async move {
                fallback_hits_clone.fetch_add(1, Ordering::SeqCst);
                ok_handler().await
            }
        }),
    ))
    .await;

    // unused port to force connect error
    let dead = "http://127.0.0.1:9".to_string();

    let gateway = start_gateway(vec![
        provider("primary", dead),
        provider("fallback", format!("http://{fallback}")),
    ])
    .await;

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({
            "model": "fake-model",
            "messages": [{"role":"user","content":"Hello"}],
            "stream": false
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    assert_eq!(fallback_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn does_not_fallback_on_non_retryable_client_error() {
    let primary_hits = Arc::new(AtomicUsize::new(0));
    let fallback_hits = Arc::new(AtomicUsize::new(0));

    let primary_hits_clone = primary_hits.clone();
    let primary = spawn(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let primary_hits_clone = primary_hits_clone.clone();
            async move {
                primary_hits_clone.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error":{"message":"bad"}})),
                )
                    .into_response()
            }
        }),
    ))
    .await;

    let fallback_hits_clone = fallback_hits.clone();
    let fallback = spawn(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let fallback_hits_clone = fallback_hits_clone.clone();
            async move {
                fallback_hits_clone.fetch_add(1, Ordering::SeqCst);
                ok_handler().await
            }
        }),
    ))
    .await;

    let gateway = start_gateway(vec![
        provider("primary", format!("http://{primary}")),
        provider("fallback", format!("http://{fallback}")),
    ])
    .await;

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({
            "model": "fake-model",
            "messages": [{"role":"user","content":"Hello"}],
            "stream": false
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 400);
    assert_eq!(primary_hits.load(Ordering::SeqCst), 1);
    assert_eq!(fallback_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn circuit_breaker_opens_and_skips_failing_primary() {
    let primary_hits = Arc::new(AtomicUsize::new(0));
    let fallback_hits = Arc::new(AtomicUsize::new(0));

    let primary_hits_clone = primary_hits.clone();
    let primary = spawn(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let primary_hits_clone = primary_hits_clone.clone();
            async move {
                primary_hits_clone.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error":"boom"})),
                )
                    .into_response()
            }
        }),
    ))
    .await;

    let fallback_hits_clone = fallback_hits.clone();
    let fallback = spawn(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let fallback_hits_clone = fallback_hits_clone.clone();
            async move {
                fallback_hits_clone.fetch_add(1, Ordering::SeqCst);
                ok_handler().await
            }
        }),
    ))
    .await;

    let config = Config {
        listen_addr: "127.0.0.1:0".to_string(),
        providers: vec![
            provider("primary", format!("http://{primary}")),
            provider("fallback", format!("http://{fallback}")),
        ],
        max_body_bytes: 10 * 1024 * 1024,
        auth_mode: AuthMode::Disabled,
        default_max_tokens: 256,
        max_tokens_cap: 8192,
        max_n: 10,
        max_messages: 256,
        cache_enabled: false,
        cache_ttl: std::time::Duration::from_secs(300),
        retry_max_attempts: 1,
        circuit_breaker_failure_threshold: 1,
        circuit_breaker_cooldown: std::time::Duration::from_secs(60),
        stale_reservation_reaper_interval: std::time::Duration::from_secs(0),
        stale_reservation_max_age: std::time::Duration::from_secs(300),
        admin_token: None,
        allow_insecure_admin: true,
        demo_enabled: true,
        database_url: None,
        redis_url: None,
    };
    let mut runtimes = Vec::new();
    for p in &config.providers {
        let client = reqwest::Client::builder()
            .connect_timeout(p.connect_timeout)
            .read_timeout(p.read_timeout)
            .build()
            .unwrap();
        runtimes.push(ProviderRuntime {
            config: p.clone(),
            client,
        });
    }
    let state = AppState {
        config: Arc::new(config),
        providers: Arc::new(runtimes),
        metrics: Metrics::new(),
        circuit: CircuitBreaker::new(1, std::time::Duration::from_secs(60)),
        stores: None,
        active_reservations: Arc::new(tokio::sync::Mutex::new(std::collections::HashSet::new())),
    };
    let gateway = spawn(build_router(state)).await;

    // First request: primary fails (and opens circuit), fallback succeeds.
    let r1 = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({"model":"fake-model","messages":[{"role":"user","content":"Hello"}],"stream":false}))
        .send().await.unwrap();
    assert_eq!(r1.status(), 200);

    let primary_after_first = primary_hits.load(Ordering::SeqCst);
    assert!(primary_after_first >= 1);

    // Second request: circuit should be open for primary, so primary should not be hit again.
    let r2 = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({"model":"fake-model","messages":[{"role":"user","content":"Hello again"}],"stream":false}))
        .send().await.unwrap();
    assert_eq!(r2.status(), 200);

    assert_eq!(primary_hits.load(Ordering::SeqCst), primary_after_first);
    assert_eq!(fallback_hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn client_error_does_not_open_circuit() {
    let primary_hits = Arc::new(AtomicUsize::new(0));
    let fallback_hits = Arc::new(AtomicUsize::new(0));

    let primary_hits_clone = primary_hits.clone();
    let primary = spawn(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let primary_hits_clone = primary_hits_clone.clone();
            async move {
                primary_hits_clone.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error":{"message":"bad request"}})),
                )
                    .into_response()
            }
        }),
    ))
    .await;

    let fallback_hits_clone = fallback_hits.clone();
    let fallback = spawn(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let fallback_hits_clone = fallback_hits_clone.clone();
            async move {
                fallback_hits_clone.fetch_add(1, Ordering::SeqCst);
                ok_handler().await
            }
        }),
    ))
    .await;

    let config = Config {
        listen_addr: "127.0.0.1:0".to_string(),
        providers: vec![
            provider("primary", format!("http://{primary}")),
            provider("fallback", format!("http://{fallback}")),
        ],
        max_body_bytes: 10 * 1024 * 1024,
        auth_mode: AuthMode::Disabled,
        default_max_tokens: 256,
        max_tokens_cap: 8192,
        max_n: 10,
        max_messages: 256,
        cache_enabled: false,
        cache_ttl: std::time::Duration::from_secs(300),
        retry_max_attempts: 1,
        circuit_breaker_failure_threshold: 1,
        circuit_breaker_cooldown: std::time::Duration::from_secs(60),
        stale_reservation_reaper_interval: std::time::Duration::from_secs(0),
        stale_reservation_max_age: std::time::Duration::from_secs(300),
        admin_token: None,
        allow_insecure_admin: true,
        demo_enabled: true,
        database_url: None,
        redis_url: None,
    };
    let mut runtimes = Vec::new();
    for p in &config.providers {
        let client = reqwest::Client::builder()
            .connect_timeout(p.connect_timeout)
            .read_timeout(p.read_timeout)
            .build()
            .unwrap();
        runtimes.push(ProviderRuntime {
            config: p.clone(),
            client,
        });
    }
    let state = AppState {
        config: Arc::new(config),
        providers: Arc::new(runtimes),
        metrics: Metrics::new(),
        circuit: CircuitBreaker::new(1, std::time::Duration::from_secs(60)),
        stores: None,
        active_reservations: Arc::new(tokio::sync::Mutex::new(std::collections::HashSet::new())),
    };
    let gateway = spawn(build_router(state)).await;

    for _ in 0..2 {
        let r = reqwest::Client::new()
            .post(format!("http://{gateway}/v1/chat/completions"))
            .json(&json!({"model":"fake-model","messages":[{"role":"user","content":"Hello"}],"stream":false}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 400);
    }

    // Both requests should hit primary; client errors must not open circuit or trigger fallback.
    assert_eq!(primary_hits.load(Ordering::SeqCst), 2);
    assert_eq!(fallback_hits.load(Ordering::SeqCst), 0);
}
