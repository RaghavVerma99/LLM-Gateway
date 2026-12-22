use std::sync::Arc;

use tracing::info;
use tracing_subscriber::EnvFilter;

use llm_gateway::app::build_router;
use llm_gateway::budget::ledger::Ledger;
use llm_gateway::circuit::CircuitBreaker;
use llm_gateway::config::Config;
use llm_gateway::metrics::Metrics;
use llm_gateway::state::{AppState, ProviderRuntime};
use llm_gateway::store;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Arc::new(Config::from_env()?);

    let stores = store::connect(&config).await?;
    if let Some(stores) = &stores {
        store::migrate(stores).await?;
    }

    let mut providers = Vec::with_capacity(config.providers.len());
    for provider in &config.providers {
        let client = reqwest::Client::builder()
            .connect_timeout(provider.connect_timeout)
            // Per-read timeout: SSE generations can run for minutes, so a total
            // request timeout would wrongly kill healthy streams.
            .read_timeout(provider.read_timeout)
            .build()?;
        providers.push(ProviderRuntime {
            config: provider.clone(),
            client,
        });
    }

    let circuit = CircuitBreaker::new(
        config.circuit_breaker_failure_threshold,
        config.circuit_breaker_cooldown,
    );

    let state = AppState {
        providers: Arc::new(providers),
        metrics: Metrics::new(),
        circuit,
        config: config.clone(),
        stores: stores.map(Arc::new),
        active_reservations: Arc::new(tokio::sync::Mutex::new(std::collections::HashSet::new())),
    };

    spawn_stale_reservation_reaper(state.clone());

    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(&config.listen_addr).await?;
    info!(
        addr = %config.listen_addr,
        primary_upstream = %config.primary_provider().base_url,
        providers = config.providers.len(),
        auth_mode = ?config.auth_mode,
        "llm-gateway listening"
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

fn spawn_stale_reservation_reaper(state: AppState) {
    let Some(stores) = state.stores.clone() else {
        return;
    };
    let interval = state.config.stale_reservation_reaper_interval;
    let max_age = state.config.stale_reservation_max_age;
    let active_reservations = state.active_reservations.clone();
    if interval.as_secs() == 0 || max_age.as_secs() == 0 {
        return;
    }

    tokio::spawn(async move {
        let ledger = Ledger::new(stores.pg.clone());
        let mut ticker = tokio::time::interval(interval);
        loop {
            ticker.tick().await;
            let exclude = active_reservations.lock().await.clone();
            match ledger
                .reap_stale_reserved(max_age.as_secs() as i64, &exclude)
                .await
            {
                Ok(0) => {}
                Ok(n) => tracing::warn!(reaped = n, "reaped stale reserved reservations"),
                Err(err) => tracing::error!(error = %err, "stale reservation reaper failed"),
            }
        }
    });
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to install SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }

    info!("shutdown signal received");
}
