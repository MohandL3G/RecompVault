//! Core shared library for RecompVault.
//!
//! Provides:
//! - [`models`]: Shared API, authentication, device, API key, playtime, save sync, and TrophyVault export DTOs.
//! - [`manifest`]: Optional `recompvault.json` / `recomplauncher.json` parsing and local game folder auto-detection.
//! - [`saves`]: Safe ZIP save archival & extraction with blocklists, portable path templates, `rvsave.json`,
//!   deterministic `content_hash`, zip-slip protection, and automatic pre-restore local backups.

pub mod manifest;
pub mod models;
pub mod saves;
