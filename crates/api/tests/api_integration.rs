//! Comprehensive unit and integration tests for `recompvault-api`.

use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::routing::any;
use axum::Router;
use bytes::Bytes;
use chrono::{TimeZone, Utc};
use http_body_util::BodyExt;
use recompvault_api::auth::{
    generate_api_key, hash_api_key, hash_password, sign_jwt, verify_jwt, verify_password,
};
use recompvault_api::config::{Config, S3Config};
use recompvault_api::db::{InMemoryStore, PgStore, VaultStore};
use recompvault_api::routes::auth::{AuthStatusResponse, MeResponse};
use recompvault_api::routes::build_router;
use recompvault_api::s3::{sign_sigv4, uri_encode, S3Client};
use recompvault_api::AppState;
use recompvault_core::models::{
    ApiKeyScope, AuthSessionResponse, CreateApiKeyRequest, CreateApiKeyResponse, DeviceInfo,
    GameEntry, HealthResponse, LoginRequest, PlaytimePushRequest, PlaytimePushResponse,
    RegisterDeviceRequest, RegisterRequest, SaveSnapshotInfo, TrophyVaultExportResponse,
    UpsertGameRequest, UserProfile, UserRole, TROPHYVAULT_EXPORT_SCHEMA_VERSION,
};
use recompvault_core::saves::pack_save_bytes;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::RwLock;
use tower::ServiceExt;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

#[derive(Default)]
struct MockS3State {
    buckets: RwLock<Vec<String>>,
    objects: RwLock<HashMap<String, Vec<u8>>>,
    put_count: RwLock<usize>,
}

async fn mock_s3_bucket_handler(
    State(s3_state): State<Arc<MockS3State>>,
    Path(bucket): Path<String>,
    req: Request<Body>,
) -> StatusCode {
    let auth_ok = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("AWS4-HMAC-SHA256 "));
    if !auth_ok {
        return StatusCode::FORBIDDEN;
    }

    match *req.method() {
        axum::http::Method::HEAD => {
            if s3_state.buckets.read().await.contains(&bucket) {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            }
        }
        axum::http::Method::PUT => {
            let mut buckets = s3_state.buckets.write().await;
            if !buckets.contains(&bucket) {
                buckets.push(bucket);
            }
            StatusCode::OK
        }
        _ => StatusCode::METHOD_NOT_ALLOWED,
    }
}

async fn mock_s3_object_handler(
    State(s3_state): State<Arc<MockS3State>>,
    Path((bucket, key)): Path<(String, String)>,
    headers: HeaderMap,
    req: Request<Body>,
) -> (StatusCode, Vec<u8>) {
    let auth_ok = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("AWS4-HMAC-SHA256 "));
    if !auth_ok {
        return (StatusCode::FORBIDDEN, Vec::new());
    }

    if !s3_state.buckets.read().await.contains(&bucket) {
        return (StatusCode::NOT_FOUND, Vec::new());
    }

    let full_key = format!("{bucket}/{key}");
    match *req.method() {
        axum::http::Method::PUT => {
            let body = req
                .into_body()
                .collect()
                .await
                .expect("collect mock s3 put body")
                .to_bytes()
                .to_vec();
            let expected_hash = hex::encode(Sha256::digest(&body));
            let sent_hash = headers
                .get("x-amz-content-sha256")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            if sent_hash != expected_hash {
                return (StatusCode::BAD_REQUEST, Vec::new());
            }
            s3_state.objects.write().await.insert(full_key, body);
            *s3_state.put_count.write().await += 1;
            (StatusCode::OK, Vec::new())
        }
        axum::http::Method::GET => {
            if let Some(bytes) = s3_state.objects.read().await.get(&full_key) {
                (StatusCode::OK, bytes.clone())
            } else {
                (StatusCode::NOT_FOUND, Vec::new())
            }
        }
        axum::http::Method::DELETE => {
            s3_state.objects.write().await.remove(&full_key);
            (StatusCode::NO_CONTENT, Vec::new())
        }
        _ => (StatusCode::METHOD_NOT_ALLOWED, Vec::new()),
    }
}

async fn spawn_mock_s3() -> (String, Arc<MockS3State>) {
    let s3_state = Arc::new(MockS3State::default());
    let app = Router::new()
        .route("/{bucket}", any(mock_s3_bucket_handler))
        .route("/{bucket}/{*key}", any(mock_s3_object_handler))
        .with_state(s3_state.clone());

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock s3");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve mock s3");
    });

    (format!("http://{addr}"), s3_state)
}

fn test_config(allow_registration: bool, s3_endpoint: Option<String>) -> Config {
    Config {
        host: "127.0.0.1".to_string(),
        port: 5060,
        database_url: "postgres://unused:unused@127.0.0.1:5432/unused".to_string(),
        jwt_secret: "super-secret-test-signing-key-32bytes".to_string(),
        jwt_ttl_seconds: 3600,
        allow_registration,
        max_upload_bytes: 16 * 1024 * 1024,
        s3: s3_endpoint.map(|endpoint| S3Config {
            endpoint,
            bucket: "recompvault".to_string(),
            region: "us-east-1".to_string(),
            access_key: "test-access".to_string(),
            secret_key: "test-secret".to_string(),
        }),
    }
}

async fn send_json<T: serde::de::DeserializeOwned>(
    app: &Router,
    req: Request<Body>,
) -> (StatusCode, T) {
    let resp = app.clone().oneshot(req).await.expect("oneshot request");
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    let parsed = serde_json::from_slice::<T>(&bytes).unwrap_or_else(|e| {
        panic!(
            "failed to deserialize response (status {status}): {e}; body: {}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed)
}

async fn send_status(app: &Router, req: Request<Body>) -> StatusCode {
    app.clone().oneshot(req).await.expect("oneshot request").status()
}

fn make_valid_save_zip(slug: &str, device_id: &str, data: &[u8]) -> Vec<u8> {
    let dir = TempDir::new().expect("tempdir");
    std::fs::write(dir.path().join("slot1.sav"), data).expect("write save file");
    let (bytes, _manifest) =
        pack_save_bytes(dir.path(), slug, device_id, Some("{local}/Game/saves"))
            .expect("pack save bytes");
    bytes
}

fn make_zip_traversal_bytes() -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default();
        w.start_file("../escape.txt", opts).expect("start file");
        w.write_all(b"evil").expect("write");
        w.finish().expect("finish");
    }
    buf.into_inner()
}

#[test]
fn argon2_and_jwt_round_trip() {
    let hash = hash_password("correct-horse-battery").expect("hash password");
    assert!(hash.starts_with("$argon2id$"));
    assert!(verify_password("correct-horse-battery", &hash).expect("verify ok"));
    assert!(!verify_password("wrong-password", &hash).expect("verify wrong"));

    let user = UserProfile {
        id: "user-1".to_string(),
        username: "mohand".to_string(),
        role: UserRole::Admin,
        created_at: 1_764_900_000,
    };
    let (token, exp) = sign_jwt(&user, "secret-key", 600).expect("sign jwt");
    assert!(exp > 1_764_900_000);
    let claims = verify_jwt(&token, "secret-key").expect("verify jwt");
    assert_eq!(claims.sub, "user-1");
    assert_eq!(claims.username, "mohand");
    assert_eq!(claims.role, UserRole::Admin);
    assert!(verify_jwt(&token, "different-secret").is_err());
}

#[test]
fn api_key_generation_and_hashing() {
    let (token, prefix, hash) = generate_api_key();
    assert!(token.starts_with("rv_"));
    assert_eq!(prefix.len(), 12);
    assert!(token.starts_with(&prefix));
    assert_eq!(hash.len(), 64);
    assert_eq!(hash, hash_api_key(&token));
}

#[test]
fn sigv4_canonical_request_and_signature_format() {
    let ts = Utc.with_ymd_and_hms(2026, 12, 5, 14, 30, 0).unwrap();
    let encoded_path = uri_encode("/recompvault/users/u1/games/zelda mm/snap.zip", false);
    assert_eq!(
        encoded_path,
        "/recompvault/users/u1/games/zelda%20mm/snap.zip"
    );

    let sig = sign_sigv4(
        "PUT",
        &encoded_path,
        "",
        "192.168.0.100:9000",
        "us-east-1",
        "AKIAIOSFODNN7EXAMPLE",
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        b"hello-save",
        ts,
    );

    assert_eq!(sig.amz_date, "20261205T143000Z");
    assert!(sig
        .canonical_request
        .starts_with("PUT\n/recompvault/users/u1/games/zelda%20mm/snap.zip\n\nhost:192.168.0.100:9000\n"));
    assert!(sig.string_to_sign.starts_with("AWS4-HMAC-SHA256\n20261205T143000Z\n20261205/us-east-1/s3/aws4_request\n"));
    assert!(sig.authorization.starts_with(
        "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20261205/us-east-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature="
    ));
    let hex_sig = sig
        .authorization
        .rsplit("Signature=")
        .next()
        .expect("signature part");
    assert_eq!(hex_sig.len(), 64);
}

#[tokio::test]
async fn s3_client_mock_axum_round_trip() {
    let (endpoint, s3_state) = spawn_mock_s3().await;
    let client = S3Client::new(&S3Config {
        endpoint,
        bucket: "recompvault".to_string(),
        region: "us-east-1".to_string(),
        access_key: "key".to_string(),
        secret_key: "secret".to_string(),
    })
    .expect("s3 client");

    // HeadBucket -> 404 -> CreateBucket -> 200
    client.ensure_bucket().await.expect("ensure bucket creates");
    assert!(s3_state.buckets.read().await.contains(&"recompvault".to_string()));
    // Second call hits HeadBucket -> 200
    client.ensure_bucket().await.expect("ensure bucket idempotent");

    let key = "users/u1/games/mm/snap1.zip";
    client
        .put_object(key, b"PK\x03\x04payload", "application/zip")
        .await
        .expect("put object");
    let fetched = client.get_object_bytes(key).await.expect("get object");
    assert_eq!(fetched, Bytes::from_static(b"PK\x03\x04payload"));

    client.delete_object(key).await.expect("delete object");
    assert!(client.get_object_bytes(key).await.is_err());
}

#[tokio::test]
async fn auth_bootstrap_admin_and_registration_gate() {
    let store = Arc::new(InMemoryStore::new());
    let app = build_router(AppState::new(test_config(false, None), store, None));

    // Needs setup initially
    let (status, auth_st): (_, AuthStatusResponse) = send_json(
        &app,
        Request::get("/api/v1/auth/status")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(auth_st.needs_setup);
    assert!(!auth_st.allow_registration);

    // First user always succeeds as Admin even when ALLOW_REGISTRATION=false
    let reg1 = RegisterRequest {
        username: "mohand".to_string(),
        password: "strong-password-1".to_string(),
        invite_code: None,
    };
    let (status, sess1): (_, AuthSessionResponse) = send_json(
        &app,
        Request::post("/api/v1/auth/register")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&reg1).unwrap()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(sess1.user.role, UserRole::Admin);

    // Second public registration blocked with 403
    let reg2 = RegisterRequest {
        username: "intruder".to_string(),
        password: "strong-password-2".to_string(),
        invite_code: None,
    };
    let status = send_status(
        &app,
        Request::post("/api/v1/auth/register")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&reg2).unwrap()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Admin can create an extra member via /api/v1/admin/users
    let (status, member): (_, UserProfile) = send_json(
        &app,
        Request::post("/api/v1/admin/users")
            .header("authorization", format!("Bearer {}", sess1.token))
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"username":"player2","password":"strong-password-2"}"#,
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(member.role, UserRole::Member);

    // Member login succeeds and cannot access /api/v1/admin/users
    let login = LoginRequest {
        username: "player2".to_string(),
        password: "strong-password-2".to_string(),
    };
    let (status, member_sess): (_, AuthSessionResponse) = send_json(
        &app,
        Request::post("/api/v1/auth/login")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&login).unwrap()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let admin_attempt = send_status(
        &app,
        Request::post("/api/v1/admin/users")
            .header("authorization", format!("Bearer {}", member_sess.token))
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"username":"player3","password":"strong-password-3"}"#,
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(admin_attempt, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn full_save_sync_dedup_playtime_and_trophyvault_export() {
    let (endpoint, s3_state) = spawn_mock_s3().await;
    let cfg = test_config(false, Some(endpoint));
    let s3 = S3Client::new(cfg.s3.as_ref().unwrap()).unwrap();
    s3.ensure_bucket().await.unwrap();

    let store = Arc::new(InMemoryStore::new());
    let app = build_router(AppState::new(cfg, store, Some(s3)));

    // 1. Health & portal static checks
    let (st, health): (_, HealthResponse) = send_json(
        &app,
        Request::get("/api/health").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(health.status, "ok");
    assert_eq!(health.version, "0.0.2");
    assert_eq!(
        send_status(&app, Request::get("/").body(Body::empty()).unwrap()).await,
        StatusCode::OK
    );
    assert_eq!(
        send_status(
            &app,
            Request::get("/static/app.js").body(Body::empty()).unwrap()
        )
        .await,
        StatusCode::OK
    );

    // 2. Register Admin
    let (_, sess): (_, AuthSessionResponse) = send_json(
        &app,
        Request::post("/api/v1/auth/register")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"username":"mohand","password":"vault-password-123"}"#,
            ))
            .unwrap(),
    )
    .await;
    let jwt = sess.token;

    // 3. Register two devices
    let (st, dev1): (_, DeviceInfo) = send_json(
        &app,
        Request::post("/api/v1/devices")
            .header("authorization", format!("Bearer {jwt}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&RegisterDeviceRequest {
                    name: "MOHANDL3G-PC".to_string(),
                    os: "windows".to_string(),
                    arch: "x86_64".to_string(),
                })
                .unwrap(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (_, dev2): (_, DeviceInfo) = send_json(
        &app,
        Request::post("/api/v1/devices")
            .header("authorization", format!("Bearer {jwt}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&RegisterDeviceRequest {
                    name: "SteamDeck".to_string(),
                    os: "linux".to_string(),
                    arch: "x86_64".to_string(),
                })
                .unwrap(),
            ))
            .unwrap(),
    )
    .await;

    // 4. Upsert game
    let (st, game): (_, GameEntry) = send_json(
        &app,
        Request::post("/api/v1/games")
            .header("authorization", format!("Bearer {jwt}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&UpsertGameRequest {
                    slug: "majoras-mask-recomp".to_string(),
                    title: "The Legend of Zelda: Majora's Mask Recompiled".to_string(),
                    platform: "n64-recomp".to_string(),
                    cover_url: Some("https://example.invalid/mm.png".to_string()),
                    save_path_template: Some("{local}/Zelda64Recompiled/saves".to_string()),
                })
                .unwrap(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(game.slug, "majoras-mask-recomp");

    // 5. Invalid ZIP and zip-slip rejection
    assert_eq!(
        send_status(
            &app,
            Request::put("/api/v1/saves/majoras-mask-recomp")
                .header("authorization", format!("Bearer {jwt}"))
                .body(Body::from("not-a-zip"))
                .unwrap(),
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_status(
            &app,
            Request::put("/api/v1/saves/majoras-mask-recomp")
                .header("authorization", format!("Bearer {jwt}"))
                .body(Body::from(make_zip_traversal_bytes()))
                .unwrap(),
        )
        .await,
        StatusCode::BAD_REQUEST
    );

    // 6. Valid save upload + deduplication + force upload
    let zip_bytes = make_valid_save_zip("majoras-mask-recomp", &dev1.id, b"SAVE-DATA-SLOT-1");
    let (st, snap1): (_, SaveSnapshotInfo) = send_json(
        &app,
        Request::put("/api/v1/saves/majoras-mask-recomp")
            .header("authorization", format!("Bearer {jwt}"))
            .header("x-device-id", &dev1.id)
            .header("x-notes", "Temple clear")
            .body(Body::from(zip_bytes.clone()))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(snap1.device_name.as_deref(), Some("MOHANDL3G-PC"));
    assert_eq!(*s3_state.put_count.read().await, 1);

    // Identical upload without force deduplicates (200 OK, same snapshot_id, no extra S3 PUT)
    let (st, snap_dedup): (_, SaveSnapshotInfo) = send_json(
        &app,
        Request::put("/api/v1/saves/majoras-mask-recomp")
            .header("authorization", format!("Bearer {jwt}"))
            .header("x-device-id", &dev1.id)
            .body(Body::from(zip_bytes.clone()))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(snap_dedup.snapshot_id, snap1.snapshot_id);
    assert_eq!(*s3_state.put_count.read().await, 1);

    // Force upload creates a second snapshot
    let (st, snap2): (_, SaveSnapshotInfo) = send_json(
        &app,
        Request::put("/api/v1/saves/majoras-mask-recomp")
            .header("authorization", format!("Bearer {jwt}"))
            .header("x-device-id", &dev2.id)
            .header("x-force", "true")
            .body(Body::from(zip_bytes.clone()))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_ne!(snap2.snapshot_id, snap1.snapshot_id);
    assert_eq!(*s3_state.put_count.read().await, 2);

    // List snapshots newest first
    let (st, snaps): (_, Vec<SaveSnapshotInfo>) = send_json(
        &app,
        Request::get("/api/v1/saves/majoras-mask-recomp")
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(snaps.len(), 2);
    assert_eq!(snaps[0].snapshot_id, snap2.snapshot_id);

    // Download snapshot streams exact zip bytes
    let dl_resp = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/saves/majoras-mask-recomp/{}",
                snap1.snapshot_id
            ))
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dl_resp.status(), StatusCode::OK);
    let dl_bytes = dl_resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(dl_bytes.as_ref(), zip_bytes.as_slice());

    // /api/v1/me reports accurate storage usage
    let (st, me): (_, MeResponse) = send_json(
        &app,
        Request::get("/api/v1/me")
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(me.snapshot_count, 2);
    assert_eq!(me.used_bytes, (zip_bytes.len() as u64) * 2);

    // Delete snap1
    assert_eq!(
        send_status(
            &app,
            Request::delete(format!(
                "/api/v1/saves/majoras-mask-recomp/{}",
                snap1.snapshot_id
            ))
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await,
        StatusCode::NO_CONTENT
    );

    // 7. Playtime across 2 devices + monotonic GREATEST
    let (_, pt1): (_, PlaytimePushResponse) = send_json(
        &app,
        Request::post("/api/v1/playtime")
            .header("authorization", format!("Bearer {jwt}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&PlaytimePushRequest {
                    game_slug: "majoras-mask-recomp".to_string(),
                    device_id: Some(dev1.id.clone()),
                    delta_minutes: 45,
                    total_minutes: None,
                    session_count_delta: 2,
                    played_at: 1_764_900_100,
                    title: None,
                    platform: None,
                })
                .unwrap(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(pt1.playtime_minutes, 45);
    assert_eq!(pt1.session_count, 2);

    // Stale lower total_minutes on dev1 must not shrink 45
    let (_, pt1_stale): (_, PlaytimePushResponse) = send_json(
        &app,
        Request::post("/api/v1/playtime")
            .header("authorization", format!("Bearer {jwt}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&PlaytimePushRequest {
                    game_slug: "majoras-mask-recomp".to_string(),
                    device_id: Some(dev1.id.clone()),
                    delta_minutes: 0,
                    total_minutes: Some(20),
                    session_count_delta: 0,
                    played_at: 1_764_900_050,
                    title: None,
                    platform: None,
                })
                .unwrap(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(pt1_stale.playtime_minutes, 45);

    // Second device adds 30 mins and 1 session; auto-registers unknown game too
    let (_, pt2): (_, PlaytimePushResponse) = send_json(
        &app,
        Request::post("/api/v1/playtime")
            .header("authorization", format!("Bearer {jwt}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&PlaytimePushRequest {
                    game_slug: "majoras-mask-recomp".to_string(),
                    device_id: Some(dev2.id.clone()),
                    delta_minutes: 30,
                    total_minutes: None,
                    session_count_delta: 1,
                    played_at: 1_764_900_500,
                    title: None,
                    platform: None,
                })
                .unwrap(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(pt2.playtime_minutes, 75);
    assert_eq!(pt2.session_count, 3);
    assert_eq!(pt2.last_played, Some(1_764_900_500));

    // 8. Scoped API key creation & TrophyVault export
    let (st, created_key): (_, CreateApiKeyResponse) = send_json(
        &app,
        Request::post("/api/v1/keys")
            .header("authorization", format!("Bearer {jwt}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&CreateApiKeyRequest {
                    label: "TrophyVault".to_string(),
                    scopes: vec![ApiKeyScope::TrophyVaultExport],
                    expires_at: None,
                })
                .unwrap(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert!(created_key.plaintext_token.starts_with("rv_"));

    // TrophyVaultExport scope cannot mutate games or list keys
    assert_eq!(
        send_status(
            &app,
            Request::get("/api/v1/games")
                .header(
                    "authorization",
                    format!("Bearer {}", created_key.plaintext_token)
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await,
        StatusCode::FORBIDDEN
    );

    // TrophyVaultExport scope succeeds on /api/v1/export/trophyvault
    let (st, export): (_, TrophyVaultExportResponse) = send_json(
        &app,
        Request::get("/api/v1/export/trophyvault")
            .header(
                "authorization",
                format!("Bearer {}", created_key.plaintext_token),
            )
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(export.schema_version, TROPHYVAULT_EXPORT_SCHEMA_VERSION);
    assert_eq!(export.source, "recompvault");
    assert_eq!(export.games.len(), 1);
    assert_eq!(export.games[0].slug, "majoras-mask-recomp");
    assert_eq!(export.games[0].playtime_minutes, 75);
    assert_eq!(export.games[0].session_count, 3);
    assert_eq!(export.games[0].last_played, Some(1_764_900_500));
    assert_eq!(export.games[0].unlocked, 0);
    assert_eq!(export.games[0].total, 0);

    // Revoking key blocks subsequent use with 401
    assert_eq!(
        send_status(
            &app,
            Request::delete(format!("/api/v1/keys/{}", created_key.key.id))
                .header("authorization", format!("Bearer {jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send_status(
            &app,
            Request::get("/api/v1/export/trophyvault")
                .header(
                    "authorization",
                    format!("Bearer {}", created_key.plaintext_token)
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn multipart_save_upload_and_scope_matrix() {
    let (endpoint, _s3_state) = spawn_mock_s3().await;
    let cfg = test_config(false, Some(endpoint));
    let s3 = S3Client::new(cfg.s3.as_ref().unwrap()).unwrap();
    s3.ensure_bucket().await.unwrap();

    let store = Arc::new(InMemoryStore::new());
    let app = build_router(AppState::new(cfg, store, Some(s3)));

    let (_, sess): (_, AuthSessionResponse) = send_json(
        &app,
        Request::post("/api/v1/auth/register")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"username":"mohand","password":"vault-password-123"}"#,
            ))
            .unwrap(),
    )
    .await;
    let jwt = sess.token;

    // Create ReadOnly, SyncOnly, and Expired keys
    let (_, ro_key): (_, CreateApiKeyResponse) = send_json(
        &app,
        Request::post("/api/v1/keys")
            .header("authorization", format!("Bearer {jwt}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&CreateApiKeyRequest {
                    label: "RO".to_string(),
                    scopes: vec![ApiKeyScope::ReadOnly],
                    expires_at: None,
                })
                .unwrap(),
            ))
            .unwrap(),
    )
    .await;

    let (_, sync_key): (_, CreateApiKeyResponse) = send_json(
        &app,
        Request::post("/api/v1/keys")
            .header("authorization", format!("Bearer {jwt}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&CreateApiKeyRequest {
                    label: "Sync".to_string(),
                    scopes: vec![ApiKeyScope::SyncOnly],
                    expires_at: None,
                })
                .unwrap(),
            ))
            .unwrap(),
    )
    .await;

    let (_, expired_key): (_, CreateApiKeyResponse) = send_json(
        &app,
        Request::post("/api/v1/keys")
            .header("authorization", format!("Bearer {jwt}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&CreateApiKeyRequest {
                    label: "Expired".to_string(),
                    scopes: vec![ApiKeyScope::Full],
                    expires_at: Some(1_000_000),
                })
                .unwrap(),
            ))
            .unwrap(),
    )
    .await;

    // Expired key rejected with 401
    assert_eq!(
        send_status(
            &app,
            Request::get("/api/v1/games")
                .header(
                    "authorization",
                    format!("Bearer {}", expired_key.plaintext_token)
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await,
        StatusCode::UNAUTHORIZED
    );

    // ReadOnly cannot write games or saves, but can read
    assert_eq!(
        send_status(
            &app,
            Request::post("/api/v1/games")
                .header(
                    "authorization",
                    format!("Bearer {}", ro_key.plaintext_token)
                )
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"slug":"oots","title":"OoT","platform":"recomp"}"#
                ))
                .unwrap(),
        )
        .await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send_status(
            &app,
            Request::get("/api/v1/games")
                .header("x-api-key", &ro_key.plaintext_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await,
        StatusCode::OK
    );

    // SyncOnly can upload multipart save zip, cannot export trophyvault or create keys
    assert_eq!(
        send_status(
            &app,
            Request::get("/api/v1/export/trophyvault")
                .header(
                    "authorization",
                    format!("Bearer {}", sync_key.plaintext_token)
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await,
        StatusCode::FORBIDDEN
    );

    let zip_bytes = make_valid_save_zip("ship-of-harkinian", "dev-linux", b"OOT-SAVE");
    let boundary = "----RecompVaultTestBoundary7MA4YWxkTrZu0gW";
    let mut mp_body = Vec::new();
    mp_body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"device_id\"\r\n\r\ndev-linux\r\n"
        )
        .as_bytes(),
    );
    mp_body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"notes\"\r\n\r\nMultipart upload\r\n"
        )
        .as_bytes(),
    );
    mp_body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"save.zip\"\r\nContent-Type: application/zip\r\n\r\n"
        )
        .as_bytes(),
    );
    mp_body.extend_from_slice(&zip_bytes);
    mp_body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let (st, snap): (_, SaveSnapshotInfo) = send_json(
        &app,
        Request::put("/api/v1/saves/ship-of-harkinian")
            .header(
                "authorization",
                format!("Bearer {}", sync_key.plaintext_token),
            )
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(mp_body))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(snap.device_id, "dev-linux");
    assert_eq!(snap.notes.as_deref(), Some("Multipart upload"));
}

#[tokio::test]
async fn optional_live_postgres_migration_and_store_round_trip() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("skipping live Postgres test (TEST_DATABASE_URL not set)");
        return;
    };

    let store = PgStore::connect_and_migrate(&db_url)
        .await
        .expect("connect and migrate live postgres");
    let _count = store.count_users().await.expect("count users");
    let games = store
        .list_games("nonexistent-user-id")
        .await
        .expect("list games");
    assert!(games.is_empty());
}
