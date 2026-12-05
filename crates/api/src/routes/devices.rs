//! Registered device management routes.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use recompvault_core::models::{DeviceInfo, RegisterDeviceRequest};

use crate::auth::{AuthContext, RequiredCapability};
use crate::error::ApiError;
use crate::AppState;

/// `GET /api/v1/devices`
pub async fn list_devices(
    State(state): State<AppState>,
    auth: AuthContext,
) -> Result<Json<Vec<DeviceInfo>>, ApiError> {
    auth.require(RequiredCapability::SyncRead)?;
    let devices = state.store.list_devices(&auth.user.id).await?;
    Ok(Json(devices))
}

/// `POST /api/v1/devices`
pub async fn register_device(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<RegisterDeviceRequest>,
) -> Result<(StatusCode, Json<DeviceInfo>), ApiError> {
    auth.require(RequiredCapability::SyncWrite)?;
    if req.name.trim().is_empty() || req.os.trim().is_empty() || req.arch.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "device name, os, and arch must not be empty".to_string(),
        ));
    }

    let clean = RegisterDeviceRequest {
        name: req.name.trim().to_string(),
        os: req.os.trim().to_string(),
        arch: req.arch.trim().to_string(),
    };
    let device = state.store.create_device(&auth.user.id, &clean).await?;
    Ok((StatusCode::CREATED, Json(device)))
}

/// `DELETE /api/v1/devices/{id}`
pub async fn delete_device(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(device_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.require(RequiredCapability::SyncWrite)?;
    let removed = state.store.delete_device(&auth.user.id, &device_id).await?;
    if removed {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound("device not found".to_string()))
    }
}
