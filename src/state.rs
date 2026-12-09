use std::sync::Arc;

use crate::config::Config;
use crate::store::Stores;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub client: reqwest::Client,
    /// Present when the gateway is configured with storage.
    /// `None` in `AUTH_MODE=off` local/dev/test mode.
    pub stores: Option<Arc<Stores>>,
}
