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

    crate::metrics::Metrics::inc(&state.metrics.requests_total);
    if stream {
        crate::metrics::Metrics::inc(&state.metrics.requests_streaming);
    } else {
        crate::metrics::Metrics::inc(&state.metrics.requests_non_streaming);
    }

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

    let payload = provider::prepare_payload(&input, state.config.default_max_tokens, stream);

    // Non-streaming cache: return cached response without reserving budget or calling upstream.
    let cache_key = if state.config.cache_enabled && !stream && user.authenticated() {
        Some(crate::cache::key_for(user.user_id, &model, &payload))
    } else {
        None
    };
    if let (Some(cache_key), Some(stores), Some(ledger_ref)) = (&cache_key, &state.stores, &ledger)
    {
        let mut redis = stores.redis.clone();
        if let Some(hit) = crate::cache::get(&mut redis, cache_key).await? {
            ledger_ref
                .record_cache_hit(user.user_id, Some(user.key_id), &request_id, &model)
                .await?;
            crate::metrics::Metrics::inc(&state.metrics.cache_hits);
            tracing::info!(request_id = %request_id, model = %model, "cache hit");
            return Ok(byte_response(
                StatusCode::OK,
                &hit.content_type,
                hit.body.into(),
            ));
        }
    }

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

    let guard = SettlementGuard::new(ledger, reservation).with_metrics(state.metrics.clone());

    let mut last_err: Option<AppError> = None;
    let mut selected: Option<(String, reqwest::Response)> = None;

    'providers: for (provider_index, runtime) in state.providers.iter().enumerate() {
        if !state.circuit.allow(&runtime.config.name).await {
            tracing::warn!(provider = %runtime.config.name, "provider circuit open; skipping");
            continue;
        }
        let max_attempts = state.config.retry_max_attempts.max(1);
        for attempt in 1..=max_attempts {
            match provider::openai::send(&runtime.client, &runtime.config, &payload).await {
                Ok(response) => {
                    let status = response.status();
                    let retryable_status = status.as_u16() == 408
                        || status.as_u16() == 429
                        || status.is_server_error();
                    let has_next_provider = provider_index + 1 < state.providers.len();
                    if retryable_status && (attempt < max_attempts || has_next_provider) {
                        state.circuit.record_failure(&runtime.config.name).await;
                        let body = response.text().await.unwrap_or_default();
                        crate::metrics::Metrics::inc(&state.metrics.upstream_failures);
                        if has_next_provider && attempt >= max_attempts {
                            crate::metrics::Metrics::inc(&state.metrics.upstream_fallbacks);
                        }
                        tracing::warn!(
                            provider = %runtime.config.name,
                            attempt,
                            status = status.as_u16(),
                            has_next_provider,
                            body = %truncate_for_log(&body),
                            "upstream returned retryable status before body commit"
                        );
                        last_err = Some(AppError::Upstream(format!(
                            "provider {} returned status {}",
                            runtime.config.name,
                            status.as_u16()
                        )));
                        if attempt < max_attempts {
                            continue;
                        }
                        continue 'providers;
                    }
                    state.circuit.record_success(&runtime.config.name).await;
                    selected = Some((runtime.config.name.clone(), response));
                    break 'providers;
                }
                Err(err) => {
                    let has_next_provider = provider_index + 1 < state.providers.len();
                    state.circuit.record_failure(&runtime.config.name).await;
                    crate::metrics::Metrics::inc(&state.metrics.upstream_failures);
                    if has_next_provider && attempt >= max_attempts {
                        crate::metrics::Metrics::inc(&state.metrics.upstream_fallbacks);
                    }
                    tracing::warn!(
                        provider = %runtime.config.name,
                        attempt,
                        has_next_provider,
                        error = %err,
                        "upstream request failed before body commit"
                    );
                    last_err = Some(err);
                    if attempt < max_attempts {
                        continue;
                    }
                    continue 'providers;
                }
            }
        }
    }

    let (provider_name, upstream) = match selected {
        Some(v) => v,
        None => {
            guard.release("upstream_unavailable").await;
            return Err(
                last_err.unwrap_or_else(|| AppError::Upstream("no provider available".into()))
            );
        }
    };

    guard.set_provider(&provider_name).await;
    tracing::info!(provider = %provider_name, request_id = %request_id, model = %model, stream, "upstream selected");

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

    let settled = match usage_from_json(&bytes) {
        Some((prompt_tokens, completion_tokens)) => {
            let actual = pricing::actual_cost_micro(prompt_tokens, completion_tokens, price);
            guard.settle(actual, prompt_tokens, completion_tokens).await;
            true
        }
        None => {
            // Provider did not report usage: charge the reservation and flag it.
            guard.unconfirmed().await;
            false
        }
    };

    if settled {
        if let (Some(cache_key), Some(stores)) = (cache_key, &state.stores) {
            let mut redis = stores.redis.clone();
            if let Err(err) = crate::cache::set(
                &mut redis,
                &cache_key,
                &bytes,
                &content_type,
                state.config.cache_ttl.as_secs(),
            )
            .await
            {
                tracing::warn!(error = %err, "failed to store cache entry");
            }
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

fn truncate_for_log(body: &str) -> String {
    const MAX: usize = 300;
    if body.len() <= MAX {
        body.to_string()
    } else {
        format!("{}...", &body[..MAX])
    }
}
