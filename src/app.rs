use axum::{
    extract::{DefaultBodyLimit, State},
    http::HeaderName,
    middleware,
    routing::{get, post},
    Router,
};
use tower_http::{
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    trace::TraceLayer,
};

use crate::api::chat::chat_completions;
use crate::auth;
use crate::demo::demo_page;
use crate::error::AppError;
use crate::metrics::metrics_handler;
use crate::state::AppState;
use crate::stats::{stats_handler, stats_page};

pub fn build_router(state: AppState) -> Router {
    let request_id_header = HeaderName::from_static("x-request-id");

    // Health endpoints stay public; probes must not need an API key.
    let mut public = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/metrics", get(metrics_handler))
        .route("/dashboard", get(stats_page))
        .route("/stats", get(stats_handler));

    if state.config.demo_enabled {
        public = public.route("/demo", get(demo_page));
    }

    let protected = Router::new()
        .route("/v1/chat/completions", post(chat_completions))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::middleware,
        ));

    public
        .merge(protected)
        .layer(DefaultBodyLimit::max(state.config.max_body_bytes))
        .layer(PropagateRequestIdLayer::new(request_id_header.clone()))
        .layer(SetRequestIdLayer::new(request_id_header, MakeRequestUuid))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}

async fn readyz(State(state): State<AppState>) -> Result<&'static str, AppError> {
    if let Some(stores) = &state.stores {
        sqlx::query("SELECT 1")
            .execute(&stores.pg)
            .await
            .map_err(|err| AppError::ServiceUnavailable(format!("postgres readiness: {err}")))?;

        let mut redis = stores.redis.clone();
        let _: String = redis::cmd("PING")
            .query_async(&mut redis)
            .await
            .map_err(|err| AppError::ServiceUnavailable(format!("redis readiness: {err}")))?;
    }

    Ok("ready")
}
