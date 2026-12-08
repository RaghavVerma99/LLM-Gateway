use std::env;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Config {
    pub listen_addr: String,
    pub upstream_base_url: String,
    pub upstream_api_key: String,
    pub request_timeout: Duration,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let upstream_api_key = env::var("UPSTREAM_API_KEY")
            .map_err(|_| anyhow::anyhow!("UPSTREAM_API_KEY is required"))?;
        if upstream_api_key.trim().is_empty() {
            anyhow::bail!("UPSTREAM_API_KEY must not be empty");
        }

        let upstream_base_url = env::var("UPSTREAM_BASE_URL")
            .unwrap_or_else(|_| "https://api.openai.com".to_string());
        let upstream_base_url = normalize_base_url(&upstream_base_url);

        let timeout_secs: u64 = env::var("UPSTREAM_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(120);

        Ok(Self {
            listen_addr: env::var("LISTEN_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".to_string()),
            upstream_base_url,
            upstream_api_key,
            request_timeout: Duration::from_secs(timeout_secs),
        })
    }
}

/// Normalize the provider base URL.
///
/// Accepts common forms:
/// - https://api.openai.com
/// - https://api.openai.com/
/// - https://api.openai.com/v1
/// - https://api.openai.com/v1/
/// - https://api.openai.com/v1/chat/completions
fn normalize_base_url(input: &str) -> String {
    let trimmed = input.trim().trim_end_matches('/').to_string();
    let without_endpoint = trimmed
        .strip_suffix("/v1/chat/completions")
        .unwrap_or(&trimmed);
    let without_v1 = without_endpoint.strip_suffix("/v1").unwrap_or(without_endpoint);
    without_v1.trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::normalize_base_url;

    #[test]
    fn normalizes_common_base_url_forms() {
        let cases = [
            "https://api.openai.com",
            "https://api.openai.com/",
            "https://api.openai.com/v1",
            "https://api.openai.com/v1/",
            "https://api.openai.com/v1/chat/completions",
            "https://api.openai.com/v1/chat/completions/",
        ];
        for input in cases {
            assert_eq!(normalize_base_url(input), "https://api.openai.com", "input={input}");
        }
    }

    #[test]
    fn preserves_non_openai_prefix_paths() {
        assert_eq!(
            normalize_base_url("https://example.com/proxy/v1"),
            "https://example.com/proxy"
        );
    }
}
