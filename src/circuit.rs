use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::Mutex;

const PROBE_LEASE: Duration = Duration::from_secs(30);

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
    half_open_probe_started_at: Option<Instant>,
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
        let now = Instant::now();
        let mut map = self.inner.lock().await;
        let entry = map.entry(provider.to_string()).or_insert(ProviderHealth {
            consecutive_failures: 0,
            open_until: None,
            half_open_probe_in_flight: false,
            half_open_probe_started_at: None,
        });
        if let Some(until) = entry.open_until {
            if now < until {
                return false;
            }
            // Cooldown elapsed: allow one half-open probe. If a previous probe was abandoned
            // (caller cancelled/dropped before recording outcome), reclaim it after a lease.
            if entry.half_open_probe_in_flight {
                let stale = entry
                    .half_open_probe_started_at
                    .map(|started| now.duration_since(started) > PROBE_LEASE)
                    .unwrap_or(true);
                if !stale {
                    return false;
                }
                tracing::warn!(provider, "reclaiming stale half-open circuit probe");
            }
            entry.half_open_probe_in_flight = true;
            entry.half_open_probe_started_at = Some(now);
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
                half_open_probe_started_at: None,
            },
        );
    }

    pub async fn record_failure(&self, provider: &str) {
        if self.failure_threshold == 0 {
            return;
        }
        let now = Instant::now();
        let mut map = self.inner.lock().await;
        let entry = map.entry(provider.to_string()).or_insert(ProviderHealth {
            consecutive_failures: 0,
            open_until: None,
            half_open_probe_in_flight: false,
            half_open_probe_started_at: None,
        });
        entry.consecutive_failures += 1;
        entry.half_open_probe_in_flight = false;
        entry.half_open_probe_started_at = None;
        if entry.consecutive_failures >= self.failure_threshold {
            entry.open_until = Some(now + self.cooldown);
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
                Some(_) => ("closed", 0),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stale_half_open_probe_is_reclaimed() {
        let cb = CircuitBreaker::new(1, Duration::from_millis(10));
        cb.record_failure("p").await;
        tokio::time::sleep(Duration::from_millis(15)).await;
        assert!(cb.allow("p").await, "first probe allowed");
        // Simulate abandoned probe: no record_success/record_failure.
        // Force probe start to be old.
        {
            let mut map = cb.inner.lock().await;
            let h = map.get_mut("p").unwrap();
            h.half_open_probe_started_at = Some(Instant::now() - Duration::from_secs(60));
        }
        assert!(cb.allow("p").await, "stale probe should be reclaimed");
    }

    #[tokio::test]
    async fn half_open_probe_blocks_concurrent_probe() {
        let cb = CircuitBreaker::new(1, Duration::from_millis(10));
        cb.record_failure("p").await;
        tokio::time::sleep(Duration::from_millis(15)).await;
        assert!(cb.allow("p").await);
        assert!(!cb.allow("p").await, "second probe should be blocked");
    }
}
