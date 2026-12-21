//! Gateway settings: what the dashboard shows and may change.
use axum::extract::State;
use axum::Json;
use serde_json::{json, Map, Value};

use crate::error::AppResult;
use crate::state::AppState;

fn snapshot(state: &AppState) -> Value {
    let settings = &state.settings;
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "bind": settings.bind,
        "data_dir": settings.data_dir.display().to_string(),
        "providers_file": settings.data_dir.join("providers.json").display().to_string(),
        "settings_file": state.prefs.path().display().to_string(),
        "token_required": settings.gateway_token.is_some(),
        // Where a pasted provider key is kept; null: in providers.json, in plain text.
        "key_store": state.registry.key_store(),
        "fields": state.prefs.describe(),
    })
}

pub async fn get_settings(State(state): State<AppState>) -> Json<Value> {
    Json(snapshot(&state))
}

pub async fn patch_settings(
    State(state): State<AppState>,
    Json(patch): Json<Map<String, Value>>,
) -> AppResult<Json<Value>> {
    state.prefs.update(&patch)?;
    Ok(Json(snapshot(&state)))
}
