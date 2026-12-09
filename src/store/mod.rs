use anyhow::Context;
use redis::aio::ConnectionManager;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

use crate::config::Config;

pub struct Stores {
    pub pg: PgPool,
    pub redis: ConnectionManager,
}

/// Connect to Postgres and Redis when configured.
///
/// Returns `Ok(None)` when `AUTH_MODE=off` and no storage URLs are set, which
/// keeps the Phase 1 proxy usable for local demos without infrastructure.
pub async fn connect(config: &Config) -> anyhow::Result<Option<Stores>> {
    let (Some(database_url), Some(redis_url)) = (&config.database_url, &config.redis_url) else {
        return Ok(None);
    };

    let pg = PgPoolOptions::new()
        .max_connections(10)
        .connect(database_url)
        .await
        .with_context(|| "failed to connect to Postgres")?;

    let redis_client =
        redis::Client::open(redis_url.as_str()).with_context(|| "invalid REDIS_URL")?;
    let redis = redis_client
        .get_connection_manager()
        .await
        .with_context(|| "failed to connect to Redis")?;

    Ok(Some(Stores { pg, redis }))
}

pub async fn migrate(stores: &Stores) -> anyhow::Result<()> {
    sqlx::migrate!("./migrations")
        .run(&stores.pg)
        .await
        .context("failed to run database migrations")?;
    Ok(())
}
