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

        Ok(Self {
            listen_addr: env::var("LISTEN_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".to_string()),
            upstream_base_url: env::var("UPSTREAM_BASE_URL")
                .unwrap_or_else(|_| "https://api.openai.com".to_string()),
            upstream_api_key,
            request_timeout: Duration::from_secs(120),
        })
    }
}
