use std::sync::Arc;

use anyhow::Context;
use open_inspect_self_hosted_control::{
    actor::SessionManager,
    config::{Config, SandboxProviderKind},
    db::Database,
    http::{AppState, build_router},
    sandbox::{AwGatewaySandboxProvider, MockSandboxProvider, SandboxProvider},
    secrets::SecretCipher,
};
use tokio::net::TcpListener;
use tower_http::{cors::CorsLayer, trace::TraceLayer};
use tracing_subscriber::{EnvFilter, fmt};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let config = Config::from_env()?;
    let database = Database::open(&config.database_path)?;

    let provider: Arc<dyn SandboxProvider> = match config.sandbox_provider {
        SandboxProviderKind::Mock => Arc::new(MockSandboxProvider::default()),
        SandboxProviderKind::AwGateway => Arc::new(AwGatewaySandboxProvider::new(
            config
                .aw_gateway_url
                .clone()
                .context("OI_AW_GATEWAY_URL is required for aw-gateway provider")?,
            config.aw_gateway_target.clone(),
            config.aw_gateway_token.clone(),
        )),
    };

    let secret_cipher = config.secret_key.map(SecretCipher::new);
    let sessions = SessionManager::new(database.clone(), provider, secret_cipher.clone());
    let state = AppState {
        config,
        database,
        sessions,
        secret_cipher,
    };

    let addr = state.config.addr;
    let router = build_router(state)
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http());

    let listener = TcpListener::bind(&addr).await?;
    tracing::info!(addr = %addr, "self-hosted control plane listening");
    axum::serve(listener, router).await?;
    Ok(())
}
