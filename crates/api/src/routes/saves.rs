//! Cloud save snapshot upload, listing, streaming download, and deletion routes.

use axum::body::Body;
use axum::extract::{FromRequest, Multipart, Path, Query, Request, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::Json;
use recompvault_core::models::{SaveSnapshotInfo, SaveUploadMetadata};
use recompvault_core::saves::inspect_save_bytes;
use serde::Deserialize;
use uuid::Uuid;

use crate::auth::{now_epoch_u64, AuthContext, RequiredCapability};
use crate::error::ApiError;
use crate::routes::games::validate_slug;
use crate::AppState;

/// Optional query parameters accepted alongside `PUT /api/v1/saves/{slug}`.
#[derive(Debug, Default, Deserialize)]
pub struct SaveUploadQuery {
    pub device_id: Option<String>,
    pub notes: Option<String>,
    pub force: Option<bool>,
    pub base_snapshot_id: Option<String>,
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn parse_boolish(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

struct ExtractedUpload {
    bytes: Vec<u8>,
    device_id: Option<String>,
    notes: Option<String>,
    force: bool,
    base_snapshot_id: Option<String>,
    expected_hash: Option<String>,
}

async fn extract_upload_payload(
    state: &AppState,
    headers: &HeaderMap,
    query: SaveUploadQuery,
    req: Request,
) -> Result<ExtractedUpload, ApiError> {
    let mut device_id = header_str(headers, "x-device-id").or(query.device_id);
    let mut notes = header_str(headers, "x-notes").or(query.notes);
    let mut force = header_str(headers, "x-force")
        .as_deref()
        .is_some_and(parse_boolish)
        || query.force.unwrap_or(false);
    let mut base_snapshot_id =
        header_str(headers, "x-base-snapshot-id").or(query.base_snapshot_id);
    let mut expected_hash = header_str(headers, "x-content-hash");

    let is_multipart = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("multipart/form-data"));

    let bytes = if is_multipart {
        let mut multipart = Multipart::from_request(req, state)
            .await
            .map_err(|e| ApiError::BadRequest(format!("invalid multipart body: {e}")))?;
        let mut file_bytes: Option<Vec<u8>> = None;

        while let Some(field) = multipart
            .next_field()
            .await
            .map_err(|e| ApiError::BadRequest(format!("failed to read multipart field: {e}")))?
        {
            let name = field.name().unwrap_or_default().to_string();
            match name.as_str() {
                "file" | "archive" | "save" => {
                    let data = field.bytes().await.map_err(|e| {
                        ApiError::BadRequest(format!("failed to read archive field: {e}"))
                    })?;
                    if data.len() > state.config.max_upload_bytes {
                        return Err(ApiError::PayloadTooLarge(format!(
                            "save archive exceeds maximum size ({} bytes)",
                            state.config.max_upload_bytes
                        )));
                    }
                    file_bytes = Some(data.to_vec());
                }
                "device_id" => {
                    if let Ok(v) = field.text().await {
                        if !v.trim().is_empty() {
                            device_id = Some(v.trim().to_string());
                        }
                    }
                }
                "notes" => {
                    if let Ok(v) = field.text().await {
                        if !v.trim().is_empty() {
                            notes = Some(v.trim().to_string());
                        }
                    }
                }
                "force" => {
                    if let Ok(v) = field.text().await {
                        force = force || parse_boolish(&v);
                    }
                }
                "base_snapshot_id" => {
                    if let Ok(v) = field.text().await {
                        if !v.trim().is_empty() {
                            base_snapshot_id = Some(v.trim().to_string());
                        }
                    }
                }
                "content_hash" => {
                    if let Ok(v) = field.text().await {
                        if !v.trim().is_empty() {
                            expected_hash = Some(v.trim().to_string());
                        }
                    }
                }
                "metadata" => {
                    if let Ok(v) = field.text().await {
                        if let Ok(meta) = serde_json::from_str::<SaveUploadMetadata>(&v) {
                            if !meta.device_id.trim().is_empty() {
                                device_id = Some(meta.device_id);
                            }
                            if meta.notes.is_some() {
                                notes = meta.notes;
                            }
                            force = force || meta.force;
                            if meta.base_snapshot_id.is_some() {
                                base_snapshot_id = meta.base_snapshot_id;
                            }
                            if !meta.content_hash.trim().is_empty() {
                                expected_hash = Some(meta.content_hash);
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        file_bytes.ok_or_else(|| {
            ApiError::BadRequest("multipart upload missing `file` field".to_string())
        })?
    } else {
        let body_bytes = axum::body::to_bytes(req.into_body(), state.config.max_upload_bytes)
            .await
            .map_err(|_| {
                ApiError::PayloadTooLarge(format!(
                    "save archive exceeds maximum size ({} bytes)",
                    state.config.max_upload_bytes
                ))
            })?;
        body_bytes.to_vec()
    };

    if bytes.is_empty() {
        return Err(ApiError::BadRequest(
            "save archive body must not be empty".to_string(),
        ));
    }

    Ok(ExtractedUpload {
        bytes,
        device_id,
        notes,
        force,
        base_snapshot_id,
        expected_hash,
    })
}

/// `PUT /api/v1/saves/{slug}`
pub async fn upload_save(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(slug): Path<String>,
    headers: HeaderMap,
    Query(query): Query<SaveUploadQuery>,
    req: Request,
) -> Result<(StatusCode, Json<SaveSnapshotInfo>), ApiError> {
    auth.require(RequiredCapability::SyncWrite)?;
    let slug = validate_slug(&slug)?;

    let extracted = extract_upload_payload(&state, &headers, query, req).await?;
    let manifest = inspect_save_bytes(&extracted.bytes)?;

    if let Some(expected) = extracted.expected_hash.as_deref() {
        if !expected.eq_ignore_ascii_case(&manifest.content_hash) {
            return Err(ApiError::BadRequest(format!(
                "content hash mismatch: header `{expected}` != archive `{}`",
                manifest.content_hash
            )));
        }
    }

    let s3 = state.s3.as_ref().ok_or_else(|| {
        ApiError::ServiceUnavailable("S3 object storage is not configured".to_string())
    })?;

    if !extracted.force {
        if let Some(latest) = state
            .store
            .get_latest_save_snapshot(&auth.user.id, &slug)
            .await?
        {
            if latest.content_hash == manifest.content_hash {
                return Ok((StatusCode::OK, Json(latest)));
            }
            if let Some(base_id) = extracted
                .base_snapshot_id
                .as_deref()
                .filter(|s| !s.is_empty())
            {
                if latest.snapshot_id != base_id {
                    return Err(ApiError::Conflict(format!(
                        "cloud snapshot `{}` is newer than base `{base_id}`",
                        latest.snapshot_id
                    )));
                }
            }
        }
    }

    let device_id = extracted
        .device_id
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let m = manifest.device_id.trim();
            if m.is_empty() {
                None
            } else {
                Some(m.to_string())
            }
        })
        .unwrap_or_else(|| "default".to_string());

    let game_id = state
        .store
        .ensure_game_for_save(&auth.user.id, &slug)
        .await?;
    let snapshot_id = Uuid::new_v4().to_string();
    let object_key = format!("users/{}/games/{}/{}.zip", auth.user.id, slug, snapshot_id);

    s3.put_object(&object_key, &extracted.bytes, "application/zip")
        .await?;

    let snapshot = SaveSnapshotInfo {
        snapshot_id,
        game_slug: slug,
        device_id: device_id.clone(),
        device_name: None,
        content_hash: manifest.content_hash,
        size_bytes: u64::try_from(extracted.bytes.len()).unwrap_or(u64::MAX),
        file_count: manifest.file_count,
        created_at: now_epoch_u64(),
        notes: extracted.notes,
        object_key: Some(object_key.clone()),
    };

    let inserted = match state
        .store
        .insert_save_snapshot(&auth.user.id, &game_id, &snapshot)
        .await
    {
        Ok(saved) => saved,
        Err(err) => {
            let _ = s3.delete_object(&object_key).await;
            return Err(err);
        }
    };

    if device_id != "default" {
        let _ = state.store.touch_device(&auth.user.id, &device_id).await;
    }

    Ok((StatusCode::CREATED, Json(inserted)))
}

/// `GET /api/v1/saves/{slug}`
pub async fn list_saves(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(slug): Path<String>,
) -> Result<Json<Vec<SaveSnapshotInfo>>, ApiError> {
    auth.require(RequiredCapability::SyncRead)?;
    let slug = validate_slug(&slug)?;
    let snapshots = state.store.list_save_snapshots(&auth.user.id, &slug).await?;
    Ok(Json(snapshots))
}

/// `GET /api/v1/saves/{slug}/{snapshot_id}`
pub async fn download_save(
    State(state): State<AppState>,
    auth: AuthContext,
    Path((slug, snapshot_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    auth.require(RequiredCapability::SyncRead)?;
    let slug = validate_slug(&slug)?;

    let s3 = state.s3.as_ref().ok_or_else(|| {
        ApiError::ServiceUnavailable("S3 object storage is not configured".to_string())
    })?;

    let Some(snapshot) = state
        .store
        .get_save_snapshot(&auth.user.id, &slug, &snapshot_id)
        .await?
    else {
        return Err(ApiError::NotFound("save snapshot not found".to_string()));
    };

    let object_key = snapshot
        .object_key
        .ok_or_else(|| ApiError::NotFound("snapshot object key missing".to_string()))?;

    let s3_resp = s3.get_object_response(&object_key).await?;
    let stream = s3_resp.bytes_stream();
    let body = Body::from_stream(stream);

    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    if let Ok(disp) = HeaderValue::from_str(&format!(
        "attachment; filename=\"{}-{}.zip\"",
        slug, snapshot_id
    )) {
        headers.insert(CONTENT_DISPOSITION, disp);
    }
    Ok(response)
}

/// `DELETE /api/v1/saves/{slug}/{snapshot_id}`
pub async fn delete_save(
    State(state): State<AppState>,
    auth: AuthContext,
    Path((slug, snapshot_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    auth.require(RequiredCapability::SyncWrite)?;
    let slug = validate_slug(&slug)?;

    let Some(snapshot) = state
        .store
        .get_save_snapshot(&auth.user.id, &slug, &snapshot_id)
        .await?
    else {
        return Err(ApiError::NotFound("save snapshot not found".to_string()));
    };

    if let (Some(s3), Some(object_key)) = (&state.s3, snapshot.object_key.as_deref()) {
        s3.delete_object(object_key).await?;
    }

    let _ = state
        .store
        .delete_save_snapshot(&auth.user.id, &slug, &snapshot_id)
        .await?;

    Ok(StatusCode::NO_CONTENT)
}
