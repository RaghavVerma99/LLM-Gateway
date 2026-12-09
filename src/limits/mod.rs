use redis::aio::ConnectionManager;

use crate::error::AppError;

/// Fixed-window request rate limit, incremented atomically in Redis.
///
/// Returns `429` with `Retry-After` when the per-minute limit is exceeded.
pub async fn check_rpm(
    conn: &mut ConnectionManager,
    key_id: uuid::Uuid,
    limit: i64,
    window_secs: u64,
) -> Result<(), AppError> {
    if limit <= 0 {
        return Ok(());
    }

    let key = format!("ratelimit:rpm:{key_id}");

    // INCR + EXPIRE in one round trip, Lua makes it atomic.
    let script = redis::Script::new(
        r#"
        local current = redis.call('INCR', KEYS[1])
        if current == 1 then
            redis.call('EXPIRE', KEYS[1], ARGV[1])
        end
        local ttl = redis.call('TTL', KEYS[1])
        return {current, ttl}
        "#,
    );

    let (count, ttl): (i64, i64) = script.key(key).arg(window_secs).invoke_async(conn).await?;

    if count > limit {
        return Err(AppError::RateLimited {
            retry_after_secs: ttl.max(1) as u64,
        });
    }

    Ok(())
}
