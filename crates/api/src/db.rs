//! PostgreSQL 18 storage layer (runtime `sqlx` queries, no offline macros) and `VaultStore` trait.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use recompvault_core::models::{
    ApiKeyInfo, ApiKeyScope, DeviceInfo, GameEntry, PlaytimePushRequest, PlaytimePushResponse,
    RegisterDeviceRequest, SaveSnapshotInfo, TrophyVaultExportResponse, TrophyVaultGameItem,
    UpsertGameRequest, UserProfile, UserRole, TROPHYVAULT_EXPORT_SCHEMA_VERSION,
};
use sqlx::postgres::PgPoolOptions;
use sqlx::types::Json;
use sqlx::{PgPool, Row};
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::error::ApiError;

/// Internal API key record returned during authentication lookup.
#[derive(Debug, Clone)]
pub struct ApiKeyAuthRecord {
    pub id: String,
    pub scopes: Vec<ApiKeyScope>,
    pub expires_at: Option<u64>,
    pub revoked: bool,
}

/// Abstract persistence boundary so handlers can run against PostgreSQL 18 or an in-memory test store.
#[async_trait]
pub trait VaultStore: Send + Sync {
    async fn count_users(&self) -> Result<u64, ApiError>;

    async fn create_user(
        &self,
        username: &str,
        password_hash: &str,
        requested_role: UserRole,
        allow_registration: bool,
        bootstrap_first_admin: bool,
    ) -> Result<UserProfile, ApiError>;

    async fn find_user_for_login(
        &self,
        username: &str,
    ) -> Result<Option<(UserProfile, String)>, ApiError>;

    async fn get_user_by_id(&self, user_id: &str) -> Result<Option<UserProfile>, ApiError>;

    async fn get_user_storage_stats(&self, user_id: &str) -> Result<(u64, u64), ApiError>;

    async fn list_devices(&self, user_id: &str) -> Result<Vec<DeviceInfo>, ApiError>;

    async fn create_device(
        &self,
        user_id: &str,
        req: &RegisterDeviceRequest,
    ) -> Result<DeviceInfo, ApiError>;

    async fn delete_device(&self, user_id: &str, device_id: &str) -> Result<bool, ApiError>;

    async fn touch_device(&self, user_id: &str, device_id: &str) -> Result<(), ApiError>;

    async fn list_api_keys(&self, user_id: &str) -> Result<Vec<ApiKeyInfo>, ApiError>;

    async fn create_api_key(
        &self,
        user_id: &str,
        label: &str,
        prefix: &str,
        key_hash: &str,
        scopes: &[ApiKeyScope],
        expires_at: Option<u64>,
    ) -> Result<ApiKeyInfo, ApiError>;

    async fn revoke_api_key(&self, user_id: &str, key_id: &str) -> Result<bool, ApiError>;

    async fn lookup_api_key_auth(
        &self,
        key_hash: &str,
    ) -> Result<Option<(ApiKeyAuthRecord, UserProfile)>, ApiError>;

    async fn touch_api_key(&self, key_id: &str) -> Result<(), ApiError>;

    async fn list_games(&self, user_id: &str) -> Result<Vec<GameEntry>, ApiError>;

    async fn get_game(&self, user_id: &str, slug: &str) -> Result<Option<GameEntry>, ApiError>;

    async fn upsert_game(
        &self,
        user_id: &str,
        req: &UpsertGameRequest,
    ) -> Result<GameEntry, ApiError>;

    async fn delete_game(
        &self,
        user_id: &str,
        slug: &str,
    ) -> Result<Option<Vec<String>>, ApiError>;

    async fn record_playtime(
        &self,
        user_id: &str,
        req: &PlaytimePushRequest,
    ) -> Result<PlaytimePushResponse, ApiError>;

    async fn list_playtime(&self, user_id: &str) -> Result<Vec<PlaytimePushResponse>, ApiError>;

    async fn export_trophyvault(
        &self,
        user_id: &str,
    ) -> Result<TrophyVaultExportResponse, ApiError>;

    async fn ensure_game_for_save(&self, user_id: &str, slug: &str) -> Result<String, ApiError>;

    async fn list_save_snapshots(
        &self,
        user_id: &str,
        slug: &str,
    ) -> Result<Vec<SaveSnapshotInfo>, ApiError>;

    async fn get_latest_save_snapshot(
        &self,
        user_id: &str,
        slug: &str,
    ) -> Result<Option<SaveSnapshotInfo>, ApiError>;

    async fn get_save_snapshot(
        &self,
        user_id: &str,
        slug: &str,
        snapshot_id: &str,
    ) -> Result<Option<SaveSnapshotInfo>, ApiError>;

    async fn insert_save_snapshot(
        &self,
        user_id: &str,
        game_id: &str,
        snapshot: &SaveSnapshotInfo,
    ) -> Result<SaveSnapshotInfo, ApiError>;

    async fn delete_save_snapshot(
        &self,
        user_id: &str,
        slug: &str,
        snapshot_id: &str,
    ) -> Result<Option<SaveSnapshotInfo>, ApiError>;
}

/// PostgreSQL 18 backed store using `sqlx` runtime queries.
#[derive(Debug, Clone)]
pub struct PgStore {
    pool: PgPool,
}

impl PgStore {
    /// Connects to PostgreSQL and executes embedded `sqlx` migrations.
    pub async fn connect_and_migrate(database_url: &str) -> Result<Self, sqlx::Error> {
        let pool = PgPoolOptions::new()
            .max_connections(16)
            .connect(database_url)
            .await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self { pool })
    }

    /// Wraps an already-connected pool and runs migrations.
    pub async fn from_pool_and_migrate(pool: PgPool) -> Result<Self, sqlx::Error> {
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self { pool })
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn role_to_str(role: UserRole) -> &'static str {
    match role {
        UserRole::Admin => "admin",
        UserRole::Member => "member",
    }
}

fn str_to_role(raw: &str) -> UserRole {
    if raw.eq_ignore_ascii_case("admin") {
        UserRole::Admin
    } else {
        UserRole::Member
    }
}

fn i64_to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn row_to_snapshot(row: &sqlx::postgres::PgRow) -> SaveSnapshotInfo {
    SaveSnapshotInfo {
        snapshot_id: row.get("id"),
        game_slug: row.get("game_slug"),
        device_id: row.get("device_id"),
        device_name: row.try_get("device_name").ok().flatten(),
        content_hash: row.get("content_hash"),
        size_bytes: i64_to_u64(row.get::<i64, _>("size_bytes")),
        file_count: u32::try_from(row.get::<i32, _>("file_count")).unwrap_or(0),
        created_at: i64_to_u64(row.get::<i64, _>("created_at")),
        notes: row.get("notes"),
        object_key: Some(row.get::<String, _>("object_key")),
    }
}

#[async_trait]
impl VaultStore for PgStore {
    async fn count_users(&self) -> Result<u64, ApiError> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(&self.pool)
            .await?;
        Ok(i64_to_u64(count))
    }

    async fn create_user(
        &self,
        username: &str,
        password_hash: &str,
        requested_role: UserRole,
        allow_registration: bool,
        bootstrap_first_admin: bool,
    ) -> Result<UserProfile, ApiError> {
        let mut tx = self.pool.begin().await?;

        // Serialize user bootstrap checks across concurrent registration calls.
        sqlx::query("SELECT pg_advisory_xact_lock(5932841902)")
            .execute(&mut *tx)
            .await?;

        let existing_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(&mut *tx)
            .await?;

        let effective_role = if bootstrap_first_admin {
            if existing_count == 0 {
                UserRole::Admin
            } else if !allow_registration {
                return Err(ApiError::Forbidden(
                    "registration is disabled; contact an administrator".to_string(),
                ));
            } else {
                UserRole::Member
            }
        } else {
            requested_role
        };

        let id = Uuid::new_v4().to_string();
        let created_at = now_epoch();

        let insert_res = sqlx::query(
            "INSERT INTO users (id, username, password_hash, role, created_at)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&id)
        .bind(username)
        .bind(password_hash)
        .bind(role_to_str(effective_role))
        .bind(created_at)
        .execute(&mut *tx)
        .await;

        if let Err(err) = insert_res {
            return Err(ApiError::from(err));
        }

        tx.commit().await?;

        Ok(UserProfile {
            id,
            username: username.to_string(),
            role: effective_role,
            created_at: i64_to_u64(created_at),
        })
    }

    async fn find_user_for_login(
        &self,
        username: &str,
    ) -> Result<Option<(UserProfile, String)>, ApiError> {
        let row = sqlx::query(
            "SELECT id, username, password_hash, role, created_at
             FROM users
             WHERE LOWER(username) = LOWER($1)",
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(|r| {
            let profile = UserProfile {
                id: r.get("id"),
                username: r.get("username"),
                role: str_to_role(r.get("role")),
                created_at: i64_to_u64(r.get("created_at")),
            };
            let hash: String = r.get("password_hash");
            (profile, hash)
        }))
    }

    async fn get_user_by_id(&self, user_id: &str) -> Result<Option<UserProfile>, ApiError> {
        let row = sqlx::query(
            "SELECT id, username, role, created_at
             FROM users
             WHERE id = $1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(|r| UserProfile {
            id: r.get("id"),
            username: r.get("username"),
            role: str_to_role(r.get("role")),
            created_at: i64_to_u64(r.get("created_at")),
        }))
    }

    async fn get_user_storage_stats(&self, user_id: &str) -> Result<(u64, u64), ApiError> {
        let row = sqlx::query(
            "SELECT
                CAST(COALESCE(SUM(size_bytes), 0) AS BIGINT) AS used_bytes,
                COUNT(*) AS snapshot_count
             FROM save_snapshots
             WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await?;

        let used_bytes: i64 = row.get("used_bytes");
        let snapshot_count: i64 = row.get("snapshot_count");
        Ok((i64_to_u64(used_bytes), i64_to_u64(snapshot_count)))
    }

    async fn list_devices(&self, user_id: &str) -> Result<Vec<DeviceInfo>, ApiError> {
        let rows = sqlx::query(
            "SELECT id, name, os, arch, created_at, last_seen_at
             FROM devices
             WHERE user_id = $1
             ORDER BY created_at DESC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| DeviceInfo {
                id: r.get("id"),
                name: r.get("name"),
                os: r.get("os"),
                arch: r.get("arch"),
                created_at: i64_to_u64(r.get("created_at")),
                last_seen_at: r.get::<Option<i64>, _>("last_seen_at").map(i64_to_u64),
            })
            .collect())
    }

    async fn create_device(
        &self,
        user_id: &str,
        req: &RegisterDeviceRequest,
    ) -> Result<DeviceInfo, ApiError> {
        let id = Uuid::new_v4().to_string();
        let created_at = now_epoch();

        sqlx::query(
            "INSERT INTO devices (id, user_id, name, os, arch, created_at, last_seen_at)
             VALUES ($1, $2, $3, $4, $5, $6, $6)",
        )
        .bind(&id)
        .bind(user_id)
        .bind(&req.name)
        .bind(&req.os)
        .bind(&req.arch)
        .bind(created_at)
        .execute(&self.pool)
        .await?;

        Ok(DeviceInfo {
            id,
            name: req.name.clone(),
            os: req.os.clone(),
            arch: req.arch.clone(),
            created_at: i64_to_u64(created_at),
            last_seen_at: Some(i64_to_u64(created_at)),
        })
    }

    async fn delete_device(&self, user_id: &str, device_id: &str) -> Result<bool, ApiError> {
        let res = sqlx::query("DELETE FROM devices WHERE id = $1 AND user_id = $2")
            .bind(device_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn touch_device(&self, user_id: &str, device_id: &str) -> Result<(), ApiError> {
        let now = now_epoch();
        sqlx::query("UPDATE devices SET last_seen_at = $1 WHERE id = $2 AND user_id = $3")
            .bind(now)
            .bind(device_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn list_api_keys(&self, user_id: &str) -> Result<Vec<ApiKeyInfo>, ApiError> {
        let rows = sqlx::query(
            "SELECT id, label, key_prefix, scopes, created_at, last_used_at, expires_at, revoked
             FROM api_keys
             WHERE user_id = $1
             ORDER BY created_at DESC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let scopes: Json<Vec<ApiKeyScope>> = r.get("scopes");
                ApiKeyInfo {
                    id: r.get("id"),
                    label: r.get("label"),
                    prefix: r.get("key_prefix"),
                    scopes: scopes.0,
                    created_at: i64_to_u64(r.get("created_at")),
                    last_used_at: r.get::<Option<i64>, _>("last_used_at").map(i64_to_u64),
                    expires_at: r.get::<Option<i64>, _>("expires_at").map(i64_to_u64),
                    revoked: r.get("revoked"),
                }
            })
            .collect())
    }

    async fn create_api_key(
        &self,
        user_id: &str,
        label: &str,
        prefix: &str,
        key_hash: &str,
        scopes: &[ApiKeyScope],
        expires_at: Option<u64>,
    ) -> Result<ApiKeyInfo, ApiError> {
        let id = Uuid::new_v4().to_string();
        let created_at = now_epoch();
        let expires_i64 = expires_at.map(|v| v as i64);

        sqlx::query(
            "INSERT INTO api_keys (id, user_id, label, key_prefix, key_hash, scopes, created_at, expires_at, revoked)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, FALSE)",
        )
        .bind(&id)
        .bind(user_id)
        .bind(label)
        .bind(prefix)
        .bind(key_hash)
        .bind(Json(scopes.to_vec()))
        .bind(created_at)
        .bind(expires_i64)
        .execute(&self.pool)
        .await?;

        Ok(ApiKeyInfo {
            id,
            label: label.to_string(),
            prefix: prefix.to_string(),
            scopes: scopes.to_vec(),
            created_at: i64_to_u64(created_at),
            last_used_at: None,
            expires_at,
            revoked: false,
        })
    }

    async fn revoke_api_key(&self, user_id: &str, key_id: &str) -> Result<bool, ApiError> {
        let res = sqlx::query(
            "UPDATE api_keys SET revoked = TRUE WHERE id = $1 AND user_id = $2",
        )
        .bind(key_id)
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn lookup_api_key_auth(
        &self,
        key_hash: &str,
    ) -> Result<Option<(ApiKeyAuthRecord, UserProfile)>, ApiError> {
        let row = sqlx::query(
            "SELECT k.id AS key_id, k.scopes, k.expires_at, k.revoked,
                    u.id AS user_id, u.username, u.role, u.created_at
             FROM api_keys k
             JOIN users u ON u.id = k.user_id
             WHERE k.key_hash = $1",
        )
        .bind(key_hash)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(|r| {
            let scopes: Json<Vec<ApiKeyScope>> = r.get("scopes");
            let key_rec = ApiKeyAuthRecord {
                id: r.get("key_id"),
                scopes: scopes.0,
                expires_at: r.get::<Option<i64>, _>("expires_at").map(i64_to_u64),
                revoked: r.get("revoked"),
            };
            let user = UserProfile {
                id: r.get("user_id"),
                username: r.get("username"),
                role: str_to_role(r.get("role")),
                created_at: i64_to_u64(r.get("created_at")),
            };
            (key_rec, user)
        }))
    }

    async fn touch_api_key(&self, key_id: &str) -> Result<(), ApiError> {
        let now = now_epoch();
        sqlx::query("UPDATE api_keys SET last_used_at = $1 WHERE id = $2")
            .bind(now)
            .bind(key_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn list_games(&self, user_id: &str) -> Result<Vec<GameEntry>, ApiError> {
        let rows = sqlx::query(
            "SELECT g.id, g.slug, g.title, g.platform, g.cover_url, g.save_path_template,
                    CAST(COALESCE(SUM(dgp.total_minutes), 0) AS BIGINT) AS playtime_minutes,
                    CAST(COALESCE(SUM(dgp.session_count), 0) AS BIGINT) AS session_count,
                    MAX(dgp.last_played_at) AS last_played
             FROM games g
             LEFT JOIN device_game_playtime dgp ON dgp.game_id = g.id
             WHERE g.user_id = $1
             GROUP BY g.id
             ORDER BY COALESCE(MAX(dgp.last_played_at), g.created_at) DESC, g.title ASC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;

        let mut games = Vec::with_capacity(rows.len());
        for r in rows {
            let slug: String = r.get("slug");
            let latest_snapshot = self.get_latest_save_snapshot(user_id, &slug).await?;
            games.push(GameEntry {
                slug,
                title: r.get("title"),
                platform: r.get("platform"),
                playtime_minutes: i64_to_u64(r.get("playtime_minutes")),
                last_played: r.get::<Option<i64>, _>("last_played").map(i64_to_u64),
                session_count: i64_to_u64(r.get("session_count")),
                cover_url: r.get("cover_url"),
                save_path_template: r.get("save_path_template"),
                latest_snapshot,
            });
        }
        Ok(games)
    }

    async fn get_game(&self, user_id: &str, slug: &str) -> Result<Option<GameEntry>, ApiError> {
        let row = sqlx::query(
            "SELECT g.slug, g.title, g.platform, g.cover_url, g.save_path_template,
                    CAST(COALESCE(SUM(dgp.total_minutes), 0) AS BIGINT) AS playtime_minutes,
                    CAST(COALESCE(SUM(dgp.session_count), 0) AS BIGINT) AS session_count,
                    MAX(dgp.last_played_at) AS last_played
             FROM games g
             LEFT JOIN device_game_playtime dgp ON dgp.game_id = g.id
             WHERE g.user_id = $1 AND g.slug = $2
             GROUP BY g.id",
        )
        .bind(user_id)
        .bind(slug)
        .fetch_optional(&self.pool)
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };

        let latest_snapshot = self.get_latest_save_snapshot(user_id, slug).await?;
        Ok(Some(GameEntry {
            slug: r.get("slug"),
            title: r.get("title"),
            platform: r.get("platform"),
            playtime_minutes: i64_to_u64(r.get("playtime_minutes")),
            last_played: r.get::<Option<i64>, _>("last_played").map(i64_to_u64),
            session_count: i64_to_u64(r.get("session_count")),
            cover_url: r.get("cover_url"),
            save_path_template: r.get("save_path_template"),
            latest_snapshot,
        }))
    }

    async fn upsert_game(
        &self,
        user_id: &str,
        req: &UpsertGameRequest,
    ) -> Result<GameEntry, ApiError> {
        let id = Uuid::new_v4().to_string();
        let created_at = now_epoch();

        sqlx::query(
            "INSERT INTO games (id, user_id, slug, title, platform, cover_url, save_path_template, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (user_id, slug) DO UPDATE SET
                title = EXCLUDED.title,
                platform = EXCLUDED.platform,
                cover_url = COALESCE(EXCLUDED.cover_url, games.cover_url),
                save_path_template = COALESCE(EXCLUDED.save_path_template, games.save_path_template)",
        )
        .bind(&id)
        .bind(user_id)
        .bind(&req.slug)
        .bind(&req.title)
        .bind(&req.platform)
        .bind(&req.cover_url)
        .bind(&req.save_path_template)
        .bind(created_at)
        .execute(&self.pool)
        .await?;

        self.get_game(user_id, &req.slug)
            .await?
            .ok_or_else(|| ApiError::Internal("upserted game missing".to_string()))
    }

    async fn delete_game(
        &self,
        user_id: &str,
        slug: &str,
    ) -> Result<Option<Vec<String>>, ApiError> {
        let mut tx = self.pool.begin().await?;
        let game_id: Option<String> =
            sqlx::query_scalar("SELECT id FROM games WHERE user_id = $1 AND slug = $2")
                .bind(user_id)
                .bind(slug)
                .fetch_optional(&mut *tx)
                .await?;

        let Some(game_id) = game_id else {
            return Ok(None);
        };

        let keys: Vec<String> =
            sqlx::query_scalar("SELECT object_key FROM save_snapshots WHERE game_id = $1")
                .bind(&game_id)
                .fetch_all(&mut *tx)
                .await?;

        sqlx::query("DELETE FROM games WHERE id = $1 AND user_id = $2")
            .bind(&game_id)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(Some(keys))
    }

    async fn record_playtime(
        &self,
        user_id: &str,
        req: &PlaytimePushRequest,
    ) -> Result<PlaytimePushResponse, ApiError> {
        let mut tx = self.pool.begin().await?;
        let now = now_epoch();

        let auto_title = req
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&req.game_slug);
        let auto_platform = req
            .platform
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("recomp");

        let candidate_game_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO games (id, user_id, slug, title, platform, created_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (user_id, slug) DO NOTHING",
        )
        .bind(&candidate_game_id)
        .bind(user_id)
        .bind(&req.game_slug)
        .bind(auto_title)
        .bind(auto_platform)
        .bind(now)
        .execute(&mut *tx)
        .await?;

        let game_id: String =
            sqlx::query_scalar("SELECT id FROM games WHERE user_id = $1 AND slug = $2")
                .bind(user_id)
                .bind(&req.game_slug)
                .fetch_one(&mut *tx)
                .await?;

        let device_id = req
            .device_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default");

        let delta_i64 = i64::try_from(req.delta_minutes).unwrap_or(i64::MAX);
        let client_total_i64 = req
            .total_minutes
            .map(|v| i64::try_from(v).unwrap_or(i64::MAX))
            .unwrap_or(0);
        let session_delta_i64 = i64::try_from(req.session_count_delta).unwrap_or(1);
        let played_at_i64 = i64::try_from(req.played_at).unwrap_or(now);

        sqlx::query(
            "INSERT INTO device_game_playtime
                (user_id, device_id, game_id, total_minutes, session_count, last_played_at)
             VALUES ($1, $2, $3, GREATEST($4, $5), $6, $7)
             ON CONFLICT (device_id, game_id) DO UPDATE SET
                total_minutes = GREATEST(device_game_playtime.total_minutes + $4, $5),
                session_count = device_game_playtime.session_count + $6,
                last_played_at = GREATEST(COALESCE(device_game_playtime.last_played_at, 0), $7)",
        )
        .bind(user_id)
        .bind(device_id)
        .bind(&game_id)
        .bind(delta_i64)
        .bind(client_total_i64)
        .bind(session_delta_i64)
        .bind(played_at_i64)
        .execute(&mut *tx)
        .await?;

        if delta_i64 > 0 || session_delta_i64 > 0 {
            sqlx::query(
                "INSERT INTO play_sessions
                    (id, user_id, device_id, game_id, played_at, delta_minutes, created_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(user_id)
            .bind(device_id)
            .bind(&game_id)
            .bind(played_at_i64)
            .bind(delta_i64)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }

        let agg = sqlx::query(
            "SELECT
                CAST(COALESCE(SUM(total_minutes), 0) AS BIGINT) AS playtime_minutes,
                CAST(COALESCE(SUM(session_count), 0) AS BIGINT) AS session_count,
                MAX(last_played_at) AS last_played
             FROM device_game_playtime
             WHERE user_id = $1 AND game_id = $2",
        )
        .bind(user_id)
        .bind(&game_id)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;

        if device_id != "default" {
            let _ = self.touch_device(user_id, device_id).await;
        }

        Ok(PlaytimePushResponse {
            game_slug: req.game_slug.clone(),
            playtime_minutes: i64_to_u64(agg.get("playtime_minutes")),
            session_count: i64_to_u64(agg.get("session_count")),
            last_played: agg.get::<Option<i64>, _>("last_played").map(i64_to_u64),
        })
    }

    async fn list_playtime(&self, user_id: &str) -> Result<Vec<PlaytimePushResponse>, ApiError> {
        let rows = sqlx::query(
            "SELECT g.slug AS game_slug,
                    CAST(COALESCE(SUM(dgp.total_minutes), 0) AS BIGINT) AS playtime_minutes,
                    CAST(COALESCE(SUM(dgp.session_count), 0) AS BIGINT) AS session_count,
                    MAX(dgp.last_played_at) AS last_played
             FROM games g
             LEFT JOIN device_game_playtime dgp ON dgp.game_id = g.id
             WHERE g.user_id = $1
             GROUP BY g.id
             ORDER BY COALESCE(MAX(dgp.last_played_at), 0) DESC, g.slug ASC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| PlaytimePushResponse {
                game_slug: r.get("game_slug"),
                playtime_minutes: i64_to_u64(r.get("playtime_minutes")),
                session_count: i64_to_u64(r.get("session_count")),
                last_played: r.get::<Option<i64>, _>("last_played").map(i64_to_u64),
            })
            .collect())
    }

    async fn export_trophyvault(
        &self,
        user_id: &str,
    ) -> Result<TrophyVaultExportResponse, ApiError> {
        let rows = sqlx::query(
            "SELECT g.slug, g.title, g.platform, g.cover_url,
                    CAST(COALESCE(SUM(dgp.total_minutes), 0) AS BIGINT) AS playtime_minutes,
                    CAST(COALESCE(SUM(dgp.session_count), 0) AS BIGINT) AS session_count,
                    MAX(dgp.last_played_at) AS last_played
             FROM games g
             LEFT JOIN device_game_playtime dgp ON dgp.game_id = g.id
             WHERE g.user_id = $1
             GROUP BY g.id
             ORDER BY g.slug ASC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;

        let games = rows
            .into_iter()
            .map(|r| TrophyVaultGameItem {
                slug: r.get("slug"),
                title: r.get("title"),
                platform: r.get("platform"),
                playtime_minutes: i64_to_u64(r.get("playtime_minutes")),
                last_played: r.get::<Option<i64>, _>("last_played").map(i64_to_u64),
                session_count: i64_to_u64(r.get("session_count")),
                unlocked: 0,
                total: 0,
                cover_url: r.get("cover_url"),
            })
            .collect();

        Ok(TrophyVaultExportResponse {
            schema_version: TROPHYVAULT_EXPORT_SCHEMA_VERSION,
            source: "recompvault".to_string(),
            exported_at: i64_to_u64(now_epoch()),
            games,
        })
    }

    async fn ensure_game_for_save(&self, user_id: &str, slug: &str) -> Result<String, ApiError> {
        let now = now_epoch();
        let candidate_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO games (id, user_id, slug, title, platform, created_at)
             VALUES ($1, $2, $3, $4, 'recomp', $5)
             ON CONFLICT (user_id, slug) DO NOTHING",
        )
        .bind(&candidate_id)
        .bind(user_id)
        .bind(slug)
        .bind(slug)
        .bind(now)
        .execute(&self.pool)
        .await?;

        let game_id: String =
            sqlx::query_scalar("SELECT id FROM games WHERE user_id = $1 AND slug = $2")
                .bind(user_id)
                .bind(slug)
                .fetch_one(&self.pool)
                .await?;
        Ok(game_id)
    }

    async fn list_save_snapshots(
        &self,
        user_id: &str,
        slug: &str,
    ) -> Result<Vec<SaveSnapshotInfo>, ApiError> {
        let rows = sqlx::query(
            "SELECT s.id, g.slug AS game_slug, s.device_id, d.name AS device_name,
                    s.content_hash, s.size_bytes, s.file_count, s.object_key, s.notes, s.created_at
             FROM save_snapshots s
             JOIN games g ON g.id = s.game_id
             LEFT JOIN devices d ON d.id = s.device_id AND d.user_id = s.user_id
             WHERE s.user_id = $1 AND g.slug = $2
             ORDER BY s.created_at DESC, s.id DESC",
        )
        .bind(user_id)
        .bind(slug)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows.iter().map(row_to_snapshot).collect())
    }

    async fn get_latest_save_snapshot(
        &self,
        user_id: &str,
        slug: &str,
    ) -> Result<Option<SaveSnapshotInfo>, ApiError> {
        let row = sqlx::query(
            "SELECT s.id, g.slug AS game_slug, s.device_id, d.name AS device_name,
                    s.content_hash, s.size_bytes, s.file_count, s.object_key, s.notes, s.created_at
             FROM save_snapshots s
             JOIN games g ON g.id = s.game_id
             LEFT JOIN devices d ON d.id = s.device_id AND d.user_id = s.user_id
             WHERE s.user_id = $1 AND g.slug = $2
             ORDER BY s.created_at DESC, s.id DESC
             LIMIT 1",
        )
        .bind(user_id)
        .bind(slug)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.as_ref().map(row_to_snapshot))
    }

    async fn get_save_snapshot(
        &self,
        user_id: &str,
        slug: &str,
        snapshot_id: &str,
    ) -> Result<Option<SaveSnapshotInfo>, ApiError> {
        let row = sqlx::query(
            "SELECT s.id, g.slug AS game_slug, s.device_id, d.name AS device_name,
                    s.content_hash, s.size_bytes, s.file_count, s.object_key, s.notes, s.created_at
             FROM save_snapshots s
             JOIN games g ON g.id = s.game_id
             LEFT JOIN devices d ON d.id = s.device_id AND d.user_id = s.user_id
             WHERE s.user_id = $1 AND g.slug = $2 AND s.id = $3",
        )
        .bind(user_id)
        .bind(slug)
        .bind(snapshot_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.as_ref().map(row_to_snapshot))
    }

    async fn insert_save_snapshot(
        &self,
        user_id: &str,
        game_id: &str,
        snapshot: &SaveSnapshotInfo,
    ) -> Result<SaveSnapshotInfo, ApiError> {
        let object_key = snapshot.object_key.clone().unwrap_or_default();
        let size_i64 = i64::try_from(snapshot.size_bytes).unwrap_or(i64::MAX);
        let file_count_i32 = i32::try_from(snapshot.file_count).unwrap_or(i32::MAX);
        let created_i64 = i64::try_from(snapshot.created_at).unwrap_or(0);

        sqlx::query(
            "INSERT INTO save_snapshots
                (id, user_id, game_id, device_id, content_hash, size_bytes, file_count, object_key, notes, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(&snapshot.snapshot_id)
        .bind(user_id)
        .bind(game_id)
        .bind(&snapshot.device_id)
        .bind(&snapshot.content_hash)
        .bind(size_i64)
        .bind(file_count_i32)
        .bind(&object_key)
        .bind(&snapshot.notes)
        .bind(created_i64)
        .execute(&self.pool)
        .await?;

        self.get_save_snapshot(user_id, &snapshot.game_slug, &snapshot.snapshot_id)
            .await?
            .ok_or_else(|| ApiError::Internal("inserted snapshot missing".to_string()))
    }

    async fn delete_save_snapshot(
        &self,
        user_id: &str,
        slug: &str,
        snapshot_id: &str,
    ) -> Result<Option<SaveSnapshotInfo>, ApiError> {
        let existing = self
            .get_save_snapshot(user_id, slug, snapshot_id)
            .await?;
        let Some(snap) = existing else {
            return Ok(None);
        };

        sqlx::query("DELETE FROM save_snapshots WHERE id = $1 AND user_id = $2")
            .bind(snapshot_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;

        Ok(Some(snap))
    }
}

/// Thread-safe in-memory [`VaultStore`] implementation for offline unit and router integration tests.
#[derive(Debug, Default, Clone)]
pub struct InMemoryStore {
    inner: Arc<RwLock<MemoryData>>,
}

#[derive(Debug, Default)]
struct MemoryData {
    seq: u64,
    users: Vec<MemoryUser>,
    devices: Vec<MemoryDevice>,
    api_keys: Vec<MemoryApiKey>,
    games: Vec<MemoryGame>,
    device_playtime: HashMap<(String, String), MemoryPlaytime>,
    snapshots: Vec<MemorySnapshot>,
}

#[derive(Debug, Clone)]
struct MemoryUser {
    profile: UserProfile,
    password_hash: String,
}

#[derive(Debug, Clone)]
struct MemoryDevice {
    user_id: String,
    info: DeviceInfo,
}

#[derive(Debug, Clone)]
struct MemoryApiKey {
    user_id: String,
    key_hash: String,
    info: ApiKeyInfo,
}

#[derive(Debug, Clone)]
struct MemoryGame {
    id: String,
    user_id: String,
    slug: String,
    title: String,
    platform: String,
    cover_url: Option<String>,
    save_path_template: Option<String>,
    created_at: u64,
}

#[derive(Debug, Clone)]
struct MemoryPlaytime {
    user_id: String,
    total_minutes: u64,
    session_count: u64,
    last_played_at: Option<u64>,
}

#[derive(Debug, Clone)]
struct MemorySnapshot {
    order: u64,
    user_id: String,
    game_id: String,
    info: SaveSnapshotInfo,
}

impl InMemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl VaultStore for InMemoryStore {
    async fn count_users(&self) -> Result<u64, ApiError> {
        let guard = self.inner.read().await;
        Ok(guard.users.len() as u64)
    }

    async fn create_user(
        &self,
        username: &str,
        password_hash: &str,
        requested_role: UserRole,
        allow_registration: bool,
        bootstrap_first_admin: bool,
    ) -> Result<UserProfile, ApiError> {
        let mut guard = self.inner.write().await;
        let effective_role = if bootstrap_first_admin {
            if guard.users.is_empty() {
                UserRole::Admin
            } else if !allow_registration {
                return Err(ApiError::Forbidden(
                    "registration is disabled; contact an administrator".to_string(),
                ));
            } else {
                UserRole::Member
            }
        } else {
            requested_role
        };

        if guard
            .users
            .iter()
            .any(|u| u.profile.username.eq_ignore_ascii_case(username))
        {
            return Err(ApiError::Conflict("resource already exists".to_string()));
        }

        let profile = UserProfile {
            id: Uuid::new_v4().to_string(),
            username: username.to_string(),
            role: effective_role,
            created_at: i64_to_u64(now_epoch()),
        };
        guard.users.push(MemoryUser {
            profile: profile.clone(),
            password_hash: password_hash.to_string(),
        });
        Ok(profile)
    }

    async fn find_user_for_login(
        &self,
        username: &str,
    ) -> Result<Option<(UserProfile, String)>, ApiError> {
        let guard = self.inner.read().await;
        Ok(guard
            .users
            .iter()
            .find(|u| u.profile.username.eq_ignore_ascii_case(username))
            .map(|u| (u.profile.clone(), u.password_hash.clone())))
    }

    async fn get_user_by_id(&self, user_id: &str) -> Result<Option<UserProfile>, ApiError> {
        let guard = self.inner.read().await;
        Ok(guard
            .users
            .iter()
            .find(|u| u.profile.id == user_id)
            .map(|u| u.profile.clone()))
    }

    async fn get_user_storage_stats(&self, user_id: &str) -> Result<(u64, u64), ApiError> {
        let guard = self.inner.read().await;
        let mut used = 0u64;
        let mut count = 0u64;
        for snap in &guard.snapshots {
            if snap.user_id == user_id {
                used = used.saturating_add(snap.info.size_bytes);
                count += 1;
            }
        }
        Ok((used, count))
    }

    async fn list_devices(&self, user_id: &str) -> Result<Vec<DeviceInfo>, ApiError> {
        let guard = self.inner.read().await;
        let mut out: Vec<DeviceInfo> = guard
            .devices
            .iter()
            .filter(|d| d.user_id == user_id)
            .map(|d| d.info.clone())
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        Ok(out)
    }

    async fn create_device(
        &self,
        user_id: &str,
        req: &RegisterDeviceRequest,
    ) -> Result<DeviceInfo, ApiError> {
        let mut guard = self.inner.write().await;
        let now = i64_to_u64(now_epoch());
        let info = DeviceInfo {
            id: Uuid::new_v4().to_string(),
            name: req.name.clone(),
            os: req.os.clone(),
            arch: req.arch.clone(),
            created_at: now,
            last_seen_at: Some(now),
        };
        guard.devices.push(MemoryDevice {
            user_id: user_id.to_string(),
            info: info.clone(),
        });
        Ok(info)
    }

    async fn delete_device(&self, user_id: &str, device_id: &str) -> Result<bool, ApiError> {
        let mut guard = self.inner.write().await;
        let before = guard.devices.len();
        guard
            .devices
            .retain(|d| !(d.user_id == user_id && d.info.id == device_id));
        Ok(guard.devices.len() < before)
    }

    async fn touch_device(&self, user_id: &str, device_id: &str) -> Result<(), ApiError> {
        let mut guard = self.inner.write().await;
        let now = i64_to_u64(now_epoch());
        for d in &mut guard.devices {
            if d.user_id == user_id && d.info.id == device_id {
                d.info.last_seen_at = Some(now);
            }
        }
        Ok(())
    }

    async fn list_api_keys(&self, user_id: &str) -> Result<Vec<ApiKeyInfo>, ApiError> {
        let guard = self.inner.read().await;
        let mut out: Vec<ApiKeyInfo> = guard
            .api_keys
            .iter()
            .filter(|k| k.user_id == user_id)
            .map(|k| k.info.clone())
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        Ok(out)
    }

    async fn create_api_key(
        &self,
        user_id: &str,
        label: &str,
        prefix: &str,
        key_hash: &str,
        scopes: &[ApiKeyScope],
        expires_at: Option<u64>,
    ) -> Result<ApiKeyInfo, ApiError> {
        let mut guard = self.inner.write().await;
        let info = ApiKeyInfo {
            id: Uuid::new_v4().to_string(),
            label: label.to_string(),
            prefix: prefix.to_string(),
            scopes: scopes.to_vec(),
            created_at: i64_to_u64(now_epoch()),
            last_used_at: None,
            expires_at,
            revoked: false,
        };
        guard.api_keys.push(MemoryApiKey {
            user_id: user_id.to_string(),
            key_hash: key_hash.to_string(),
            info: info.clone(),
        });
        Ok(info)
    }

    async fn revoke_api_key(&self, user_id: &str, key_id: &str) -> Result<bool, ApiError> {
        let mut guard = self.inner.write().await;
        for k in &mut guard.api_keys {
            if k.user_id == user_id && k.info.id == key_id {
                k.info.revoked = true;
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn lookup_api_key_auth(
        &self,
        key_hash: &str,
    ) -> Result<Option<(ApiKeyAuthRecord, UserProfile)>, ApiError> {
        let guard = self.inner.read().await;
        let Some(k) = guard.api_keys.iter().find(|k| k.key_hash == key_hash) else {
            return Ok(None);
        };
        let Some(u) = guard.users.iter().find(|u| u.profile.id == k.user_id) else {
            return Ok(None);
        };
        Ok(Some((
            ApiKeyAuthRecord {
                id: k.info.id.clone(),
                scopes: k.info.scopes.clone(),
                expires_at: k.info.expires_at,
                revoked: k.info.revoked,
            },
            u.profile.clone(),
        )))
    }

    async fn touch_api_key(&self, key_id: &str) -> Result<(), ApiError> {
        let mut guard = self.inner.write().await;
        let now = i64_to_u64(now_epoch());
        for k in &mut guard.api_keys {
            if k.info.id == key_id {
                k.info.last_used_at = Some(now);
            }
        }
        Ok(())
    }

    async fn list_games(&self, user_id: &str) -> Result<Vec<GameEntry>, ApiError> {
        let guard = self.inner.read().await;
        let mut out = Vec::new();
        for g in guard.games.iter().filter(|g| g.user_id == user_id) {
            out.push(build_memory_game_entry(&guard, g));
        }
        out.sort_by(|a, b| {
            b.last_played
                .unwrap_or(0)
                .cmp(&a.last_played.unwrap_or(0))
                .then_with(|| a.title.cmp(&b.title))
        });
        Ok(out)
    }

    async fn get_game(&self, user_id: &str, slug: &str) -> Result<Option<GameEntry>, ApiError> {
        let guard = self.inner.read().await;
        Ok(guard
            .games
            .iter()
            .find(|g| g.user_id == user_id && g.slug == slug)
            .map(|g| build_memory_game_entry(&guard, g)))
    }

    async fn upsert_game(
        &self,
        user_id: &str,
        req: &UpsertGameRequest,
    ) -> Result<GameEntry, ApiError> {
        let mut guard = self.inner.write().await;
        if let Some(existing) = guard
            .games
            .iter_mut()
            .find(|g| g.user_id == user_id && g.slug == req.slug)
        {
            existing.title = req.title.clone();
            existing.platform = req.platform.clone();
            if req.cover_url.is_some() {
                existing.cover_url = req.cover_url.clone();
            }
            if req.save_path_template.is_some() {
                existing.save_path_template = req.save_path_template.clone();
            }
            let cloned = existing.clone();
            return Ok(build_memory_game_entry(&guard, &cloned));
        }

        let game = MemoryGame {
            id: Uuid::new_v4().to_string(),
            user_id: user_id.to_string(),
            slug: req.slug.clone(),
            title: req.title.clone(),
            platform: req.platform.clone(),
            cover_url: req.cover_url.clone(),
            save_path_template: req.save_path_template.clone(),
            created_at: i64_to_u64(now_epoch()),
        };
        guard.games.push(game.clone());
        Ok(build_memory_game_entry(&guard, &game))
    }

    async fn delete_game(
        &self,
        user_id: &str,
        slug: &str,
    ) -> Result<Option<Vec<String>>, ApiError> {
        let mut guard = self.inner.write().await;
        let Some(pos) = guard
            .games
            .iter()
            .position(|g| g.user_id == user_id && g.slug == slug)
        else {
            return Ok(None);
        };
        let game = guard.games.remove(pos);
        let keys: Vec<String> = guard
            .snapshots
            .iter()
            .filter(|s| s.game_id == game.id)
            .filter_map(|s| s.info.object_key.clone())
            .collect();
        guard.snapshots.retain(|s| s.game_id != game.id);
        guard.device_playtime.retain(|(_, gid), _| gid != &game.id);
        Ok(Some(keys))
    }

    async fn record_playtime(
        &self,
        user_id: &str,
        req: &PlaytimePushRequest,
    ) -> Result<PlaytimePushResponse, ApiError> {
        let mut guard = self.inner.write().await;
        let game_id = if let Some(g) = guard
            .games
            .iter()
            .find(|g| g.user_id == user_id && g.slug == req.game_slug)
        {
            g.id.clone()
        } else {
            let id = Uuid::new_v4().to_string();
            let title = req
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&req.game_slug)
                .to_string();
            let platform = req
                .platform
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("recomp")
                .to_string();
            guard.games.push(MemoryGame {
                id: id.clone(),
                user_id: user_id.to_string(),
                slug: req.game_slug.clone(),
                title,
                platform,
                cover_url: None,
                save_path_template: None,
                created_at: i64_to_u64(now_epoch()),
            });
            id
        };

        let device_id = req
            .device_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string();

        let key = (device_id.clone(), game_id.clone());
        let entry = guard
            .device_playtime
            .entry(key)
            .or_insert_with(|| MemoryPlaytime {
                user_id: user_id.to_string(),
                total_minutes: 0,
                session_count: 0,
                last_played_at: None,
            });
        let added = entry.total_minutes.saturating_add(req.delta_minutes);
        entry.total_minutes = added.max(req.total_minutes.unwrap_or(0));
        entry.session_count = entry.session_count.saturating_add(req.session_count_delta);
        entry.last_played_at = Some(entry.last_played_at.unwrap_or(0).max(req.played_at));

        let now = i64_to_u64(now_epoch());
        if device_id != "default" {
            for d in &mut guard.devices {
                if d.user_id == user_id && d.info.id == device_id {
                    d.info.last_seen_at = Some(now);
                }
            }
        }

        let (total_mins, total_sessions, max_last) = sum_game_playtime(&guard, user_id, &game_id);
        Ok(PlaytimePushResponse {
            game_slug: req.game_slug.clone(),
            playtime_minutes: total_mins,
            session_count: total_sessions,
            last_played: max_last,
        })
    }

    async fn list_playtime(&self, user_id: &str) -> Result<Vec<PlaytimePushResponse>, ApiError> {
        let guard = self.inner.read().await;
        let mut out = Vec::new();
        for g in guard.games.iter().filter(|g| g.user_id == user_id) {
            let (total_mins, total_sessions, max_last) = sum_game_playtime(&guard, user_id, &g.id);
            out.push(PlaytimePushResponse {
                game_slug: g.slug.clone(),
                playtime_minutes: total_mins,
                session_count: total_sessions,
                last_played: max_last,
            });
        }
        out.sort_by(|a, b| {
            b.last_played
                .unwrap_or(0)
                .cmp(&a.last_played.unwrap_or(0))
                .then_with(|| a.game_slug.cmp(&b.game_slug))
        });
        Ok(out)
    }

    async fn export_trophyvault(
        &self,
        user_id: &str,
    ) -> Result<TrophyVaultExportResponse, ApiError> {
        let guard = self.inner.read().await;
        let mut games: Vec<TrophyVaultGameItem> = guard
            .games
            .iter()
            .filter(|g| g.user_id == user_id)
            .map(|g| {
                let (playtime_minutes, session_count, last_played) =
                    sum_game_playtime(&guard, user_id, &g.id);
                TrophyVaultGameItem {
                    slug: g.slug.clone(),
                    title: g.title.clone(),
                    platform: g.platform.clone(),
                    playtime_minutes,
                    last_played,
                    session_count,
                    unlocked: 0,
                    total: 0,
                    cover_url: g.cover_url.clone(),
                }
            })
            .collect();
        games.sort_by(|a, b| a.slug.cmp(&b.slug));

        Ok(TrophyVaultExportResponse {
            schema_version: TROPHYVAULT_EXPORT_SCHEMA_VERSION,
            source: "recompvault".to_string(),
            exported_at: i64_to_u64(now_epoch()),
            games,
        })
    }

    async fn ensure_game_for_save(&self, user_id: &str, slug: &str) -> Result<String, ApiError> {
        let mut guard = self.inner.write().await;
        if let Some(g) = guard
            .games
            .iter()
            .find(|g| g.user_id == user_id && g.slug == slug)
        {
            return Ok(g.id.clone());
        }
        let id = Uuid::new_v4().to_string();
        guard.games.push(MemoryGame {
            id: id.clone(),
            user_id: user_id.to_string(),
            slug: slug.to_string(),
            title: slug.to_string(),
            platform: "recomp".to_string(),
            cover_url: None,
            save_path_template: None,
            created_at: i64_to_u64(now_epoch()),
        });
        Ok(id)
    }

    async fn list_save_snapshots(
        &self,
        user_id: &str,
        slug: &str,
    ) -> Result<Vec<SaveSnapshotInfo>, ApiError> {
        let guard = self.inner.read().await;
        let mut snaps: Vec<&MemorySnapshot> = guard
            .snapshots
            .iter()
            .filter(|s| s.user_id == user_id && s.info.game_slug == slug)
            .collect();
        snaps.sort_by(|a, b| {
            b.info
                .created_at
                .cmp(&a.info.created_at)
                .then_with(|| b.order.cmp(&a.order))
        });
        Ok(snaps
            .into_iter()
            .map(|s| hydrate_device_name(&guard, user_id, s.info.clone()))
            .collect())
    }

    async fn get_latest_save_snapshot(
        &self,
        user_id: &str,
        slug: &str,
    ) -> Result<Option<SaveSnapshotInfo>, ApiError> {
        Ok(self
            .list_save_snapshots(user_id, slug)
            .await?
            .into_iter()
            .next())
    }

    async fn get_save_snapshot(
        &self,
        user_id: &str,
        slug: &str,
        snapshot_id: &str,
    ) -> Result<Option<SaveSnapshotInfo>, ApiError> {
        let guard = self.inner.read().await;
        Ok(guard
            .snapshots
            .iter()
            .find(|s| {
                s.user_id == user_id
                    && s.info.game_slug == slug
                    && s.info.snapshot_id == snapshot_id
            })
            .map(|s| hydrate_device_name(&guard, user_id, s.info.clone())))
    }

    async fn insert_save_snapshot(
        &self,
        user_id: &str,
        game_id: &str,
        snapshot: &SaveSnapshotInfo,
    ) -> Result<SaveSnapshotInfo, ApiError> {
        let mut guard = self.inner.write().await;
        guard.seq += 1;
        let order = guard.seq;
        guard.snapshots.push(MemorySnapshot {
            order,
            user_id: user_id.to_string(),
            game_id: game_id.to_string(),
            info: snapshot.clone(),
        });
        Ok(hydrate_device_name(&guard, user_id, snapshot.clone()))
    }

    async fn delete_save_snapshot(
        &self,
        user_id: &str,
        slug: &str,
        snapshot_id: &str,
    ) -> Result<Option<SaveSnapshotInfo>, ApiError> {
        let mut guard = self.inner.write().await;
        let Some(pos) = guard.snapshots.iter().position(|s| {
            s.user_id == user_id && s.info.game_slug == slug && s.info.snapshot_id == snapshot_id
        }) else {
            return Ok(None);
        };
        let removed = guard.snapshots.remove(pos);
        Ok(Some(removed.info))
    }
}

fn sum_game_playtime(guard: &MemoryData, user_id: &str, game_id: &str) -> (u64, u64, Option<u64>) {
    let mut total_minutes = 0u64;
    let mut session_count = 0u64;
    let mut last_played: Option<u64> = None;

    for ((_, gid), pt) in &guard.device_playtime {
        if pt.user_id == user_id && gid == game_id {
            total_minutes = total_minutes.saturating_add(pt.total_minutes);
            session_count = session_count.saturating_add(pt.session_count);
            if let Some(lp) = pt.last_played_at {
                last_played = Some(last_played.unwrap_or(0).max(lp));
            }
        }
    }

    (total_minutes, session_count, last_played)
}

fn hydrate_device_name(
    guard: &MemoryData,
    user_id: &str,
    mut info: SaveSnapshotInfo,
) -> SaveSnapshotInfo {
    if info.device_name.is_none() {
        info.device_name = guard
            .devices
            .iter()
            .find(|d| d.user_id == user_id && d.info.id == info.device_id)
            .map(|d| d.info.name.clone());
    }
    info
}

fn build_memory_game_entry(guard: &MemoryData, g: &MemoryGame) -> GameEntry {
    let (playtime_minutes, session_count, last_played) =
        sum_game_playtime(guard, &g.user_id, &g.id);
    let mut snaps: Vec<&MemorySnapshot> = guard
        .snapshots
        .iter()
        .filter(|s| s.user_id == g.user_id && s.info.game_slug == g.slug)
        .collect();
    snaps.sort_by(|a, b| {
        b.info
            .created_at
            .cmp(&a.info.created_at)
            .then_with(|| b.order.cmp(&a.order))
    });
    let latest_snapshot = snaps
        .first()
        .map(|s| hydrate_device_name(guard, &g.user_id, s.info.clone()));

    let _ = g.created_at;
    GameEntry {
        slug: g.slug.clone(),
        title: g.title.clone(),
        platform: g.platform.clone(),
        playtime_minutes,
        last_played,
        session_count,
        cover_url: g.cover_url.clone(),
        save_path_template: g.save_path_template.clone(),
        latest_snapshot,
    }
}
