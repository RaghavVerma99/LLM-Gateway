use std::sync::Arc;

use crate::circuit::CircuitBreaker;
use crate::config::{Config, ProviderConfig};
use crate::metrics::Metrics;
use crate::store::Stores;

#[derive(Clone)]
pub struct ProviderRuntime {
    pub config: ProviderConfig,
    pub client: reqwest::Client,
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub providers: Arc<Vec<ProviderRuntime>>,
    pub metrics: Arc<Metrics>,
    pub circuit: CircuitBreaker,
    /// Present when the gateway is configured with storage.
    /// `None` in `AUTH_MODE=off` local/dev/test mode.
    pub stores: Option<Arc<Stores>>,
}

impl AppState {
    pub fn primary_provider(&self) -> &ProviderRuntime {
        &self.providers[0]
    }
}
