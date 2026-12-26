use std::env;
use std::net::SocketAddr;

use llm_gateway::fake::{router, FakeProviderState};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let port: u16 = env::var("FAKE_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(9999);
    let host = env::var("FAKE_HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
    let bind_addr: SocketAddr = format!("{host}:{port}").parse()?;

    let state = FakeProviderState::new();
    let app = router(state);

    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    println!("fake provider listening on {}", bind_addr);

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
