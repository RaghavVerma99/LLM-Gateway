//! Postgres-backed ledger tests.
//!
//! These are skipped unless `TEST_DATABASE_URL` points at a disposable
//! Postgres database (see docker-compose.yml). Example:
//!
//! ```text
//! TEST_DATABASE_URL=postgres://gateway:gateway@localhost:5432/gateway cargo test --test ledger_pg
//! ```

use sqlx::PgPool;
use uuid::Uuid;

use llm_gateway::budget::ledger::Ledger;

async fn test_pool() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    sqlx::migrate!("./migrations").run(&pool).await.ok()?;
    Some(pool)
}

async fn seed_user(pool: &PgPool, limit_micro: i64) -> Uuid {
    let user = Uuid::new_v4();
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
        .bind(user)
        .bind(format!("{user}@test.local"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO budgets (user_id, limit_micro) VALUES ($1, $2)")
        .bind(user)
        .bind(limit_micro)
        .execute(pool)
        .await
        .unwrap();
    user
}

#[tokio::test]
async fn parallel_reservations_cannot_overspend() {
    let Some(pool) = test_pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL not set");
        return;
    };

    let user = seed_user(&pool, 1_000).await;
    let ledger = Ledger::new(pool.clone());

    // 20 concurrent reservations of 100 against a 1000 budget: exactly 10 fit.
    let mut handles = Vec::new();
    for i in 0..20 {
        let ledger = ledger.clone();
        handles.push(tokio::spawn(async move {
            ledger
                .reserve(
                    user,
                    None,
                    &format!("req-{i}"),
                    "fake-model",
                    "fake",
                    1,
                    100,
                )
                .await
                .is_ok()
        }));
    }

    let mut accepted = 0;
    for handle in handles {
        if handle.await.unwrap() {
            accepted += 1;
        }
    }
    assert_eq!(accepted, 10);

    let (reserved, spent): (i64, i64) =
        sqlx::query_as("SELECT reserved_micro, spent_micro FROM budgets WHERE user_id = $1")
            .bind(user)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reserved, 1_000);
    assert_eq!(spent, 0);

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn settle_moves_reservation_into_spend() {
    let Some(pool) = test_pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL not set");
        return;
    };

    let user = seed_user(&pool, 1_000).await;
    let ledger = Ledger::new(pool.clone());

    let reservation = ledger
        .reserve(user, None, "req-settle", "gpt-4o-mini", "openai", 10, 500)
        .await
        .unwrap();
    ledger.settle(&reservation, 120, 10, 5).await.unwrap();

    let (reserved, spent): (i64, i64) =
        sqlx::query_as("SELECT reserved_micro, spent_micro FROM budgets WHERE user_id = $1")
            .bind(user)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reserved, 0);
    assert_eq!(spent, 120);

    let status: String = sqlx::query_scalar("SELECT status FROM usage_ledger WHERE id = $1")
        .bind(reservation.ledger_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "settled");

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn unconfirmed_charges_reservation_in_full() {
    let Some(pool) = test_pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL not set");
        return;
    };

    let user = seed_user(&pool, 1_000).await;
    let ledger = Ledger::new(pool.clone());

    let reservation = ledger
        .reserve(
            user,
            None,
            "req-unconfirmed",
            "gpt-4o-mini",
            "openai",
            10,
            700,
        )
        .await
        .unwrap();
    ledger
        .unconfirmed(&reservation, "missing_usage")
        .await
        .unwrap();

    let (reserved, spent): (i64, i64) =
        sqlx::query_as("SELECT reserved_micro, spent_micro FROM budgets WHERE user_id = $1")
            .bind(user)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reserved, 0);
    assert_eq!(spent, 700);

    let status: String = sqlx::query_scalar("SELECT status FROM usage_ledger WHERE id = $1")
        .bind(reservation.ledger_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "unconfirmed");

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn released_reservation_returns_the_money() {
    let Some(pool) = test_pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL not set");
        return;
    };

    let user = seed_user(&pool, 1_000).await;
    let ledger = Ledger::new(pool.clone());

    let reservation = ledger
        .reserve(user, None, "req-release", "gpt-4o-mini", "openai", 10, 300)
        .await
        .unwrap();
    ledger
        .release(&reservation, "upstream_error")
        .await
        .unwrap();

    let (reserved, spent): (i64, i64) =
        sqlx::query_as("SELECT reserved_micro, spent_micro FROM budgets WHERE user_id = $1")
            .bind(user)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reserved, 0);
    assert_eq!(spent, 0);

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
}
