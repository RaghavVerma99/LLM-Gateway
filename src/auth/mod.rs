pub mod keys;

use axum::{
    extract::{Request, State},
    http::header,
    middleware::Next,
    response::Response,
};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::AppError;
use crate::state::AppState;

#[derive(Clone, Debug)]
pub struct UserContext {
    pub key_id: Uuid,
    pub user_id: Uuid,
    pub rpm_limit: i64,
    /// True when `AUTH_MODE=off`; limits and budgets are skipped.
    pub anonymous: bool,
}

impl UserContext {
    pub fn anonymous() -> Self {
        Self {
            key_id: Uuid::nil(),
            user_id: Uuid::nil(),
            rpm_limit: i64::MAX,
            anonymous: true,
        }
    }

    pub fn authenticated(&self) -> bool {
        !self.anonymous
    }
}

/// axum middleware: authenticate the request or reject it.
pub async fn middleware(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, AppError> {
    let context = match state.config.auth_mode {
        crate::AuthMode::Disabled => UserContext::anonymous(),
        crate::AuthMode::Required => {
            let raw = extract_key(&request)?;
            let stores = state
                .stores
                .as_ref()
                .ok_or_else(|| AppError::Internal("storage is not configured".into()))?;
            authenticate(&stores.pg, &raw).await?
        }
    };

    request.extensions_mut().insert(context);
    Ok(next.run(request).await)
}

fn extract_key(request: &Request) -> Result<String, AppError> {
    if let Some(value) = request.headers().get(header::AUTHORIZATION) {
        let value = value.to_str().map_err(|_| AppError::Unauthorized)?;
        let token = value
            .strip_prefix("Bearer ")
            .or_else(|| value.strip_prefix("bearer "))
            .ok_or(AppError::Unauthorized)?;
        if !token.is_empty() {
            return Ok(token.to_string());
        }
    }

    if let Some(value) = request.headers().get("x-api-key") {
        let value = value.to_str().map_err(|_| AppError::Unauthorized)?;
        if !value.is_empty() {
            return Ok(value.to_string());
        }
    }

    Err(AppError::Unauthorized)
}

pub async fn authenticate(pool: &PgPool, raw: &str) -> Result<UserContext, AppError> {
    let hash = keys::hash_key(raw);

    let row: Option<(Uuid, Uuid, i64)> = sqlx::query_as(
        r#"
        SELECT id, user_id, rpm_limit
        FROM api_keys
        WHERE key_hash = $1 AND revoked_at IS NULL
        "#,
    )
    .bind(&hash)
    .fetch_optional(pool)
    .await?;

    let (key_id, user_id, rpm_limit) = row.ok_or(AppError::Unauthorized)?;

    // Best-effort last-used tracking; never fail the request for it.
    // Throttle writes to reduce DB load under traffic.
    let pool = pool.clone();
    tokio::spawn(async move {
        let _ = sqlx::query(
            "UPDATE api_keys SET last_used_at = now() WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < now() - interval '5 minutes')",
        )
        .bind(key_id)
        .execute(&pool)
        .await;
    });

    Ok(UserContext {
        key_id,
        user_id,
        rpm_limit,
        anonymous: false,
    })
}
