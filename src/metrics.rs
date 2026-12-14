use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use axum::{extract::State, http::HeaderMap, Json};
use serde::Serialize;

use crate::error::AppError;
use crate::state::AppState;
use crate::stats::require_admin;

#[derive(Debug, Default)]
pub struct Metrics {
    pub requests_total: AtomicU64,
    pub requests_streaming: AtomicU64,
    pub requests_non_streaming: AtomicU64,
    pub cache_hits: AtomicU64,
    pub upstream_failures: AtomicU64,
    pub upstream_fallbacks: AtomicU64,
    pub reservations_settled: AtomicU64,
    pub reservations_unconfirmed: AtomicU64,
    pub reservations_released: AtomicU64,
}

impl Metrics {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn inc(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            requests_total: self.requests_total.load(Ordering::Relaxed),
            requests_streaming: self.requests_streaming.load(Ordering::Relaxed),
            requests_non_streaming: self.requests_non_streaming.load(Ordering::Relaxed),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            upstream_failures: self.upstream_failures.load(Ordering::Relaxed),
            upstream_fallbacks: self.upstream_fallbacks.load(Ordering::Relaxed),
            reservations_settled: self.reservations_settled.load(Ordering::Relaxed),
            reservations_unconfirmed: self.reservations_unconfirmed.load(Ordering::Relaxed),
            reservations_released: self.reservations_released.load(Ordering::Relaxed),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct MetricsSnapshot {
    pub requests_total: u64,
    pub requests_streaming: u64,
    pub requests_non_streaming: u64,
    pub cache_hits: u64,
    pub upstream_failures: u64,
    pub upstream_fallbacks: u64,
    pub reservations_settled: u64,
    pub reservations_unconfirmed: u64,
    pub reservations_released: u64,
}

pub async fn metrics_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<MetricsSnapshot>, AppError> {
    require_admin(&state, &headers)?;
    Ok(Json(state.metrics.snapshot()))
}
