//! Server entry point: settings, state, HTTP API on 127.0.0.1:8077.
use subagent_gateway::api;
use subagent_gateway::config::Settings;
use subagent_gateway::state::AppState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let settings = Settings::from_env();
    let bind = settings.bind.clone();
    let state = AppState::new(settings)?;
    let app = api::router(state);

    let listener = tokio::net::TcpListener::bind(&bind).await?;
    println!("subagent-gateway listening on http://{bind}");
    axum::serve(listener, app).await?;
    Ok(())
}
