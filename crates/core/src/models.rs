//! Shared API, sync, authentication, and TrophyVault export DTOs for RecompVault.

use serde::{Deserialize, Serialize};

/// Current schema version for [`TrophyVaultExportResponse`].
pub const TROPHYVAULT_EXPORT_SCHEMA_VERSION: u32 = 1;

/// Response payload exported by RecompVault for TrophyVault ingestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrophyVaultExportResponse {
    /// Schema version (currently `1`).
    pub schema_version: u32,
    /// Origin identifier (e.g., `"recompvault"`).
    pub source: String,
    /// Unix epoch timestamp in seconds when this export was generated.
    pub exported_at: u64,
    /// Per-game playtime and achievement summary entries.
    pub games: Vec<TrophyVaultGameItem>,
}

/// Single game item within [`TrophyVaultExportResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrophyVaultGameItem {
    /// Stable kebab-case game identifier.
    pub slug: String,
    /// Human-readable game title.
    pub title: String,
    /// Platform or port tag (e.g., `"recomp"`, `"n64-recomp"`, `"pc-port"`).
    pub platform: String,
    /// Cumulative tracked playtime in minutes.
    pub playtime_minutes: u64,
    /// Unix epoch timestamp in seconds of the most recent recorded play session.
    pub last_played: Option<u64>,
    /// Total number of recorded play sessions.
    pub session_count: u64,
    /// Number of unlocked achievements (`0` until Recomp Achievements integration lands).
    pub unlocked: u32,
    /// Total number of achievements (`0` until Recomp Achievements integration lands).
    pub total: u32,
    /// Optional cover artwork URL.
    pub cover_url: Option<String>,
}

/// Role assigned to a RecompVault user account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserRole {
    Admin,
    Member,
}

/// Publicly safe representation of an authenticated user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfile {
    pub id: String,
    pub username: String,
    pub role: UserRole,
    pub created_at: u64,
}

/// Credentials submitted to `POST /api/auth/login`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

/// Account registration payload submitted to `POST /api/auth/register`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub invite_code: Option<String>,
}

/// Authenticated session response returned after login or registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthSessionResponse {
    pub token: String,
    pub expires_at: u64,
    pub user: UserProfile,
}

/// Registered client device metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub os: String,
    pub arch: String,
    pub created_at: u64,
    pub last_seen_at: Option<u64>,
}

/// Payload for registering or updating a desktop device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterDeviceRequest {
    pub name: String,
    pub os: String,
    pub arch: String,
}

/// Permission scopes assignable to a RecompVault API key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiKeyScope {
    Full,
    SyncOnly,
    ReadOnly,
    TrophyVaultExport,
}

/// Non-secret metadata for an issued API key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeyInfo {
    pub id: String,
    pub label: String,
    pub prefix: String,
    pub scopes: Vec<ApiKeyScope>,
    pub created_at: u64,
    pub last_used_at: Option<u64>,
    pub expires_at: Option<u64>,
    pub revoked: bool,
}

/// Request payload for minting a new API key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateApiKeyRequest {
    pub label: String,
    pub scopes: Vec<ApiKeyScope>,
    #[serde(default)]
    pub expires_at: Option<u64>,
}

/// Response returned once when a new API key is created (includes plaintext secret once).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateApiKeyResponse {
    pub key: ApiKeyInfo,
    pub plaintext_token: String,
}

/// Metadata describing an uploaded cloud save snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveSnapshotInfo {
    pub snapshot_id: String,
    pub game_slug: String,
    pub device_id: String,
    pub device_name: Option<String>,
    pub content_hash: String,
    pub size_bytes: u64,
    pub file_count: u32,
    pub created_at: u64,
    pub notes: Option<String>,
    pub object_key: Option<String>,
}

/// Library game summary shared between the API server and desktop client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameEntry {
    pub slug: String,
    pub title: String,
    pub platform: String,
    pub playtime_minutes: u64,
    pub last_played: Option<u64>,
    pub session_count: u64,
    pub cover_url: Option<String>,
    pub save_path_template: Option<String>,
    pub latest_snapshot: Option<SaveSnapshotInfo>,
}

/// Request payload to create or update a tracked game entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertGameRequest {
    pub slug: String,
    pub title: String,
    pub platform: String,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub save_path_template: Option<String>,
}

fn default_session_count_delta() -> u64 {
    1
}

/// Playtime telemetry push submitted when a game session finishes or checkpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaytimePushRequest {
    pub game_slug: String,
    #[serde(default)]
    pub device_id: Option<String>,
    /// Incremental minutes played in this session or checkpoint.
    pub delta_minutes: u64,
    /// Optional monotonic client-known total minutes; server enforces `MAX(existing + delta, total)`.
    #[serde(default)]
    pub total_minutes: Option<u64>,
    /// Number of sessions to add (defaults to `1`).
    #[serde(default = "default_session_count_delta")]
    pub session_count_delta: u64,
    /// Unix epoch timestamp in seconds when the session ended/occurred.
    pub played_at: u64,
    /// Optional game title used when auto-registering an unknown game slug.
    #[serde(default)]
    pub title: Option<String>,
    /// Optional platform tag used when auto-registering an unknown game slug.
    #[serde(default)]
    pub platform: Option<String>,
}

/// Server acknowledgement after recording playtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaytimePushResponse {
    pub game_slug: String,
    pub playtime_minutes: u64,
    pub session_count: u64,
    pub last_played: Option<u64>,
}

/// Metadata accompanying a save archive upload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveUploadMetadata {
    pub game_slug: String,
    pub device_id: String,
    pub content_hash: String,
    #[serde(default)]
    pub base_snapshot_id: Option<String>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub notes: Option<String>,
}

/// User resolution choice when local and cloud save states diverge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictDecision {
    /// Overwrite cloud save state with the local save archive.
    KeepLocal,
    /// Back up local saves and restore the latest cloud snapshot.
    UseCloud,
    /// Preserve local saves in a local backup/branch and pull cloud state.
    KeepBoth,
    /// Abort or defer synchronization without mutating local or cloud state.
    Skip,
}

/// High-level save sync state between a local save directory and the latest cloud snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncStatus {
    UpToDate,
    UploadNeeded,
    DownloadNeeded,
    Conflict,
}

/// Detailed conflict descriptor returned when local and cloud hashes diverge unexpectedly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncConflictInfo {
    pub game_slug: String,
    pub local_hash: String,
    pub cloud_snapshot: SaveSnapshotInfo,
    pub reason: String,
}

/// Health check response returned by `GET /api/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
}

/// Standard JSON error payload returned by the API server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiErrorResponse {
    pub error: String,
    #[serde(default)]
    pub code: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trophyvault_export_round_trip() {
        let payload = TrophyVaultExportResponse {
            schema_version: TROPHYVAULT_EXPORT_SCHEMA_VERSION,
            source: "recompvault".to_string(),
            exported_at: 1_764_900_000,
            games: vec![TrophyVaultGameItem {
                slug: "majoras-mask-recomp".to_string(),
                title: "The Legend of Zelda: Majora's Mask Recompiled".to_string(),
                platform: "n64-recomp".to_string(),
                playtime_minutes: 412,
                last_played: Some(1_764_899_500),
                session_count: 14,
                unlocked: 0,
                total: 0,
                cover_url: Some("https://example.invalid/mm.png".to_string()),
            }],
        };

        let json = serde_json::to_string(&payload).expect("serialize export");
        let parsed: TrophyVaultExportResponse =
            serde_json::from_str(&json).expect("deserialize export");
        assert_eq!(parsed, payload);
    }

    #[test]
    fn playtime_push_defaults_session_delta() {
        let json = r#"{
            "game_slug": "zelda64recomp",
            "delta_minutes": 25,
            "played_at": 1764900100
        }"#;
        let req: PlaytimePushRequest = serde_json::from_str(json).expect("parse request");
        assert_eq!(req.session_count_delta, 1);
        assert_eq!(req.device_id, None);
        assert_eq!(req.total_minutes, None);
    }

    #[test]
    fn conflict_decision_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&ConflictDecision::KeepLocal).unwrap(),
            "\"keep_local\""
        );
        assert_eq!(
            serde_json::to_string(&ConflictDecision::UseCloud).unwrap(),
            "\"use_cloud\""
        );
        assert_eq!(
            serde_json::to_string(&ConflictDecision::KeepBoth).unwrap(),
            "\"keep_both\""
        );
        assert_eq!(
            serde_json::to_string(&ConflictDecision::Skip).unwrap(),
            "\"skip\""
        );
    }
}
