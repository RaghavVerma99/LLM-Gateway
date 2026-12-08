use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use reqwest::Client;
use serde_json::Value;
use std::sync::Arc;
use tracing::{error, info};

use crate::config::Config;

#[derive(Clone)]
pub struct AppState {
    pub client: Client,
    pub config: Arc<Config>,
}

pub async fn chat_completions(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Response {
    let stream = payload
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let url = format!(
        "{}/v1/chat/completions",
        state.config.upstream_base_url.trim_end_matches('/')
    );

    info!(stream = stream, url = %url, "proxying chat completion request");

    let upstream = match state
        .client
        .post(&url)
        .bearer_auth(&state.config.upstream_api_key)
        .json(&payload)
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(err) => {
            error!(error = %err, "upstream request failed");
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({
                    "error": {
                        "message": "failed to reach upstream provider",
                        "type": "upstream_error"
                    }
                })),
            )
                .into_response();
        }
    };

    let status = StatusCode::from_u16(upstream.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);

    if stream {
        // Pass through the SSE stream as-is.
        let mut response_headers = HeaderMap::new();
        response_headers.insert(
            "content-type",
            HeaderValue::from_static("text/event-stream"),
        );
        response_headers.insert("cache-control", HeaderValue::from_static("no-cache"));
        response_headers.insert("connection", HeaderValue::from_static("keep-alive"));

        let body = Body::from_stream(upstream.bytes_stream());
        (status, response_headers, body).into_response()
    } else {
        // Pass through the JSON response as-is.
        let content_type = upstream
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/json")
            .to_string();

        match upstream.bytes().await {
            Ok(bytes) => {
                let mut response_headers = HeaderMap::new();
                if let Ok(value) = HeaderValue::from_str(&content_type) {
                    response_headers.insert("content-type", value);
                }
                (status, response_headers, bytes).into_response()
            }
            Err(err) => {
                error!(error = %err, "failed to read upstream response body");
                (
                    StatusCode::BAD_GATEWAY,
                    Json(serde_json::json!({
                        "error": {
                            "message": "failed to read upstream response",
                            "type": "upstream_error"
                        }
                    })),
                )
                    .into_response()
            }
        }
    }
}

fn upstream_error(message: &str) -> Response {
    (
        StatusCode::BAD_GATEWAY,
        Json(serde_json::json!({
            "error": {
                "message": message,
                "type": "upstream_error"
            }
        })),
    )
        .into_response()
}
