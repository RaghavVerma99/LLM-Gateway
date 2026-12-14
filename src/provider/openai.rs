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

    // Do NOT use reqwest::RequestBuilder::timeout() here: that is a total request
    // deadline (including body streaming). The client is configured with connect/read
    // timeouts so long SSE streams remain healthy as long as chunks keep arriving.
    client
        .post(&url)
        .bearer_auth(&provider.api_key)
        .json(payload)
        .send()
        .await
        .map_err(|err| AppError::Upstream(err.to_string()))
}
