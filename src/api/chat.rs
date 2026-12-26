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
    headers: HeaderMap,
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

    validate_request_shape(&input, &state)?;

    let max_tokens = requested_max_tokens(&input, state.config.default_max_tokens)?;
    if max_tokens > state.config.max_tokens_cap {
        return Err(AppError::BadRequest(format!(
            "max_tokens exceeds MAX_TOKENS_CAP ({})",
            state.config.max_tokens_cap
        )));
    }
    let n = requested_n(&input)?;
    if n > state.config.max_n {
        return Err(AppError::BadRequest(format!(
            "n exceeds MAX_N ({})",
            state.config.max_n
        )));
    }

    let payload_bytes = serde_json::to_vec(&input).map(|v| v.len()).unwrap_or(0);
    let prompt_tokens_estimate = pricing::estimate_prompt_tokens(payload_bytes);
    let reserved_micro = pricing::estimate_reserve_micro(
        prompt_tokens_estimate,
        max_tokens.saturating_mul(n),
        price,
    );

    let request_id = headers
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let ledger = state
        .stores
        .as_ref()
        .map(|stores| Arc::new(Ledger::new(stores.pg.clone())));

    let payload = provider::prepare_payload(&input, state.config.default_max_tokens, stream);

    // Rate limit first (applies to cache hits too).
    if user.authenticated() {
        let stores = state
            .stores
            .as_ref()
            .ok_or_else(|| AppError::Internal("storage is not configured".to_string()))?;
        let mut redis = stores.redis.clone();
        if let Err(err) = limits::check_rpm(&mut redis, user.key_id, user.rpm_limit, 60).await {
            if matches!(err, AppError::RateLimited { .. }) {
                crate::metrics::Metrics::inc(&state.metrics.rate_limited);
            }
            return Err(err);
        }
    }

    // Non-streaming cache: return cached response without reserving budget or calling upstream.
    // Cache is only used for authenticated users and when the client does not explicitly ask
    // to bypass it.
    let cache_control = headers
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let no_cache = cache_control.contains("no-store") || cache_control.contains("no-cache");

    let cache_key = if state.config.cache_enabled
        && !stream
        && user.authenticated()
        && !cache_bypass_requested(&input)
        && !no_cache
    {
        Some(crate::cache::key_for(user.user_id, &model, &payload))
    } else {
        None
    };
    let cache_status = if cache_key.is_some() {
        "miss"
    } else {
        "bypass"
    };
    if let (Some(cache_key), Some(stores), Some(ledger_ref)) = (&cache_key, &state.stores, &ledger)
    {
        let mut redis = stores.redis.clone();
        match crate::cache::get(&mut redis, cache_key).await {
            Ok(Some(hit)) => {
                if let Err(err) = ledger_ref
                    .record_cache_hit(user.user_id, Some(user.key_id), &request_id, &model)
                    .await
                {
                    tracing::warn!(error = %err, "failed to record cache hit");
                }
                crate::metrics::Metrics::inc(&state.metrics.cache_hits);
                tracing::info!(request_id = %request_id, model = %model, "cache hit");
                let mut resp = byte_response(StatusCode::OK, &hit.content_type, hit.body.into());
                resp.headers_mut()
                    .insert("x-cache", HeaderValue::from_static("hit"));
                return Ok(resp);
            }
            Ok(None) => {
                crate::metrics::Metrics::inc(&state.metrics.cache_misses);
            }
            Err(err) => {
                crate::metrics::Metrics::inc(&state.metrics.cache_errors);
                tracing::warn!(error = %err, "cache lookup failed; continuing without cache");
            }
        }
    }

    // Reserve budget before touching the provider.
    let reservation = if user.authenticated() {
        let _stores = state
            .stores
            .as_ref()
            .ok_or_else(|| AppError::Internal("storage is not configured".to_string()))?;

        let ledger = ledger
            .as_ref()
            .expect("ledger exists whenever stores exist");
        match ledger
            .reserve(
                user.user_id,
                Some(user.key_id),
                &request_id,
                &model,
                &state.primary_provider().config.name,
                prompt_tokens_estimate,
                reserved_micro,
            )
            .await
        {
            Ok(r) => Some(r),
            Err(AppError::InsufficientBudget) => {
                crate::metrics::Metrics::inc(&state.metrics.budget_rejections);
                return Err(AppError::InsufficientBudget);
            }
            Err(e) => return Err(e),
        }
    } else {
        None
    };

    if let Some(r) = &reservation {
        state.active_reservations.lock().await.insert(r.ledger_id);
    }

    let guard = SettlementGuard::new(ledger, reservation)
        .with_metrics(state.metrics.clone())
        .with_active_reservations(state.active_reservations.clone());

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
                    let retryable_status = is_retryable_status(status.as_u16());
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
                            tokio::time::sleep(std::time::Duration::from_millis(
                                100 * attempt as u64,
                            ))
                            .await;
                            continue;
                        }
                        continue 'providers;
                    }
                    if status.is_success() {
                        state.circuit.record_success(&runtime.config.name).await;
                    } else {
                        // Non-retryable upstream error (or final retryable error with no fallback):
                        // count provider-side failures for circuit/metrics, but do not punish
                        // provider health for client/request errors (4xx except 408/429).
                        let provider_failure = is_retryable_status(status.as_u16());
                        if provider_failure {
                            state.circuit.record_failure(&runtime.config.name).await;
                            crate::metrics::Metrics::inc(&state.metrics.upstream_failures);
                        } else {
                            // Provider responded definitively; clear any half-open probe.
                            state.circuit.record_success(&runtime.config.name).await;
                        }
                    }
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
                        tokio::time::sleep(std::time::Duration::from_millis(100 * attempt as u64))
                            .await;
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
            if let Err(err) = guard.release("upstream_unavailable").await {
                tracing::error!(error = %err, "failed to release reservation after upstream failure");
            }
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
        if let Err(err) = guard.release("upstream_error").await {
            tracing::error!(error = %err, "failed to release reservation after upstream error response");
        }
        return Ok(byte_response(status, &content_type, bytes));
    }

    if stream {
        let body = Body::from_stream(proxy_stream(
            upstream.bytes_stream(),
            guard,
            price,
            reserved_micro,
            Some(state.metrics.clone()),
        ));
        return Ok(stream_response(status, &content_type, body));
    }

    let bytes = match upstream.bytes().await {
        Ok(bytes) => bytes,
        Err(err) => {
            // Body read failed after a successful status; provider may have consumed tokens.
            if let Err(release_err) = guard.unconfirmed("body_read_error").await {
                tracing::error!(error = %release_err, "failed to mark reservation unconfirmed after body read error");
            }
            return Err(AppError::Upstream(err.to_string()));
        }
    };

    let mut overage_micro: Option<i64> = None;
    let settled = match usage_from_json(&bytes) {
        Some((prompt_tokens, completion_tokens)) => {
            let actual = pricing::actual_cost_micro(prompt_tokens, completion_tokens, price);
            if actual > reserved_micro {
                let overage = actual - reserved_micro;
                overage_micro = Some(overage);
                crate::metrics::Metrics::inc(&state.metrics.budget_overages);
                tracing::warn!(
                    request_id = %request_id,
                    actual_micro = actual,
                    reserved_micro = reserved_micro,
                    overage_micro = overage,
                    "actual cost exceeded reserved estimate (charged actual, flagged overage)"
                );
            }
            match guard.settle(actual, prompt_tokens, completion_tokens).await {
                Ok(_) => true,
                Err(err) => {
                    tracing::error!(error = %err, "failed to settle reservation; not caching response");
                    false
                }
            }
        }
        None => {
            // Provider did not report usage: charge the reservation and flag it.
            match guard.unconfirmed("missing_usage").await {
                Ok(_) => false,
                Err(err) => {
                    tracing::error!(error = %err, "failed to mark missing-usage response unconfirmed");
                    false
                }
            }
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

    let mut response = byte_response(status, &content_type, bytes);
    response
        .headers_mut()
        .insert("x-cache", HeaderValue::from_static(cache_status));
    if let Some(overage) = overage_micro {
        if let Ok(value) = HeaderValue::from_str(&overage.to_string()) {
            response
                .headers_mut()
                .insert("x-budget-overage-micro", value);
        }
    }
    Ok(response)
}

fn validate_request_shape(input: &Value, state: &AppState) -> Result<(), AppError> {
    let Some(messages) = input.get("messages").and_then(Value::as_array) else {
        return Err(AppError::BadRequest(
            "messages must be an array".to_string(),
        ));
    };
    if messages.is_empty() {
        return Err(AppError::BadRequest(
            "messages must not be empty".to_string(),
        ));
    }
    if messages.len() > state.config.max_messages {
        return Err(AppError::BadRequest(format!(
            "messages exceeds MAX_MESSAGES ({})",
            state.config.max_messages
        )));
    }
    if let Some(n) = input.get("n") {
        if !n.is_i64() && !n.is_u64() {
            return Err(AppError::BadRequest("n must be an integer".to_string()));
        }
    }
    for field in ["max_tokens", "max_completion_tokens"] {
        if let Some(v) = input.get(field) {
            if !(v.is_i64() || v.is_u64()) {
                return Err(AppError::BadRequest(format!("{field} must be an integer")));
            }
        }
    }
    Ok(())
}

fn requested_n(input: &Value) -> Result<i64, AppError> {
    let n = input.get("n").and_then(Value::as_i64).unwrap_or(1);
    if n <= 0 {
        return Err(AppError::BadRequest("n must be > 0".to_string()));
    }
    // max_n is enforced via state in caller; keep simple here.
    Ok(n)
}

fn requested_max_tokens(input: &Value, default_max_tokens: i64) -> Result<i64, AppError> {
    let raw = input
        .get("max_completion_tokens")
        .or_else(|| input.get("max_tokens"));
    let value = match raw {
        None => default_max_tokens,
        Some(v) => v.as_i64().ok_or_else(|| {
            AppError::BadRequest("max token field must be an integer".to_string())
        })?,
    };
    if value <= 0 {
        return Err(AppError::BadRequest("max tokens must be > 0".to_string()));
    }
    Ok(value)
}

fn cache_bypass_requested(input: &Value) -> bool {
    // Respect an explicit client-side "no cache" hint in payload metadata.
    // HTTP Cache-Control no-store/no-cache is also honored by the request handler.
    input
        .get("metadata")
        .and_then(|m| m.get("no_cache"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn is_retryable_status(status: u16) -> bool {
    status == 408 || status == 429 || (500..=599).contains(&status)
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
        return body.to_string();
    }
    let mut end = MAX;
    while end > 0 && !body.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &body[..end])
}
