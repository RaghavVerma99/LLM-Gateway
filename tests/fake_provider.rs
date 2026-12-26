use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use llm_gateway::app::build_router;
use llm_gateway::circuit::CircuitBreaker;
use llm_gateway::config::{AuthMode, Config, ProviderConfig};
use llm_gateway::fake::{router, FakeProviderState};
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

async fn start_fake() -> SocketAddr {
    let state = FakeProviderState::new();
    spawn(router(state)).await
}

async fn start_gateway(upstream_base_url: String) -> SocketAddr {
    let config = Config {
        listen_addr: "127.0.0.1:0".to_string(),
        providers: vec![ProviderConfig {
            name: "test".to_string(),
            base_url: upstream_base_url,
            api_key: "test-upstream-key".to_string(),
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(30),
        }],
        max_body_bytes: 10 * 1024 * 1024,
        auth_mode: AuthMode::Disabled,
        default_max_tokens: 1024,
        max_tokens_cap: 8192,
        max_n: 10,
        max_messages: 256,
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
        database_url: None,
        redis_url: None,
    };
    let mut providers = Vec::new();
    for p in &config.providers {
        let client = reqwest::Client::builder()
            .connect_timeout(p.connect_timeout)
            .read_timeout(p.read_timeout)
            .build()
            .unwrap();
        providers.push(ProviderRuntime {
            config: p.clone(),
            client,
        });
    }
    let state = AppState {
        config: Arc::new(config),
        providers: Arc::new(providers),
        metrics: Metrics::new(),
        circuit: CircuitBreaker::disabled(),
        stores: None,
        active_reservations: Arc::new(tokio::sync::Mutex::new(std::collections::HashSet::new())),
    };
    spawn(build_router(state)).await
}

#[tokio::test]
async fn fake_provider_ok_stream_proxies_through_gateway() {
    let fake = start_fake().await;
    let gateway = start_gateway(format!("http://{fake}")).await;

    // Ensure clean state.
    let resp = reqwest::Client::new()
        .post(format!("http://{fake}/__admin/reset"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({
            "model": "fake-model",
            "messages": [{ "role": "user", "content": "Hello" }],
            "stream": true
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    let body = response.text().await.unwrap();
    assert!(body.contains("Hello from the fake provider"));
    assert!(body.contains("\"usage\""));
    assert!(body.contains("[DONE]"));
}

#[tokio::test]
async fn fake_provider_error_is_propagated_as_upstream_failure() {
    let fake = start_fake().await;
    let gateway = start_gateway(format!("http://{fake}")).await;

    let admin = reqwest::Client::new()
        .post(format!("http://{fake}/__admin/failure"))
        .json(&json!({ "mode": "error" }))
        .send()
        .await
        .unwrap();
    assert_eq!(admin.status(), 200);

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({
            "model": "fake-model",
            "messages": [{ "role": "user", "content": "Hello" }],
            "stream": false
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 500);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["error"]["code"], "fake_provider_error");
}

#[tokio::test]
async fn fake_provider_midstream_stops_stream_without_usage() {
    let fake = start_fake().await;
    let gateway = start_gateway(format!("http://{fake}")).await;

    let admin = reqwest::Client::new()
        .post(format!("http://{fake}/__admin/failure"))
        .json(&json!({ "mode": "midstream" }))
        .send()
        .await
        .unwrap();
    assert_eq!(admin.status(), 200);

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({
            "model": "fake-model",
            "messages": [{ "role": "user", "content": "Hello" }],
            "stream": true
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    let body = response.text().await.unwrap();
    assert!(body.contains("partial"));
    assert!(!body.contains("\"usage\""));
}
