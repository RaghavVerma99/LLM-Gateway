use reqwest::Response;
use serde_json::Value;

use crate::config::ProviderConfig;
use crate::error::AppError;

/// Send a chat completion request to a configured OpenAI-compatible upstream.
pub async fn send(
    client: &reqwest::Client,
    provider: &ProviderConfig,
    payload: &Value,
) -> Result<Response, AppError> {
    let url = format!(
        "{}/v1/chat/completions",
        provider.base_url.trim_end_matches('/')
    );

    client
        .post(&url)
        .bearer_auth(&provider.api_key)
        .timeout(provider.read_timeout)
        .json(payload)
        .send()
        .await
        .map_err(|err| AppError::Upstream(err.to_string()))
}
