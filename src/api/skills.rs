//! The saved skill library: skills a harness stores once and then passes to
//! jobs by name. Not `/skill`, which serves the gateway's own operator skill.
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::skills::{normalize, Skill, SkillIn, SkillInfo};
use crate::state::AppState;

fn info(skill: &Skill) -> SkillInfo {
    SkillInfo {
        name: skill.name.clone(),
        description: skill.description.clone(),
        bytes: skill.content.len(),
        source: None,
        updated_at: None,
    }
}

/// `POST /skills`: save a skill (201 when new, 200 when it replaced one).
pub async fn save(
    State(state): State<AppState>,
    Json(input): Json<SkillIn>,
) -> AppResult<(StatusCode, Json<SkillInfo>)> {
    let skill = normalize(input).map_err(AppError::BadRequest)?;
    let is_new = state.skills.put(&skill)?;
    let status = if is_new { StatusCode::CREATED } else { StatusCode::OK };
    Ok((status, Json(info(&skill))))
}

/// `GET /skills`: every saved skill, without its text.
pub async fn list(State(state): State<AppState>) -> AppResult<Json<Vec<SkillInfo>>> {
    Ok(Json(state.skills.list()?))
}

/// `GET /skills/{name}`: one saved skill, text included.
pub async fn get_one(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> AppResult<Json<Skill>> {
    state
        .skills
        .get(&name)?
        .map(Json)
        .ok_or_else(|| AppError::NotFound(format!("no saved skill named '{name}'")))
}

/// `DELETE /skills/{name}`.
pub async fn delete_one(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> AppResult<Json<Value>> {
    if state.skills.remove(&name)? {
        Ok(Json(json!({ "deleted": name })))
    } else {
        Err(AppError::NotFound(format!("no saved skill named '{name}'")))
    }
}
