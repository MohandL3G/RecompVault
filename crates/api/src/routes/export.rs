//! TrophyVault export endpoint.

use axum::extract::State;
use axum::Json;
use recompvault_core::models::TrophyVaultExportResponse;

use crate::auth::{AuthContext, RequiredCapability};
use crate::error::ApiError;
use crate::AppState;

/// `GET /api/v1/export/trophyvault`
pub async fn export_trophyvault(
    State(state): State<AppState>,
    auth: AuthContext,
) -> Result<Json<TrophyVaultExportResponse>, ApiError> {
    auth.require(RequiredCapability::TrophyVaultExport)?;
    let export = state.store.export_trophyvault(&auth.user.id).await?;
    Ok(Json(export))
}
