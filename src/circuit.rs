use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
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
    half_open_probe_in_flight: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CircuitState {
    pub provider: String,
    pub state: &'static str,
    pub consecutive_failures: u32,
    pub cooldown_remaining_ms: u64,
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

    /// Returns true if a request may be attempted. When open cooldown has elapsed,
    /// allows a single half-open probe.
    pub async fn allow(&self, provider: &str) -> bool {
        if self.failure_threshold == 0 {
            return true;
        }
        let mut map = self.inner.lock().await;
        let entry = map.entry(provider.to_string()).or_insert(ProviderHealth {
            consecutive_failures: 0,
            open_until: None,
            half_open_probe_in_flight: false,
        });
        if let Some(until) = entry.open_until {
            if Instant::now() < until {
                return false;
            }
            // Cooldown elapsed: allow one half-open probe.
            if entry.half_open_probe_in_flight {
                return false;
            }
            entry.half_open_probe_in_flight = true;
            return true;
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
                half_open_probe_in_flight: false,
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
            half_open_probe_in_flight: false,
        });
        entry.consecutive_failures += 1;
        entry.half_open_probe_in_flight = false;
        if entry.consecutive_failures >= self.failure_threshold {
            entry.open_until = Some(Instant::now() + self.cooldown);
        }
    }

    pub async fn snapshot(&self) -> Vec<CircuitState> {
        let map = self.inner.lock().await;
        let now = Instant::now();
        let mut out = Vec::with_capacity(map.len());
        for (provider, h) in map.iter() {
            let (state, cooldown_remaining_ms) = match h.open_until {
                Some(until) if now < until => (
                    "open",
                    (until - now).as_millis().min(u64::MAX as u128) as u64,
                ),
                Some(_) if h.half_open_probe_in_flight => ("half_open", 0),
                Some(_) => ("half_open", 0),
                None => ("closed", 0),
            };
            out.push(CircuitState {
                provider: provider.clone(),
                state,
                consecutive_failures: h.consecutive_failures,
                cooldown_remaining_ms,
            });
        }
        out.sort_by(|a, b| a.provider.cmp(&b.provider));
        out
    }
}
