//! Axum router assembly and embedded Cyber-Tactical web portal assets.

pub mod auth;
pub mod devices;
pub mod export;
pub mod games;
pub mod health;
pub mod keys;
pub mod playtime;
pub mod saves;

use axum::extract::DefaultBodyLimit;
use axum::http::header::CONTENT_TYPE;
use axum::http::HeaderValue;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;

use crate::AppState;

const INDEX_HTML: &str = include_str!("../../static/index.html");
const STYLES_CSS: &str = include_str!("../../static/styles.css");
const APP_JS: &str = include_str!("../../static/app.js");

async fn serve_index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn serve_css() -> Response {
    let mut resp = STYLES_CSS.into_response();
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/css; charset=utf-8"));
    resp
}

async fn serve_js() -> Response {
    let mut resp = APP_JS.into_response();
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/javascript; charset=utf-8"),
    );
    resp
}

/// Builds the full RecompVault Axum router with API routes, static portal, and middleware.
pub fn build_router(state: AppState) -> Router {
    let max_body = state.config.max_upload_bytes;

    Router::new()
        .route("/", get(serve_index))
        .route("/static/styles.css", get(serve_css))
        .route("/static/app.js", get(serve_js))
        .route("/api/health", get(health::health))
        .route("/api/v1/auth/status", get(auth::auth_status))
        .route("/api/v1/auth/register", post(auth::register))
        .route("/api/v1/auth/login", post(auth::login))
        .route("/api/v1/admin/users", post(auth::admin_create_user))
        .route("/api/v1/me", get(auth::me))
        .route(
            "/api/v1/devices",
            get(devices::list_devices).post(devices::register_device),
        )
        .route("/api/v1/devices/{id}", delete(devices::delete_device))
        .route(
            "/api/v1/keys",
            get(keys::list_keys).post(keys::create_key),
        )
        .route("/api/v1/keys/{id}", delete(keys::revoke_key))
        .route(
            "/api/v1/games",
            get(games::list_games).post(games::upsert_game),
        )
        .route(
            "/api/v1/games/{slug}",
            get(games::get_game).delete(games::delete_game),
        )
        .route(
            "/api/v1/playtime",
            get(playtime::list_playtime).post(playtime::push_playtime),
        )
        .route(
            "/api/v1/saves/{slug}",
            get(saves::list_saves).put(saves::upload_save),
        )
        .route(
            "/api/v1/saves/{slug}/{snapshot_id}",
            get(saves::download_save).delete(saves::delete_save),
        )
        .route("/api/v1/export/trophyvault", get(export::export_trophyvault))
        .layer(DefaultBodyLimit::max(max_body))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
