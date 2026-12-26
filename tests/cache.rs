//! Cache integration tests (requires TEST_DATABASE_URL and TEST_REDIS_URL).

use std::net::SocketAddr;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

use axum::{routing::post, Json, Router};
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

async fn start_gateway(
    upstream_base_url: String,
    stores: Stores,
    cache_enabled: bool,
) -> SocketAddr {
    let config = Config {
        listen_addr: "127.0.0.1:0".to_string(),
        providers: vec![ProviderConfig {
            name: "primary".to_string(),
            base_url: upstream_base_url,
            api_key: "test-upstream-key".to_string(),
            connect_timeout: Duration::from_secs(2),
            read_timeout: Duration::from_secs(10),
        }],
        max_body_bytes: 10 * 1024 * 1024,
        auth_mode: AuthMode::Required,
        default_max_tokens: 256,
        max_tokens_cap: 8192,
        max_n: 10,
        max_messages: 256,
        cache_enabled,
        cache_ttl: Duration::from_secs(60),
        retry_max_attempts: 2,
        circuit_breaker_failure_threshold: 0,
        circuit_breaker_cooldown: Duration::from_secs(0),
        stale_reservation_reaper_interval: Duration::from_secs(0),
        stale_reservation_max_age: Duration::from_secs(300),
        admin_token: None,
        allow_insecure_admin: true,
        demo_enabled: true,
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

async fn seed_user(pool: &PgPool, limit_micro: i64) -> TestUser {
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
    .bind(100_i64)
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

#[tokio::test]
async fn cache_hit_returns_same_response_without_upstream_or_budget_reservation() {
    let Some(stores) = test_stores().await else {
        eprintln!("skipping: TEST_DATABASE_URL/TEST_REDIS_URL not set");
        return;
    };
    let pool = stores.pg.clone();
    let user = seed_user(&pool, 10_000_000).await;

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();
    let upstream = spawn(
        Router::new().route(
            "/v1/chat/completions",
            post(move |Json(_payload): Json<Value>| {
                let hits_clone = hits_clone.clone();
                async move {
                    hits_clone.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "id": "chatcmpl-cache",
                        "object": "chat.completion",
                        "choices": [{"index":0,"message":{"role":"assistant","content":"cached hello"},"finish_reason":"stop"}],
                        "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}
                    }))
                }
            }),
        ),
    )
    .await;

    let gateway = start_gateway(format!("http://{upstream}"), stores, true).await;
    let req = json!({
        "model": "fake-model",
        "messages": [{"role":"user","content":"Hello cache"}],
        "stream": false,
        "max_tokens": 32
    });

    let first = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .bearer_auth(&user.api_key)
        .json(&req)
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), 200);
    let first_body: Value = first.json().await.unwrap();
    assert_eq!(
        first_body["choices"][0]["message"]["content"],
        "cached hello"
    );

    tokio::time::sleep(Duration::from_millis(150)).await;

    let second = reqwest::Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .bearer_auth(&user.api_key)
        .json(&req)
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), 200);
    let second_body: Value = second.json().await.unwrap();
    assert_eq!(second_body, first_body);

    tokio::time::sleep(Duration::from_millis(150)).await;

    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "upstream should be called only once"
    );

    let statuses: Vec<String> = sqlx::query_scalar(
        "SELECT status FROM usage_ledger WHERE user_id = $1 ORDER BY created_at ASC",
    )
    .bind(user.user_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        statuses,
        vec!["settled".to_string(), "cache_hit".to_string()]
    );

    let (reserved, spent): (i64, i64) =
        sqlx::query_as("SELECT reserved_micro, spent_micro FROM budgets WHERE user_id = $1")
            .bind(user.user_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reserved, 0);
    assert!(spent > 0);

    cleanup(&pool, user.user_id).await;
}
