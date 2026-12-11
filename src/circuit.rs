use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

#[derive(Clone, Debug)]
pub struct CircuitBreaker {
    inner: Arc<Mutex<HashMap<String, ProviderHealth>>>,
    failure_threshold: u32,
    cooldown: Duration,
}

#[derive(Debug, Clone)]
struct ProviderHealth {
    consecutive_failures: u32,
    open_until: Option<Instant>,
}

impl CircuitBreaker {
    pub fn new(failure_threshold: u32, cooldown: Duration) -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            failure_threshold,
            cooldown,
        }
    }

    pub fn disabled() -> Self {
        Self::new(0, Duration::from_secs(0))
    }

    pub async fn allow(&self, provider: &str) -> bool {
        if self.failure_threshold == 0 {
            return true;
        }
        let mut map = self.inner.lock().await;
        let entry = map.entry(provider.to_string()).or_insert(ProviderHealth {
            consecutive_failures: 0,
            open_until: None,
        });
        if let Some(until) = entry.open_until {
            if Instant::now() < until {
                return false;
            }
            entry.open_until = None;
            entry.consecutive_failures = 0;
        }
        true
    }

    pub async fn record_success(&self, provider: &str) {
        if self.failure_threshold == 0 {
            return;
        }
        let mut map = self.inner.lock().await;
        map.insert(
            provider.to_string(),
            ProviderHealth {
                consecutive_failures: 0,
                open_until: None,
            },
        );
    }

    pub async fn record_failure(&self, provider: &str) {
        if self.failure_threshold == 0 {
            return;
        }
        let mut map = self.inner.lock().await;
        let entry = map.entry(provider.to_string()).or_insert(ProviderHealth {
            consecutive_failures: 0,
            open_until: None,
        });
        entry.consecutive_failures += 1;
        if entry.consecutive_failures >= self.failure_threshold {
            entry.open_until = Some(Instant::now() + self.cooldown);
        }
    }
}
