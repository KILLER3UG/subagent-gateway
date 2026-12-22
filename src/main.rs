//! Server entry point: settings, state, HTTP API on 127.0.0.1:8077.
use std::sync::atomic::Ordering;

use subagent_gateway::api;
use subagent_gateway::config::Settings;
use subagent_gateway::state::AppState;

async fn shutdown_signal(state: AppState) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
    tracing::info!("shutdown signal received, cancelling active jobs");
    if let Ok(running) = state.running.lock() {
        for run in running.values() {
            run.cancel.store(true, Ordering::Relaxed);
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let settings = Settings::from_env();
    // Auto-install/sync the built-in operator skill globally for all detected harnesses
    // (Claude Code, Codex, Antigravity/Gemini, OpenCode, Cursor) unless disabled.
    let auto_skill = std::env::var("SUBAGENT_AUTO_INSTALL_SKILL")
        .map(|v| !(v == "0" || v.eq_ignore_ascii_case("false")))
        .unwrap_or(true);
    if auto_skill {
        match subagent_gateway::skill::install_global(false) {
            Ok(paths) => tracing::info!(
                "global skill '{}' synced to {} harness location(s)",
                subagent_gateway::skill::SKILL_NAME,
                paths.len()
            ),
            Err(error) => tracing::warn!("could not auto-install global skill: {error}"),
        }
    }
    let bind = settings.bind.clone();
    let state = AppState::new(settings)?;
    let app = api::router(state.clone());

    let listener = tokio::net::TcpListener::bind(&bind).await?;
    println!("subagent-gateway listening on http://{bind}");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(state.clone()))
        .await?;

    // Give cancelled jobs up to 5 seconds to kill child processes and flush state.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !state
        .running
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Ok(())
}
