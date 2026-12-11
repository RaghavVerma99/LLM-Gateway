use axum::{
    body::{Body, Bytes},
    extract::{Extension, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

use crate::api::stream::{proxy_stream, usage_from_json};
use crate::auth::UserContext;
use crate::budget::ledger::Ledger;
use crate::budget::pricing;
use crate::budget::SettlementGuard;
use crate::error::AppError;
use crate::limits;
use crate::provider;
use crate::state::AppState;

pub async fn chat_completions(
    State(state): State<AppState>,
    Extension(user): Extension<UserContext>,
    Json(input): Json<Value>,
) -> Result<Response, AppError> {
    let stream = input
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let model = input
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::BadRequest("model is required".to_string()))?
        .to_string();

    let price =
        pricing::price_for(&model).ok_or_else(|| AppError::ModelNotSupported(model.clone()))?;

    let max_tokens = input
        .get("max_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(state.config.default_max_tokens)
        .max(1);

    let payload_bytes = serde_json::to_vec(&input).map(|v| v.len()).unwrap_or(0);
    let prompt_tokens_estimate = pricing::estimate_prompt_tokens(payload_bytes);
    let reserved_micro = pricing::estimate_reserve_micro(prompt_tokens_estimate, max_tokens, price);

    let request_id = Uuid::new_v4().to_string();
    let ledger = state
        .stores
        .as_ref()
        .map(|stores| Arc::new(Ledger::new(stores.pg.clone())));

    // Rate limit, then reserve budget before touching the provider.
    let reservation = if user.authenticated() {
        let stores = state
            .stores
            .as_ref()
            .ok_or_else(|| AppError::Internal("storage is not configured".to_string()))?;

        let mut redis = stores.redis.clone();
        limits::check_rpm(&mut redis, user.key_id, user.rpm_limit, 60).await?;

        let ledger = ledger
            .as_ref()
            .expect("ledger exists whenever stores exist");
        Some(
            ledger
                .reserve(
                    user.user_id,
                    Some(user.key_id),
                    &request_id,
                    &model,
                    &state.primary_provider().config.name,
                    prompt_tokens_estimate,
                    reserved_micro,
                )
                .await?,
        )
    } else {
        None
    };

    let guard = SettlementGuard::new(ledger, reservation);

    let payload = provider::prepare_payload(&input, state.config.default_max_tokens, stream);

    let primary = state.primary_provider();
    let upstream = match provider::openai::send(&primary.client, &primary.config, &payload).await {
        Ok(response) => response,
        Err(err) => {
            guard.release("upstream_unreachable").await;
            return Err(err);
        }
    };

    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = upstream
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or(if stream {
            "text/event-stream"
        } else {
            "application/json"
        })
        .to_string();

    if !status.is_success() {
        let bytes = upstream.bytes().await.unwrap_or_default();
        guard.release("upstream_error").await;
        return Ok(byte_response(status, &content_type, bytes));
    }

    if stream {
        let body = Body::from_stream(proxy_stream(upstream.bytes_stream(), guard, price));
        return Ok(stream_response(status, &content_type, body));
    }

    let bytes = match upstream.bytes().await {
        Ok(bytes) => bytes,
        Err(err) => {
            guard.release("upstream_body_error").await;
            return Err(AppError::Upstream(err.to_string()));
        }
    };

    match usage_from_json(&bytes) {
        Some((prompt_tokens, completion_tokens)) => {
            let actual = pricing::actual_cost_micro(prompt_tokens, completion_tokens, price);
            guard.settle(actual, prompt_tokens, completion_tokens).await;
        }
        None => {
            // Provider did not report usage: charge the reservation and flag it.
            guard.unconfirmed().await;
        }
    }

    Ok(byte_response(status, &content_type, bytes))
}

fn byte_response(status: StatusCode, content_type: &str, bytes: Bytes) -> Response {
    let mut headers = HeaderMap::new();
    if let Ok(value) = HeaderValue::from_str(content_type) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    (status, headers, bytes).into_response()
}

fn stream_response(status: StatusCode, content_type: &str, body: Body) -> Response {
    let mut headers = HeaderMap::new();
    if let Ok(value) = HeaderValue::from_str(content_type) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    (status, headers, body).into_response()
}
