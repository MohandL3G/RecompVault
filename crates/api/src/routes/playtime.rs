//! Playtime telemetry push and summary routes.

use axum::extract::State;
use axum::Json;
use recompvault_core::models::{PlaytimePushRequest, PlaytimePushResponse};

use crate::auth::{AuthContext, RequiredCapability};
use crate::error::ApiError;
use crate::routes::games::validate_slug;
use crate::AppState;

/// `POST /api/v1/playtime`
pub async fn push_playtime(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(mut req): Json<PlaytimePushRequest>,
) -> Result<Json<PlaytimePushResponse>, ApiError> {
    auth.require(RequiredCapability::SyncWrite)?;
    req.game_slug = validate_slug(&req.game_slug)?;
    let summary = state.store.record_playtime(&auth.user.id, &req).await?;
    Ok(Json(summary))
}

/// `GET /api/v1/playtime`
pub async fn list_playtime(
    State(state): State<AppState>,
    auth: AuthContext,
) -> Result<Json<Vec<PlaytimePushResponse>>, ApiError> {
    auth.require(RequiredCapability::SyncRead)?;
    let entries = state.store.list_playtime(&auth.user.id).await?;
    Ok(Json(entries))
}
