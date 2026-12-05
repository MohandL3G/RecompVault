//! Tracked game library routes.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use recompvault_core::models::{GameEntry, UpsertGameRequest};

use crate::auth::{AuthContext, RequiredCapability};
use crate::error::ApiError;
use crate::AppState;

/// Validates a game slug for safe DB storage and S3 object key paths.
pub fn validate_slug(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(ApiError::BadRequest(
            "game slug must be between 1 and 128 characters".to_string(),
        ));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(ApiError::BadRequest(
            "game slug may only contain ASCII letters, digits, '-', or '_'".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// `GET /api/v1/games`
pub async fn list_games(
    State(state): State<AppState>,
    auth: AuthContext,
) -> Result<Json<Vec<GameEntry>>, ApiError> {
    auth.require(RequiredCapability::SyncRead)?;
    let games = state.store.list_games(&auth.user.id).await?;
    Ok(Json(games))
}

/// `POST /api/v1/games`
pub async fn upsert_game(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<UpsertGameRequest>,
) -> Result<Json<GameEntry>, ApiError> {
    auth.require(RequiredCapability::SyncWrite)?;
    let slug = validate_slug(&req.slug)?;
    if req.title.trim().is_empty() || req.platform.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "game title and platform must not be empty".to_string(),
        ));
    }
    let clean = UpsertGameRequest {
        slug,
        title: req.title.trim().to_string(),
        platform: req.platform.trim().to_string(),
        cover_url: req.cover_url.filter(|s| !s.trim().is_empty()),
        save_path_template: req.save_path_template.filter(|s| !s.trim().is_empty()),
    };
    let entry = state.store.upsert_game(&auth.user.id, &clean).await?;
    Ok(Json(entry))
}

/// `GET /api/v1/games/{slug}`
pub async fn get_game(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(slug): Path<String>,
) -> Result<Json<GameEntry>, ApiError> {
    auth.require(RequiredCapability::SyncRead)?;
    let slug = validate_slug(&slug)?;
    let Some(entry) = state.store.get_game(&auth.user.id, &slug).await? else {
        return Err(ApiError::NotFound("game not found".to_string()));
    };
    Ok(Json(entry))
}

/// `DELETE /api/v1/games/{slug}`
pub async fn delete_game(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(slug): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.require(RequiredCapability::SyncWrite)?;
    let slug = validate_slug(&slug)?;
    let Some(object_keys) = state.store.delete_game(&auth.user.id, &slug).await? else {
        return Err(ApiError::NotFound("game not found".to_string()));
    };

    if let Some(s3) = &state.s3 {
        for key in object_keys {
            if let Err(err) = s3.delete_object(&key).await {
                tracing::warn!(object_key = %key, error = %err, "failed to clean up deleted game save object");
            }
        }
    }

    Ok(StatusCode::NO_CONTENT)
}
