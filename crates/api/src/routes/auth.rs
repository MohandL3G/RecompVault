//! Authentication, initial admin bootstrap, admin user creation, and profile routes.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use recompvault_core::models::{
    AuthSessionResponse, LoginRequest, RegisterRequest, UserProfile, UserRole,
};
use serde::{Deserialize, Serialize};

use crate::auth::{hash_password, sign_jwt, verify_password, AuthContext, RequiredCapability};
use crate::error::ApiError;
use crate::AppState;

/// Response returned by `GET /api/v1/auth/status`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthStatusResponse {
    pub needs_setup: bool,
    pub allow_registration: bool,
}

/// Request payload for `POST /api/v1/admin/users`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminCreateUserRequest {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub role: Option<UserRole>,
}

/// Profile and storage summary returned by `GET /api/v1/me`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MeResponse {
    #[serde(flatten)]
    pub user: UserProfile,
    pub used_bytes: u64,
    pub snapshot_count: u64,
}

fn validate_credentials(username: &str, password: &str) -> Result<String, ApiError> {
    let trimmed = username.trim();
    if trimmed.len() < 2 || trimmed.len() > 64 {
        return Err(ApiError::BadRequest(
            "username must be between 2 and 64 characters".to_string(),
        ));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(ApiError::BadRequest(
            "username may only contain ASCII letters, digits, '_', '-', or '.'".to_string(),
        ));
    }
    if password.len() < 8 {
        return Err(ApiError::BadRequest(
            "password must be at least 8 characters".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// `GET /api/v1/auth/status`
pub async fn auth_status(State(state): State<AppState>) -> Result<Json<AuthStatusResponse>, ApiError> {
    let count = state.store.count_users().await?;
    Ok(Json(AuthStatusResponse {
        needs_setup: count == 0,
        allow_registration: state.config.allow_registration,
    }))
}

/// `POST /api/v1/auth/register`
pub async fn register(
    State(state): State<AppState>,
    Json(req): Json<RegisterRequest>,
) -> Result<(StatusCode, Json<AuthSessionResponse>), ApiError> {
    let username = validate_credentials(&req.username, &req.password)?;
    let password_hash = hash_password(&req.password)?;

    let user = state
        .store
        .create_user(
            &username,
            &password_hash,
            UserRole::Member,
            state.config.allow_registration,
            true,
        )
        .await?;

    let (token, expires_at) = sign_jwt(
        &user,
        &state.config.jwt_secret,
        state.config.jwt_ttl_seconds,
    )?;

    Ok((
        StatusCode::CREATED,
        Json(AuthSessionResponse {
            token,
            expires_at,
            user,
        }),
    ))
}

/// `POST /api/v1/auth/login`
pub async fn login(
    State(state): State<AppState>,
    Json(req): Json<LoginRequest>,
) -> Result<Json<AuthSessionResponse>, ApiError> {
    let username = req.username.trim();
    if username.is_empty() || req.password.is_empty() {
        return Err(ApiError::Unauthorized(
            "invalid username or password".to_string(),
        ));
    }

    let Some((user, stored_hash)) = state.store.find_user_for_login(username).await? else {
        return Err(ApiError::Unauthorized(
            "invalid username or password".to_string(),
        ));
    };

    if !verify_password(&req.password, &stored_hash)? {
        return Err(ApiError::Unauthorized(
            "invalid username or password".to_string(),
        ));
    }

    let (token, expires_at) = sign_jwt(
        &user,
        &state.config.jwt_secret,
        state.config.jwt_ttl_seconds,
    )?;

    Ok(Json(AuthSessionResponse {
        token,
        expires_at,
        user,
    }))
}

/// `POST /api/v1/admin/users`
pub async fn admin_create_user(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<AdminCreateUserRequest>,
) -> Result<(StatusCode, Json<UserProfile>), ApiError> {
    auth.require(RequiredCapability::Admin)?;
    let username = validate_credentials(&req.username, &req.password)?;
    let password_hash = hash_password(&req.password)?;
    let role = req.role.unwrap_or(UserRole::Member);

    let user = state
        .store
        .create_user(&username, &password_hash, role, true, false)
        .await?;

    Ok((StatusCode::CREATED, Json(user)))
}

/// `GET /api/v1/me`
pub async fn me(
    State(state): State<AppState>,
    auth: AuthContext,
) -> Result<Json<MeResponse>, ApiError> {
    let (used_bytes, snapshot_count) = state.store.get_user_storage_stats(&auth.user.id).await?;
    Ok(Json(MeResponse {
        user: auth.user,
        used_bytes,
        snapshot_count,
    }))
}
