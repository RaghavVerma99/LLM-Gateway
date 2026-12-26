use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{
    extract::State,
    http::header,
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

#[derive(Clone)]
struct FakeState {
    last_payload: Arc<Mutex<Option<Value>>>,
}

async fn fake_chat(State(state): State<FakeState>, Json(payload): Json<Value>) -> Response {
    *state.last_payload.lock().unwrap() = Some(payload.clone());

    let stream = payload
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if stream {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n"
        );
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            body.to_string(),
        )
            .into_response()
    } else {
        Json(json!({
            "id": "chatcmpl-test",
            "object": "chat.completion",
            "created": 0,
            "model": "fake-model",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "Hi"},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}
        }))
        .into_response()
    }
}

async fn spawn(app: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

fn test_config(upstream_base_url: String) -> Config {
    Config {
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
    }
}

async fn start_gateway(upstream_base_url: String) -> SocketAddr {
    let config = Arc::new(test_config(upstream_base_url));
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
        config,
        providers: Arc::new(providers),
        metrics: Metrics::new(),
        circuit: CircuitBreaker::disabled(),
        stores: None,
        active_reservations: Arc::new(tokio::sync::Mutex::new(std::collections::HashSet::new())),
    };

    spawn(build_router(state)).await
}

#[tokio::test]
async fn proxies_non_streaming_completion_and_preserves_usage() {
    let last_payload = Arc::new(Mutex::new(None));
    let fake = spawn(
        Router::new()
            .route("/v1/chat/completions", post(fake_chat))
            .with_state(FakeState {
                last_payload: last_payload.clone(),
            }),
    )
    .await;

    let gateway = start_gateway(format!("http://{fake}")).await;

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({
            "model": "fake-model",
            "messages": [{"role": "user", "content": "Hello"}],
            "stream": false
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["usage"]["prompt_tokens"], 3);
    assert_eq!(body["usage"]["completion_tokens"], 2);

    // Gateway should have injected a default max_tokens.
    let sent = last_payload.lock().unwrap().clone().unwrap();
    assert_eq!(sent["max_tokens"], 1024);
}

#[tokio::test]
async fn proxies_sse_stream_and_requests_usage_in_final_chunk() {
    let last_payload = Arc::new(Mutex::new(None));
    let fake = spawn(
        Router::new()
            .route("/v1/chat/completions", post(fake_chat))
            .with_state(FakeState {
                last_payload: last_payload.clone(),
            }),
    )
    .await;

    let gateway = start_gateway(format!("http://{fake}")).await;

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({
            "model": "fake-model",
            "messages": [{"role": "user", "content": "Hello"}],
            "stream": true
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    assert_eq!(
        response
            .headers()
            .get("x-accel-buffering")
            .and_then(|v| v.to_str().ok()),
        Some("no")
    );

    let body = response.text().await.unwrap();
    assert!(body.contains("data:"), "body={body}");
    assert!(body.contains("\"usage\""), "body={body}");

    let sent = last_payload.lock().unwrap().clone().unwrap();
    assert_eq!(sent["stream_options"]["include_usage"], true);
}

#[tokio::test]
async fn dashboard_page_loads() {
    let gateway = start_gateway("http://127.0.0.1:9".to_string()).await;
    let response = reqwest::Client::new()
        .get(format!("http://{gateway}/dashboard"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body = response.text().await.unwrap();
    assert!(body.contains("LLM Gateway Dashboard"));
}

#[tokio::test]
async fn stats_endpoint_requires_storage() {
    let gateway = start_gateway("http://127.0.0.1:9".to_string()).await;
    let response = reqwest::Client::new()
        .get(format!("http://{gateway}/stats"))
        .send()
        .await
        .unwrap();
    // no DB configured in this test gateway
    assert_eq!(response.status(), 503);
}

#[tokio::test]
async fn metrics_endpoint_reports_counters() {
    let gateway = start_gateway("http://127.0.0.1:9".to_string()).await;
    let response = reqwest::Client::new()
        .get(format!("http://{gateway}/metrics"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["metrics"]["requests_total"], 0);
    assert!(body["metrics"].get("cache_hits").is_some());
    assert!(body.get("circuits").is_some());
}

#[tokio::test]
async fn rejects_unknown_models_before_calling_upstream() {
    let last_payload = Arc::new(Mutex::new(None));
    let fake = spawn(
        Router::new()
            .route("/v1/chat/completions", post(fake_chat))
            .with_state(FakeState {
                last_payload: last_payload.clone(),
            }),
    )
    .await;

    let gateway = start_gateway(format!("http://{fake}")).await;

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({
            "model": "no-such-model",
            "messages": [{"role": "user", "content": "Hello"}]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 400);
    assert!(last_payload.lock().unwrap().is_none());
}

#[tokio::test]
async fn rejects_invalid_request_shape() {
    let gateway = start_gateway("http://127.0.0.1:9".to_string()).await;
    let client = reqwest::Client::new();

    // missing messages
    let response = client
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({"model":"fake-model"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);

    // invalid max_tokens type
    let response = client
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({
            "model":"fake-model",
            "messages":[{"role":"user","content":"hi"}],
            "max_tokens":"oops"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);

    // n too large
    let response = client
        .post(format!("http://{gateway}/v1/chat/completions"))
        .json(&json!({
            "model":"fake-model",
            "messages":[{"role":"user","content":"hi"}],
            "n": 999
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
}

#[tokio::test]
async fn admin_endpoints_require_token_when_not_insecure() {
    let config = Config {
        listen_addr: "127.0.0.1:0".to_string(),
        providers: vec![ProviderConfig {
            name: "test".to_string(),
            base_url: "http://127.0.0.1:9".to_string(),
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
        admin_token: Some("secret".to_string()),
        allow_insecure_admin: false,
        demo_enabled: false,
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
    let gateway = spawn(build_router(state)).await;
    let client = reqwest::Client::new();

    let resp = client
        .get(format!("http://{gateway}/metrics"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);

    let resp = client
        .get(format!("http://{gateway}/metrics"))
        .header("x-admin-token", "secret")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // demo disabled
    let resp = client
        .get(format!("http://{gateway}/demo"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}
