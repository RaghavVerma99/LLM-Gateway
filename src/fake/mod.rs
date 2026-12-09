use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FakeFailure {
    #[default]
    Ok,
    #[serde(rename = "error")]
    Error {
        #[serde(default)]
        message: String,
    },
    #[serde(rename = "midstream")]
    Midstream,
}

impl FakeFailure {
    pub fn reset() -> Self {
        Self::Ok
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct AdminRequest {
    #[serde(default)]
    pub mode: String,
}

#[derive(Clone, Debug, Default)]
pub struct FakeProviderState {
    failure: Arc<Mutex<FakeFailure>>,
}

impl FakeProviderState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current(&self) -> FakeFailure {
        self.failure.lock().unwrap().clone()
    }

    pub fn set(&self, failure: FakeFailure) {
        *self.failure.lock().unwrap() = failure;
    }
}

pub async fn health() -> &'static str {
    "ok"
}

pub async fn set_failure(
    State(state): State<FakeProviderState>,
    Json(req): Json<AdminRequest>,
) -> Response {
    let failure = fake_failure_from(&req.mode);
    state.set(failure.clone());
    (
        StatusCode::OK,
        Json(serde_json::json!({ "ok": true, "mode": admin_mode_key(&failure) })),
    )
        .into_response()
}

pub async fn reset(State(state): State<FakeProviderState>) -> Response {
    state.set(FakeFailure::reset());
    (
        StatusCode::OK,
        Json(serde_json::json!({ "ok": true, "mode": "ok" })),
    )
        .into_response()
}

pub async fn chat_completions(
    State(state): State<FakeProviderState>,
    axum::Json(payload): axum::Json<serde_json::Value>,
) -> Response {
    let stream = payload
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let failure = state.current();

    match failure {
        FakeFailure::Error { message } => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "error": {
                    "message": if message.is_empty() { "fake provider failure".to_string() } else { message },
                    "type": "fake_error",
                    "code": "fake_provider_error"
                }
            })),
        )
            .into_response(),
        FakeFailure::Midstream => {
            if stream {
                let mut headers = HeaderMap::new();
                headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream"),
                );
                headers.insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("no-cache"),
                );
                (
                    StatusCode::OK,
                    headers,
                    "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".to_string(),
                )
                    .into_response()
            } else {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({
                        "error": { "message": "fake failure midstream", "type": "fake_error" }
                    })),
                )
                    .into_response()
            }
        }
        FakeFailure::Ok => {
            if stream {
                let body = concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Hello from the fake provider\"}}]}\n\n",
                    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
                    "data: [DONE]\n\n",
                );
                let mut headers = HeaderMap::new();
                headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream"),
                );
                headers.insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("no-cache"),
                );
                (StatusCode::OK, headers, body.to_string()).into_response()
            } else {
                (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "id": "chatcmpl-fake",
                        "object": "chat.completion",
                        "created": 0,
                        "model": "fake-model",
                        "choices": [{
                            "index": 0,
                            "message": { "role": "assistant", "content": "Hello from the fake provider" },
                            "finish_reason": "stop"
                        }],
                        "usage": { "prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5 }
                    })),
                )
                    .into_response()
            }
        }
    }
}

fn fake_failure_from(mode: &str) -> FakeFailure {
    match mode {
        "error" => FakeFailure::Error {
            message: "fake provider failure".to_string(),
        },
        "midstream" => FakeFailure::Midstream,
        _ => FakeFailure::Ok,
    }
}

fn admin_mode_key(mode: &FakeFailure) -> &'static str {
    match mode {
        FakeFailure::Ok => "ok",
        FakeFailure::Error { .. } => "error",
        FakeFailure::Midstream => "midstream",
    }
}

pub fn router(state: FakeProviderState) -> Router {
    Router::new()
        .route("/healthz", axum::routing::get(health))
        .route(
            "/v1/chat/completions",
            axum::routing::post(chat_completions),
        )
        .route("/__admin/failure", axum::routing::post(set_failure))
        .route("/__admin/reset", axum::routing::post(reset))
        .with_state(state)
}
