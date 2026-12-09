use reqwest::Response;
use serde_json::Value;

use crate::config::Config;
use crate::error::AppError;

/// Send a chat completion request to the configured OpenAI-compatible upstream.
pub async fn send(
    client: &reqwest::Client,
    config: &Config,
    payload: &Value,
) -> Result<Response, AppError> {
    let url = format!(
        "{}/v1/chat/completions",
        config.upstream_base_url.trim_end_matches('/')
    );

    client
        .post(&url)
        .bearer_auth(&config.upstream_api_key)
        .json(payload)
        .send()
        .await
        .map_err(|err| AppError::Upstream(err.to_string()))
}
