//! Authentication, Argon2id password hashing, HS256 JWTs, and scoped `rv_` API keys.

use std::time::{SystemTime, UNIX_EPOCH};

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::FromRequestParts;
use axum::http::header::{AUTHORIZATION, HeaderName};
use axum::http::request::Parts;
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use rand::RngCore;
use recompvault_core::models::{ApiKeyScope, UserProfile, UserRole};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::ApiError;
use crate::AppState;

const X_API_KEY_HEADER: HeaderName = HeaderName::from_static("x-api-key");

/// Claims encoded in RecompVault HS256 session JWTs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JwtClaims {
    pub sub: String,
    pub username: String,
    pub role: UserRole,
    pub iat: u64,
    pub exp: u64,
}

/// Fine-grained capabilities enforced on API routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequiredCapability {
    Admin,
    AccountManage,
    SyncRead,
    SyncWrite,
    TrophyVaultExport,
}

/// Authenticated caller context extracted from either a JWT or a scoped `rv_` API key.
#[derive(Debug, Clone)]
pub struct AuthContext {
    pub user: UserProfile,
    pub is_jwt: bool,
    pub scopes: Option<Vec<ApiKeyScope>>,
    pub api_key_id: Option<String>,
}

impl AuthContext {
    /// Verifies that the caller holds `capability`, returning `403 Forbidden` otherwise.
    pub fn require(&self, capability: RequiredCapability) -> Result<(), ApiError> {
        if self.is_jwt {
            if capability == RequiredCapability::Admin && self.user.role != UserRole::Admin {
                return Err(ApiError::Forbidden("administrator role required".to_string()));
            }
            return Ok(());
        }

        let scopes = self.scopes.as_deref().unwrap_or(&[]);
        let allowed = match capability {
            RequiredCapability::Admin => false,
            RequiredCapability::AccountManage => scopes.contains(&ApiKeyScope::Full),
            RequiredCapability::SyncWrite => {
                scopes.contains(&ApiKeyScope::Full) || scopes.contains(&ApiKeyScope::SyncOnly)
            }
            RequiredCapability::SyncRead => {
                scopes.contains(&ApiKeyScope::Full)
                    || scopes.contains(&ApiKeyScope::SyncOnly)
                    || scopes.contains(&ApiKeyScope::ReadOnly)
            }
            RequiredCapability::TrophyVaultExport => {
                scopes.contains(&ApiKeyScope::Full)
                    || scopes.contains(&ApiKeyScope::ReadOnly)
                    || scopes.contains(&ApiKeyScope::TrophyVaultExport)
            }
        };

        if allowed {
            Ok(())
        } else {
            Err(ApiError::Forbidden(
                "API key lacks required scope for this endpoint".to_string(),
            ))
        }
    }
}

impl FromRequestParts<AppState> for AuthContext {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token = extract_token_from_parts(parts)?;

        if token.starts_with("rv_") {
            let key_hash = hash_api_key(token);
            let Some((record, user)) = state.store.lookup_api_key_auth(&key_hash).await? else {
                return Err(ApiError::Unauthorized("invalid API key".to_string()));
            };

            if record.revoked {
                return Err(ApiError::Unauthorized("API key has been revoked".to_string()));
            }
            if let Some(exp) = record.expires_at {
                if now_epoch_u64() >= exp {
                    return Err(ApiError::Unauthorized("API key has expired".to_string()));
                }
            }

            let _ = state.store.touch_api_key(&record.id).await;

            return Ok(Self {
                user,
                is_jwt: false,
                scopes: Some(record.scopes),
                api_key_id: Some(record.id),
            });
        }

        let claims = verify_jwt(token, &state.config.jwt_secret)?;
        let Some(user) = state.store.get_user_by_id(&claims.sub).await? else {
            return Err(ApiError::Unauthorized(
                "session user no longer exists".to_string(),
            ));
        };

        Ok(Self {
            user,
            is_jwt: true,
            scopes: None,
            api_key_id: None,
        })
    }
}

fn extract_token_from_parts(parts: &Parts) -> Result<&str, ApiError> {
    if let Some(auth_hdr) = parts.headers.get(AUTHORIZATION) {
        let raw = auth_hdr
            .to_str()
            .map_err(|_| ApiError::Unauthorized("invalid Authorization header".to_string()))?;
        let trimmed = raw.trim();
        if let Some(bearer) = trimmed
            .strip_prefix("Bearer ")
            .or_else(|| trimmed.strip_prefix("bearer "))
        {
            let tok = bearer.trim();
            if !tok.is_empty() {
                return Ok(tok);
            }
        }
    }

    if let Some(api_hdr) = parts.headers.get(&X_API_KEY_HEADER) {
        let tok = api_hdr
            .to_str()
            .map_err(|_| ApiError::Unauthorized("invalid X-API-Key header".to_string()))?
            .trim();
        if !tok.is_empty() {
            return Ok(tok);
        }
    }

    Err(ApiError::Unauthorized(
        "missing bearer token or API key".to_string(),
    ))
}

/// Hashes a plaintext password using Argon2id with a fresh random salt.
pub fn hash_password(password: &str) -> Result<String, ApiError> {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    argon2
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| ApiError::Internal(format!("password hashing failed: {e}")))
}

/// Verifies a plaintext password against a stored Argon2id PHC hash string.
pub fn verify_password(password: &str, stored_hash: &str) -> Result<bool, ApiError> {
    let parsed = PasswordHash::new(stored_hash)
        .map_err(|e| ApiError::Internal(format!("stored password hash invalid: {e}")))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

/// Signs an HS256 JWT for `user` and returns `(token, expires_at_epoch_secs)`.
pub fn sign_jwt(
    user: &UserProfile,
    secret: &str,
    ttl_seconds: u64,
) -> Result<(String, u64), ApiError> {
    let iat = now_epoch_u64();
    let exp = iat.saturating_add(ttl_seconds);
    let claims = JwtClaims {
        sub: user.id.clone(),
        username: user.username.clone(),
        role: user.role,
        iat,
        exp,
    };
    let token = encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| ApiError::Internal(format!("JWT signing failed: {e}")))?;
    Ok((token, exp))
}

/// Validates an HS256 JWT and returns its decoded [`JwtClaims`].
pub fn verify_jwt(token: &str, secret: &str) -> Result<JwtClaims, ApiError> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_exp = true;
    validation.leeway = 5;
    let data = decode::<JwtClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )
    .map_err(|_| ApiError::Unauthorized("invalid or expired session token".to_string()))?;
    Ok(data.claims)
}

/// Generates a new `rv_<hex>` API key returning `(plaintext_token, prefix, sha256_hex)`.
pub fn generate_api_key() -> (String, String, String) {
    let mut random_bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut random_bytes);
    let plaintext = format!("rv_{}", hex::encode(random_bytes));
    let prefix = plaintext.chars().take(12).collect();
    let hash = hash_api_key(&plaintext);
    (plaintext, prefix, hash)
}

/// Computes lowercase hex SHA-256 of an API key token.
pub fn hash_api_key(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub fn now_epoch_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
