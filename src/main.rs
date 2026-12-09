use std::sync::Arc;

use tracing::info;
use tracing_subscriber::EnvFilter;

use llm_gateway::app::build_router;
use llm_gateway::config::Config;
use llm_gateway::state::AppState;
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

    let client = reqwest::Client::builder()
        .connect_timeout(config.connect_timeout)
        // Per-read timeout: SSE generations can run for minutes, so a total
        // request timeout would wrongly kill healthy streams.
        .read_timeout(config.read_timeout)
        .build()?;

    let state = AppState {
        client,
        config: config.clone(),
        stores: stores.map(Arc::new),
    };

    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(&config.listen_addr).await?;
    info!(
        addr = %config.listen_addr,
        upstream = %config.upstream_base_url,
        read_timeout_secs = config.read_timeout.as_secs(),
        auth_mode = ?config.auth_mode,
        "llm-gateway listening"
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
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
