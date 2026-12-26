//! End-to-end HTTP tests that prove budget ledger state with auth+storage enabled.
//!
//! Skipped unless both `TEST_DATABASE_URL` and `TEST_REDIS_URL` are set.
//!
//! Example:
//! ```text
//! TEST_DATABASE_URL=postgres://gateway:gateway@localhost:5432/gateway \
//! TEST_REDIS_URL=redis://127.0.0.1:6379/ \
//! cargo test --test e2e_ledger
//! ```

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

use llm_gateway::app::build_router;
use llm_gateway::auth::keys;
use llm_gateway::circuit::CircuitBreaker;
use llm_gateway::config::{AuthMode, Config, ProviderConfig};
use llm_gateway::metrics::Metrics;
use llm_gateway::state::{AppState, ProviderRuntime};
use llm_gateway::store::Stores;

async fn test_stores() -> Option<Stores> {
    let database_url = std::env::var("TEST_DATABASE_URL").ok()?;
    let redis_url = std::env::var("TEST_REDIS_URL").ok()?;

    let pg = PgPool::connect(&database_url).await.ok()?;
    sqlx::migrate!("./migrations").run(&pg).await.ok()?;

    let redis_client = redis::Client::open(redis_url).ok()?;
    let redis = redis_client.get_connection_manager().await.ok()?;

    Some(Stores { pg, redis })
}

async fn spawn(app: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

async fn start_fake_midstream() -> SocketAddr {
    async fn handler(Json(payload): Json<Value>) -> Response {
        let stream = payload
            .get("stream")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if stream {
            (
                [("content-type", "text/event-stream")],
                "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".to_string(),
            )
                .into_response()
        } else {
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": {"message": "midstream only in stream mode"}})),
            )
                .into_response()
        }
    }

    spawn(Router::new().route("/v1/chat/completions", post(handler))).await
}

async fn start_fake_ok() -> SocketAddr {
    async fn handler(Json(payload): Json<Value>) -> Response {
        let stream = payload
            .get("stream")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if stream {
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
                "data: [DONE]\n\n"
            );
            ([("content-type", "text/event-stream")], body.to_string()).into_response()
        } else {
            Json(json!({
                "id": "chatcmpl-test",
                "object": "chat.completion",
                "choices": [{"index":0,"message":{"role":"assistant","content":"Hello"},"finish_reason":"stop"}],
                "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}
            })).into_response()
        }
    }

    spawn(Router::new().route("/v1/chat/completions", post(handler))).await
}

async fn start_fake_error() -> SocketAddr {
    async fn handler() -> Response {
        (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": {"message": "boom", "type": "fake_error"}})),
        )
            .into_response()
    }
    spawn(Router::new().route("/v1/chat/completions", post(handler))).await
}

async fn start_gateway(upstream_base_url: String, stores: Stores) -> SocketAddr {
    start_gateway_with_timeouts(
        upstream_base_url,
        stores,
        Duration::from_secs(5),
        Duration::from_secs(30),
    )
    .await
}

async fn start_gateway_with_timeouts(
    upstream_base_url: String,
    stores: Stores,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> SocketAddr {
    let config = Config {
        listen_addr: "127.0.0.1:0".to_string(),
        providers: vec![ProviderConfig {
            name: "test".to_string(),
            base_url: upstream_base_url,
            api_key: "test-upstream-key".to_string(),
            connect_timeout,
            read_timeout,
        }],
        max_body_bytes: 10 * 1024 * 1024,
        auth_mode: AuthMode::Required,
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
        database_url: Some("test".into()),
        redis_url: Some("test".into()),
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
        stores: Some(Arc::new(stores)),
        active_reservations: Arc::new(tokio::sync::Mutex::new(std::collections::HashSet::new())),
    };
    spawn(build_router(state)).await
}

struct TestUser {
    user_id: Uuid,
    api_key: String,
}

async fn seed_user(pool: &PgPool, limit_micro: i64, rpm_limit: i64) -> TestUser {
    let user_id = Uuid::new_v4();
    let key_id = Uuid::new_v4();
    let api_key = keys::generate_key();
    let hash = keys::hash_key(&api_key);
    let prefix = keys::display_prefix(&api_key);

    sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
        .bind(user_id)
        .bind(format!("{user_id}@test.local"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO api_keys (id, user_id, key_prefix, key_hash, name, rpm_limit) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(key_id)
    .bind(user_id)
    .bind(&prefix)
    .bind(&hash)
    .bind("test")
    .bind(rpm_limit)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO budgets (user_id, limit_micro) VALUES ($1, $2)")
        .bind(user_id)
        .bind(limit_micro)
        .execute(pool)
        .await
        .unwrap();

    TestUser { user_id, api_key }
}

async fn cleanup(pool: &PgPool, user_id: Uuid) {
    let _ = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(pool)
        .await;
}

async fn budget(pool: &PgPool, user_id: Uuid) -> (i64, i64) {
    sqlx::query_as("SELECT reserved_micro, spent_micro FROM budgets WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn last_ledger_status(pool: &PgPool, user_id: Uuid) -> String {
    sqlx::query_scalar(
        "SELECT status FROM usage_ledger WHERE user_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn midstream_missing_usage_marks_ledger_unconfirmed_and_charges_reservation() {
    let Some(stores) = test_stores().await else {
        eprintln!("skipping: TEST_DATABASE_URL/TEST_REDIS_URL not set");
        return;
    };
    let pool = stores.pg.clone();
    let user = seed_user(&pool, 1_000_000, 100).await;
    let fake = start_fake_midstream().await;
    let gateway = start_gateway(format!("http://{fake}"), stores).await;

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .bearer_auth(&user.api_key)
        .json(&json!({
            "model": "fake-model",
            "messages": [{"role":"user","content":"Hello"}],
            "stream": true,
            "max_tokens": 100
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    let body = response.text().await.unwrap();
    assert!(body.contains("partial"));
    assert!(!body.contains("\"usage\""));

    // Settlement happens when the stream ends; allow the spawned task a moment.
    tokio::time::sleep(Duration::from_millis(200)).await;

    let status = last_ledger_status(&pool, user.user_id).await;
    assert_eq!(status, "unconfirmed");

    let (reserved, spent) = budget(&pool, user.user_id).await;
    assert_eq!(reserved, 0);
    assert!(spent > 0, "reservation should be charged, spent={spent}");

    let actual: Option<i64> = sqlx::query_scalar(
        "SELECT actual_micro FROM usage_ledger WHERE user_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(user.user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let reserved_micro: i64 = sqlx::query_scalar(
        "SELECT reserved_micro FROM usage_ledger WHERE user_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(user.user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(actual, Some(reserved_micro));
    assert_eq!(spent, reserved_micro);

    cleanup(&pool, user.user_id).await;
}

#[tokio::test]
async fn upstream_error_before_body_releases_reservation() {
    let Some(stores) = test_stores().await else {
        eprintln!("skipping: TEST_DATABASE_URL/TEST_REDIS_URL not set");
        return;
    };
    let pool = stores.pg.clone();
    let user = seed_user(&pool, 1_000_000, 100).await;
    let fake = start_fake_error().await;
    let gateway = start_gateway(format!("http://{fake}"), stores).await;

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .bearer_auth(&user.api_key)
        .json(&json!({
            "model": "fake-model",
            "messages": [{"role":"user","content":"Hello"}],
            "stream": false,
            "max_tokens": 100
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 500);

    tokio::time::sleep(Duration::from_millis(100)).await;

    let status = last_ledger_status(&pool, user.user_id).await;
    assert_eq!(status, "released");

    let (reserved, spent) = budget(&pool, user.user_id).await;
    assert_eq!(reserved, 0);
    assert_eq!(spent, 0);

    cleanup(&pool, user.user_id).await;
}

#[tokio::test]
async fn successful_stream_settles_actual_usage() {
    let Some(stores) = test_stores().await else {
        eprintln!("skipping: TEST_DATABASE_URL/TEST_REDIS_URL not set");
        return;
    };
    let pool = stores.pg.clone();
    let user = seed_user(&pool, 1_000_000, 100).await;
    let fake = start_fake_ok().await;
    let gateway = start_gateway(format!("http://{fake}"), stores).await;

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .bearer_auth(&user.api_key)
        .json(&json!({
            "model": "fake-model",
            "messages": [{"role":"user","content":"Hello"}],
            "stream": true,
            "max_tokens": 100
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    let body = response.text().await.unwrap();
    assert!(body.contains("\"usage\""));

    tokio::time::sleep(Duration::from_millis(200)).await;

    let status = last_ledger_status(&pool, user.user_id).await;
    assert_eq!(status, "settled");

    let (reserved, spent) = budget(&pool, user.user_id).await;
    assert_eq!(reserved, 0);
    assert!(spent > 0);

    let (prompt, completion): (Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT prompt_tokens, completion_tokens FROM usage_ledger WHERE user_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(user.user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(prompt, Some(3));
    assert_eq!(completion, Some(2));

    cleanup(&pool, user.user_id).await;
}

#[tokio::test]
async fn midstream_timeout_marks_ledger_unconfirmed() {
    let Some(stores) = test_stores().await else {
        eprintln!("skipping: TEST_DATABASE_URL/TEST_REDIS_URL not set");
        return;
    };
    let pool = stores.pg.clone();
    let user = seed_user(&pool, 1_000_000, 100).await;

    // Upstream sends one SSE chunk, then stalls long enough to trigger gateway read timeout.
    async fn slow_handler() -> Response {
        use axum::body::Body;
        use futures::stream;
        use futures::StreamExt;
        let first = Ok::<_, std::io::Error>(axum::body::Bytes::from(
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
        ));
        let stalled = async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            Ok::<_, std::io::Error>(axum::body::Bytes::from("data: [DONE]\n\n"))
        };
        let body = Body::from_stream(stream::once(async { first }).chain(stream::once(stalled)));
        ([("content-type", "text/event-stream")], body).into_response()
    }

    let fake = spawn(Router::new().route("/v1/chat/completions", post(slow_handler))).await;
    let gateway = start_gateway_with_timeouts(
        format!("http://{fake}"),
        stores,
        Duration::from_secs(1),
        Duration::from_millis(500),
    )
    .await;

    let response = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .bearer_auth(&user.api_key)
        .json(&json!({
            "model": "fake-model",
            "messages": [{"role":"user","content":"Hello"}],
            "stream": true,
            "max_tokens": 100
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    // Reading the body should fail/end when upstream stalls past read timeout.
    let body_result = response.text().await;
    if let Ok(body) = &body_result {
        assert!(body.contains("partial"));
        assert!(!body.contains("\"usage\""));
    }

    tokio::time::sleep(Duration::from_millis(300)).await;

    let status = last_ledger_status(&pool, user.user_id).await;
    assert_eq!(status, "unconfirmed");

    let (reserved, spent) = budget(&pool, user.user_id).await;
    assert_eq!(reserved, 0);
    assert!(spent > 0);

    cleanup(&pool, user.user_id).await;
}
