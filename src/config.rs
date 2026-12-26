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
pub struct ProviderConfig {
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub listen_addr: String,

    /// Ordered provider chain. The first is primary; remaining are fallbacks.
    pub providers: Vec<ProviderConfig>,

    // HTTP limits
    pub max_body_bytes: usize,

    // Gateway behaviour
    pub auth_mode: AuthMode,
    pub default_max_tokens: i64,
    pub max_tokens_cap: i64,
    pub max_n: i64,
    pub max_messages: usize,

    // Cache (non-streaming only)
    pub cache_enabled: bool,
    pub cache_ttl: Duration,

    // Reliability
    pub retry_max_attempts: usize,
    pub circuit_breaker_failure_threshold: u32,
    pub circuit_breaker_cooldown: Duration,

    // Stale reservation reaper (crash safety)
    pub stale_reservation_reaper_interval: Duration,
    pub stale_reservation_max_age: Duration,

    // Admin/ops surface
    pub admin_token: Option<String>,
    pub allow_insecure_admin: bool,
    pub demo_enabled: bool,

    // Storage (required when auth_mode = Required)
    pub database_url: Option<String>,
    pub redis_url: Option<String>,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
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

        let providers = providers_from_env()?;
        if providers.is_empty() {
            anyhow::bail!("at least one upstream provider must be configured");
        }

        let cache_enabled = parse_bool_env("CACHE_ENABLED", false)?;
        let retry_max_attempts: usize = env_parsed("RETRY_MAX_ATTEMPTS", 2)?;
        if retry_max_attempts == 0 {
            anyhow::bail!("RETRY_MAX_ATTEMPTS must be >= 1");
        }
        let default_max_tokens: i64 = env_parsed("DEFAULT_MAX_TOKENS", 1024)?;
        if default_max_tokens <= 0 {
            anyhow::bail!("DEFAULT_MAX_TOKENS must be > 0");
        }
        let max_tokens_cap: i64 = env_parsed("MAX_TOKENS_CAP", 8192)?;
        if max_tokens_cap <= 0 {
            anyhow::bail!("MAX_TOKENS_CAP must be > 0");
        }
        if default_max_tokens > max_tokens_cap {
            anyhow::bail!("DEFAULT_MAX_TOKENS must be <= MAX_TOKENS_CAP");
        }
        let max_n: i64 = env_parsed("MAX_N", 10)?;
        if max_n <= 0 {
            anyhow::bail!("MAX_N must be > 0");
        }
        let max_messages: usize = env_parsed("MAX_MESSAGES", 256)?;
        if max_messages == 0 {
            anyhow::bail!("MAX_MESSAGES must be > 0");
        }
        let max_body_bytes: usize = env_parsed("MAX_BODY_BYTES", 10 * 1024 * 1024)?;
        if max_body_bytes == 0 {
            anyhow::bail!("MAX_BODY_BYTES must be > 0");
        }
        let cache_ttl_secs: u64 = env_parsed("CACHE_TTL_SECS", 300)?;
        if cache_enabled && cache_ttl_secs == 0 {
            anyhow::bail!("CACHE_TTL_SECS must be > 0 when CACHE_ENABLED=true");
        }
        let allow_insecure_admin = parse_bool_env("ALLOW_INSECURE_ADMIN", false)?;
        let demo_enabled = parse_bool_env("DEMO_ENABLED", auth_mode == AuthMode::Disabled)?;
        let admin_token = env::var("ADMIN_TOKEN")
            .ok()
            .filter(|v| !v.trim().is_empty());
        if auth_mode == AuthMode::Required && admin_token.is_none() && !allow_insecure_admin {
            anyhow::bail!(
                "ADMIN_TOKEN is required when AUTH_MODE=required (set ALLOW_INSECURE_ADMIN=true only for local dev)"
            );
        }

        Ok(Self {
            listen_addr: env::var("LISTEN_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".to_string()),
            providers,
            max_body_bytes,
            auth_mode,
            default_max_tokens,
            max_tokens_cap,
            max_n,
            max_messages,
            cache_enabled,
            cache_ttl: Duration::from_secs(cache_ttl_secs),
            retry_max_attempts,
            circuit_breaker_failure_threshold: env_parsed("CIRCUIT_BREAKER_FAILURE_THRESHOLD", 3)?,
            circuit_breaker_cooldown: Duration::from_secs(env_parsed(
                "CIRCUIT_BREAKER_COOLDOWN_SECS",
                15,
            )?),
            stale_reservation_reaper_interval: Duration::from_secs(env_parsed(
                "STALE_RESERVATION_REAPER_INTERVAL_SECS",
                60,
            )?),
            stale_reservation_max_age: Duration::from_secs(env_parsed(
                "STALE_RESERVATION_MAX_AGE_SECS",
                300,
            )?),
            admin_token,
            allow_insecure_admin,
            demo_enabled,
            database_url,
            redis_url,
        })
    }

    pub fn primary_provider(&self) -> &ProviderConfig {
        &self.providers[0]
    }
}

fn providers_from_env() -> anyhow::Result<Vec<ProviderConfig>> {
    if let Ok(raw) = env::var("PROVIDERS_JSON") {
        if !raw.trim().is_empty() {
            return parse_providers_json(&raw);
        }
    }

    // Backward-compatible single-provider config.
    let upstream_api_key = env::var("UPSTREAM_API_KEY")
        .map_err(|_| anyhow::anyhow!("UPSTREAM_API_KEY is required"))?;
    if upstream_api_key.trim().is_empty() {
        anyhow::bail!("UPSTREAM_API_KEY must not be empty");
    }

    let upstream_base_url =
        env::var("UPSTREAM_BASE_URL").unwrap_or_else(|_| "https://api.openai.com".to_string());
    let upstream_base_url = normalize_base_url(&upstream_base_url);
    let connect_timeout = Duration::from_secs(env_parsed("UPSTREAM_CONNECT_TIMEOUT_SECS", 10)?);
    let read_timeout = Duration::from_secs(env_parsed("UPSTREAM_READ_TIMEOUT_SECS", 60)?);

    let mut providers = vec![ProviderConfig {
        name: env::var("UPSTREAM_NAME").unwrap_or_else(|_| "primary".to_string()),
        base_url: upstream_base_url,
        api_key: upstream_api_key,
        connect_timeout,
        read_timeout,
    }];

    // Optional single fallback via env for simple deployments.
    if let Ok(fallback_url) = env::var("FALLBACK_UPSTREAM_BASE_URL") {
        if !fallback_url.trim().is_empty() {
            let fallback_key = env::var("FALLBACK_UPSTREAM_API_KEY").map_err(|_| {
                anyhow::anyhow!(
                    "FALLBACK_UPSTREAM_API_KEY is required when FALLBACK_UPSTREAM_BASE_URL is set"
                )
            })?;
            if fallback_key.trim().is_empty() {
                anyhow::bail!("FALLBACK_UPSTREAM_API_KEY must not be empty");
            }
            providers.push(ProviderConfig {
                name: env::var("FALLBACK_UPSTREAM_NAME").unwrap_or_else(|_| "fallback".to_string()),
                base_url: normalize_base_url(&fallback_url),
                api_key: fallback_key,
                connect_timeout: Duration::from_secs(env_parsed(
                    "FALLBACK_UPSTREAM_CONNECT_TIMEOUT_SECS",
                    providers[0].connect_timeout.as_secs(),
                )?),
                read_timeout: Duration::from_secs(env_parsed(
                    "FALLBACK_UPSTREAM_READ_TIMEOUT_SECS",
                    providers[0].read_timeout.as_secs(),
                )?),
            });
        }
    }

    Ok(providers)
}

#[derive(serde::Deserialize)]
struct ProviderConfigJson {
    name: String,
    base_url: String,
    api_key: String,
    #[serde(default = "default_connect_timeout_secs")]
    connect_timeout_secs: u64,
    #[serde(default = "default_read_timeout_secs")]
    read_timeout_secs: u64,
}

fn default_connect_timeout_secs() -> u64 {
    10
}
fn default_read_timeout_secs() -> u64 {
    60
}

fn parse_providers_json(raw: &str) -> anyhow::Result<Vec<ProviderConfig>> {
    let items: Vec<ProviderConfigJson> = serde_json::from_str(raw)
        .map_err(|e| anyhow::anyhow!("PROVIDERS_JSON must be a JSON array: {e}"))?;
    if items.is_empty() {
        anyhow::bail!("PROVIDERS_JSON must contain at least one provider");
    }
    let mut providers = Vec::with_capacity(items.len());
    let mut names = std::collections::HashSet::new();
    for (idx, item) in items.into_iter().enumerate() {
        if item.name.trim().is_empty() {
            anyhow::bail!("PROVIDERS_JSON[{idx}].name must not be empty");
        }
        if !names.insert(item.name.clone()) {
            anyhow::bail!(
                "PROVIDERS_JSON contains duplicate provider name {:?}",
                item.name
            );
        }
        if item.api_key.trim().is_empty() {
            anyhow::bail!("PROVIDERS_JSON[{idx}].api_key must not be empty");
        }
        if item.base_url.trim().is_empty() {
            anyhow::bail!("PROVIDERS_JSON[{idx}].base_url must not be empty");
        }
        if item.connect_timeout_secs == 0 || item.read_timeout_secs == 0 {
            anyhow::bail!("PROVIDERS_JSON[{idx}] timeouts must be > 0");
        }
        providers.push(ProviderConfig {
            name: item.name,
            base_url: normalize_base_url(&item.base_url),
            api_key: item.api_key,
            connect_timeout: Duration::from_secs(item.connect_timeout_secs),
            read_timeout: Duration::from_secs(item.read_timeout_secs),
        });
    }
    Ok(providers)
}

fn env_parsed<T>(key: &str, default: T) -> anyhow::Result<T>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    match env::var(key) {
        Ok(v) if !v.trim().is_empty() => v
            .parse::<T>()
            .map_err(|e| anyhow::anyhow!("{key} must be a valid value: {e}")),
        _ => Ok(default),
    }
}

fn parse_bool_env(key: &str, default: bool) -> anyhow::Result<bool> {
    match env::var(key).as_deref() {
        Ok("1") | Ok("true") | Ok("yes") | Ok("on") => Ok(true),
        Ok("0") | Ok("false") | Ok("no") | Ok("off") | Ok("") => Ok(false),
        Err(_) => Ok(default),
        Ok(other) => anyhow::bail!("{key} must be true/false, got {other:?}"),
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
