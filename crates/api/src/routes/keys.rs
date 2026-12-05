//! Scoped `rv_` API key lifecycle routes.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use recompvault_core::models::{ApiKeyInfo, CreateApiKeyRequest, CreateApiKeyResponse};

use crate::auth::{generate_api_key, AuthContext, RequiredCapability};
use crate::error::ApiError;
use crate::AppState;

/// `GET /api/v1/keys`
pub async fn list_keys(
    State(state): State<AppState>,
    auth: AuthContext,
) -> Result<Json<Vec<ApiKeyInfo>>, ApiError> {
    auth.require(RequiredCapability::AccountManage)?;
    let keys = state.store.list_api_keys(&auth.user.id).await?;
    Ok(Json(keys))
}

/// `POST /api/v1/keys`
pub async fn create_key(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<CreateApiKeyRequest>,
) -> Result<(StatusCode, Json<CreateApiKeyResponse>), ApiError> {
    auth.require(RequiredCapability::AccountManage)?;
    let label = req.label.trim();
    if label.is_empty() || label.len() > 100 {
        return Err(ApiError::BadRequest(
            "API key label must be between 1 and 100 characters".to_string(),
        ));
    }
    if req.scopes.is_empty() {
        return Err(ApiError::BadRequest(
            "at least one API key scope is required".to_string(),
        ));
    }

    let (plaintext_token, prefix, key_hash) = generate_api_key();
    let key = state
        .store
        .create_api_key(
            &auth.user.id,
            label,
            &prefix,
            &key_hash,
            &req.scopes,
            req.expires_at,
        )
        .await?;

    Ok((
        StatusCode::CREATED,
        Json(CreateApiKeyResponse {
            key,
            plaintext_token,
        }),
    ))
}

/// `DELETE /api/v1/keys/{id}`
pub async fn revoke_key(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(key_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.require(RequiredCapability::AccountManage)?;
    let revoked = state.store.revoke_api_key(&auth.user.id, &key_id).await?;
    if revoked {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound("API key not found".to_string()))
    }
}
