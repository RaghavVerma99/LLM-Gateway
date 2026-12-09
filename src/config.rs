use std::env;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthMode {
    /// Require a valid gateway-issued API key on every request.
    Required,
    /// Skip authentication, rate limits and budgets. Intended only for
    /// local development, tests and the public fake-provider demo.
    Disabled,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub listen_addr: String,

    // Upstream provider
    pub upstream_base_url: String,
    pub upstream_api_key: String,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,

    // HTTP limits
    pub max_body_bytes: usize,

    // Gateway behaviour
    pub auth_mode: AuthMode,
    pub default_max_tokens: i64,

    // Storage (required when auth_mode = Required)
    pub database_url: Option<String>,
    pub redis_url: Option<String>,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let upstream_api_key = env::var("UPSTREAM_API_KEY")
            .map_err(|_| anyhow::anyhow!("UPSTREAM_API_KEY is required"))?;
        if upstream_api_key.trim().is_empty() {
            anyhow::bail!("UPSTREAM_API_KEY must not be empty");
        }

        let upstream_base_url =
            env::var("UPSTREAM_BASE_URL").unwrap_or_else(|_| "https://api.openai.com".to_string());
        let upstream_base_url = normalize_base_url(&upstream_base_url);

        let auth_mode = match env::var("AUTH_MODE").as_deref() {
            Ok("required") | Err(_) => AuthMode::Required,
            Ok("off") | Ok("disabled") => AuthMode::Disabled,
            Ok(other) => anyhow::bail!("AUTH_MODE must be 'required' or 'off', got {other:?}"),
        };

        let database_url = env::var("DATABASE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let redis_url = env::var("REDIS_URL").ok().filter(|v| !v.trim().is_empty());

        if auth_mode == AuthMode::Required {
            if database_url.is_none() {
                anyhow::bail!("DATABASE_URL is required when AUTH_MODE=required");
            }
            if redis_url.is_none() {
                anyhow::bail!("REDIS_URL is required when AUTH_MODE=required");
            }
        }

        Ok(Self {
            listen_addr: env::var("LISTEN_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".to_string()),
            upstream_base_url,
            upstream_api_key,
            connect_timeout: Duration::from_secs(env_parsed("UPSTREAM_CONNECT_TIMEOUT_SECS", 10)),
            read_timeout: Duration::from_secs(env_parsed("UPSTREAM_READ_TIMEOUT_SECS", 60)),
            max_body_bytes: env_parsed("MAX_BODY_BYTES", 10 * 1024 * 1024),
            auth_mode,
            default_max_tokens: env_parsed("DEFAULT_MAX_TOKENS", 1024),
            database_url,
            redis_url,
        })
    }
}

fn env_parsed<T>(key: &str, default: T) -> T
where
    T: std::str::FromStr,
{
    env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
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
    let without_v1 = without_endpoint
        .strip_suffix("/v1")
        .unwrap_or(without_endpoint);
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
            assert_eq!(
                normalize_base_url(input),
                "https://api.openai.com",
                "input={input}"
            );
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
