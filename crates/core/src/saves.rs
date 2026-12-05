//! Safe ZIP save archival, extraction, portable path templates, and pre-restore backups.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// File extensions that must never be archived or treated as save data.
pub const NOT_SAVES: &[&str] = &[
    ".exe", ".dll", ".so", ".iso", ".nsp", ".xci", ".z64", ".n64", ".v64", ".rvz", ".chd", ".log",
    ".tmp", ".mp4", ".zip", ".7z", ".rar",
];

/// Directory names (case-insensitive) excluded when scanning or archiving save directories.
pub const NOT_SAVE_DIRS: &[&str] = &[
    "shadercache",
    "shader_cache",
    "shaders",
    "cache",
    "caches",
    "logs",
    ".backups",
    "mods",
    "texture_packs",
    "textures",
    "temp",
    "tmp",
];

/// Reserved manifest filename stored at the root of every RecompVault save ZIP.
pub const RVSAVE_MANIFEST_FILENAME: &str = "rvsave.json";

/// Current schema version for [`RvSaveManifest`].
pub const RVSAVE_MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Default maximum total uncompressed size allowed during ZIP extraction (2 GiB).
pub const DEFAULT_MAX_EXTRACT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Errors returned by save archival, extraction, and path template resolution.
#[derive(Debug, Error)]
pub enum SaveError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("directory walk error: {0}")]
    WalkDir(#[from] walkdir::Error),
    #[error("invalid portable path template: {0}")]
    InvalidPathTemplate(String),
    #[error("missing base directory for portable token `{0}`")]
    MissingTemplateBase(&'static str),
    #[error("unsafe archive entry path rejected (zip-slip guard): {0}")]
    UnsafeArchivePath(String),
    #[error("symbolic link entry rejected in archive: {0}")]
    SymlinkNotAllowed(String),
    #[error("source save directory does not exist or is not a directory: {0}")]
    InvalidSourceDir(PathBuf),
    #[error("no eligible save files found in {0}")]
    NoSaveFilesFound(PathBuf),
    #[error("invalid game slug `{0}`")]
    InvalidSlug(String),
    #[error("integrity mismatch for `{path}`: expected {expected}, got {actual}")]
    IntegrityMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    #[error("archive uncompressed size ({total_bytes} bytes) exceeds limit ({max_bytes} bytes)")]
    ArchiveTooLarge { total_bytes: u64, max_bytes: u64 },
}

/// Host directory bindings used to expand and collapse portable save path templates.
///
/// Supported tokens: `{install}`, `{data}`, `{local}`, `{roaming}`, `{documents}`, `{home}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortablePathContext {
    pub install_dir: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub local_dir: Option<PathBuf>,
    pub roaming_dir: Option<PathBuf>,
    pub documents_dir: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
}

impl PortablePathContext {
    /// Builds a context from standard OS environment variables and an optional game install directory.
    pub fn from_env(install_dir: Option<PathBuf>) -> Self {
        let home_dir = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from);

        let local_dir = std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("XDG_DATA_HOME"))
            .map(PathBuf::from)
            .or_else(|| home_dir.as_ref().map(|h| h.join(".local").join("share")));

        let roaming_dir = std::env::var_os("APPDATA")
            .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
            .map(PathBuf::from)
            .or_else(|| home_dir.as_ref().map(|h| h.join(".config")));

        let data_dir = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| local_dir.clone());

        let documents_dir = std::env::var_os("XDG_DOCUMENTS_DIR")
            .map(PathBuf::from)
            .or_else(|| home_dir.as_ref().map(|h| h.join("Documents")));

        Self {
            install_dir,
            data_dir,
            local_dir,
            roaming_dir,
            documents_dir,
            home_dir,
        }
    }

    /// Resolves a portable path template (e.g., `"{install}/saves"`) into a concrete [`PathBuf`].
    pub fn resolve_template(&self, template: &str) -> Result<PathBuf, SaveError> {
        let trimmed = template.trim();
        if trimmed.is_empty() {
            return Err(SaveError::InvalidPathTemplate(
                "template must not be empty".to_string(),
            ));
        }

        if let Some(after_open) = trimmed.strip_prefix('{') {
            let Some((token, rest)) = after_open.split_once('}') else {
                return Err(SaveError::InvalidPathTemplate(trimmed.to_string()));
            };

            let base = match token {
                "install" => self
                    .install_dir
                    .as_ref()
                    .ok_or(SaveError::MissingTemplateBase("{install}"))?,
                "data" => self
                    .data_dir
                    .as_ref()
                    .ok_or(SaveError::MissingTemplateBase("{data}"))?,
                "local" => self
                    .local_dir
                    .as_ref()
                    .ok_or(SaveError::MissingTemplateBase("{local}"))?,
                "roaming" => self
                    .roaming_dir
                    .as_ref()
                    .ok_or(SaveError::MissingTemplateBase("{roaming}"))?,
                "documents" => self
                    .documents_dir
                    .as_ref()
                    .ok_or(SaveError::MissingTemplateBase("{documents}"))?,
                "home" => self
                    .home_dir
                    .as_ref()
                    .ok_or(SaveError::MissingTemplateBase("{home}"))?,
                _ => {
                    return Err(SaveError::InvalidPathTemplate(format!(
                        "unsupported token `{{{token}}}`"
                    )));
                }
            };

            let mut out = base.clone();
            let rest_trimmed = rest.trim_start_matches(['/', '\\']);
            if !rest_trimmed.is_empty() {
                for seg in rest_trimmed.split(['/', '\\']) {
                    if seg.is_empty() || seg == "." {
                        continue;
                    }
                    if seg == ".." {
                        return Err(SaveError::InvalidPathTemplate(format!(
                            "parent traversal not allowed in template `{trimmed}`"
                        )));
                    }
                    out.push(seg);
                }
            }
            return Ok(out);
        }

        // Plain path fallback (relative paths resolve against install_dir if present).
        let normalized = trimmed.replace('\\', "/");
        let p = Path::new(&normalized);
        if p.is_relative() {
            if let Some(install) = &self.install_dir {
                return Ok(install.join(p));
            }
        }
        Ok(PathBuf::from(normalized))
    }

    /// Collapses a concrete local path into the most specific portable `{token}/...` template.
    pub fn to_template(&self, path: &Path) -> String {
        let candidates: [(&str, Option<&PathBuf>); 6] = [
            ("{install}", self.install_dir.as_ref()),
            ("{roaming}", self.roaming_dir.as_ref()),
            ("{local}", self.local_dir.as_ref()),
            ("{data}", self.data_dir.as_ref()),
            ("{documents}", self.documents_dir.as_ref()),
            ("{home}", self.home_dir.as_ref()),
        ];

        let mut best: Option<(&str, usize, PathBuf)> = None;
        for (token, maybe_base) in candidates {
            let Some(base) = maybe_base else {
                continue;
            };
            if let Ok(rel) = path.strip_prefix(base) {
                let base_len = base.as_os_str().len();
                let replace = best
                    .as_ref()
                    .is_none_or(|(_, best_len, _)| base_len > *best_len);
                if replace {
                    best = Some((token, base_len, rel.to_path_buf()));
                }
            }
        }

        if let Some((token, _, rel)) = best {
            let rel_str = path_to_forward_slashes(&rel);
            if rel_str.is_empty() {
                token.to_string()
            } else {
                format!("{token}/{rel_str}")
            }
        } else {
            path_to_forward_slashes(path)
        }
    }
}

/// Single file record stored inside [`RvSaveManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RvSaveFileEntry {
    /// Forward-slash relative path inside the ZIP archive.
    pub path: String,
    pub size_bytes: u64,
    /// Lowercase hex SHA-256 of the file contents.
    pub sha256: String,
}

/// Metadata written to `rvsave.json` inside every save archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RvSaveManifest {
    pub schema_version: u32,
    pub game_slug: String,
    pub device_id: String,
    #[serde(default)]
    pub path_template: Option<String>,
    pub created_at: u64,
    /// Deterministic SHA-256 across sorted relative paths and file hashes.
    pub content_hash: String,
    pub file_count: u32,
    pub total_bytes: u64,
    pub files: Vec<RvSaveFileEntry>,
}

/// Result returned by [`restore_save_archive_safely`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreResult {
    pub manifest: Option<RvSaveManifest>,
    pub backup_path: Option<PathBuf>,
    pub restored_files: usize,
}

/// Returns `true` if `path` has a file extension listed in [`NOT_SAVES`] (case-insensitive).
pub fn is_blocked_save_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let dot_ext = format!(".{}", ext.to_ascii_lowercase());
    NOT_SAVES.contains(&dot_ext.as_str())
}

/// Returns `true` if `dir_name` matches [`NOT_SAVE_DIRS`] (case-insensitive).
pub fn is_blocked_save_dir(dir_name: &str) -> bool {
    let lower = dir_name.to_ascii_lowercase();
    NOT_SAVE_DIRS.iter().any(|blocked| *blocked == lower)
}

/// Returns `true` if any component in `rel_path` matches [`NOT_SAVE_DIRS`].
pub fn has_blocked_save_dir_component(rel_path: &Path) -> bool {
    rel_path.components().any(|comp| match comp {
        Component::Normal(name) => name.to_str().is_some_and(is_blocked_save_dir),
        _ => false,
    })
}

/// Validates and normalizes an archive entry path, blocking zip-slip traversal and absolute paths.
pub fn sanitize_archive_rel_path(raw: &str) -> Result<PathBuf, SaveError> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(SaveError::UnsafeArchivePath(raw.to_string()));
    }

    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(SaveError::UnsafeArchivePath(raw.to_string()));
    }

    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(SaveError::UnsafeArchivePath(raw.to_string()));
    }

    let mut clean = PathBuf::new();
    for (idx, segment) in trimmed.split('/').enumerate() {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(SaveError::UnsafeArchivePath(raw.to_string()));
        }
        // Reject Windows drive prefixes like `C:` or `D:foo`.
        if idx == 0 && segment.contains(':') {
            return Err(SaveError::UnsafeArchivePath(raw.to_string()));
        }
        clean.push(segment);
    }

    if clean.as_os_str().is_empty() {
        return Err(SaveError::UnsafeArchivePath(raw.to_string()));
    }

    Ok(clean)
}

/// Computes a deterministic SHA-256 `content_hash` across sorted relative paths and file hashes.
pub fn compute_content_hash(entries: &[RvSaveFileEntry]) -> String {
    let mut sorted: Vec<&RvSaveFileEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));

    let mut hasher = Sha256::new();
    for entry in sorted {
        hasher.update(entry.path.as_bytes());
        hasher.update(b"\0");
        hasher.update(entry.size_bytes.to_le_bytes());
        hasher.update(b"\0");
        hasher.update(entry.sha256.as_bytes());
        hasher.update(b"\n");
    }
    hex_encode(&hasher.finalize())
}

/// Computes the deterministic `content_hash` for all eligible save files under `save_dir`.
pub fn compute_directory_content_hash(save_dir: &Path) -> Result<String, SaveError> {
    let collected = collect_save_files(save_dir)?;
    let entries: Vec<RvSaveFileEntry> = collected.into_iter().map(|(_, e)| e).collect();
    Ok(compute_content_hash(&entries))
}

/// Collects all eligible save files inside `save_dir`, sorted deterministically by archive path.
pub fn collect_save_files(save_dir: &Path) -> Result<Vec<(PathBuf, RvSaveFileEntry)>, SaveError> {
    if !save_dir.is_dir() {
        return Err(SaveError::InvalidSourceDir(save_dir.to_path_buf()));
    }

    let mut collected = Vec::new();
    let walker = WalkDir::new(save_dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_type().is_dir() {
                return entry
                    .file_name()
                    .to_str()
                    .is_none_or(|name| !is_blocked_save_dir(name));
            }
            true
        });

    for entry_res in walker {
        let entry = entry_res?;
        if !entry.file_type().is_file() {
            continue;
        }
        let abs_path = entry.path();
        let rel_path = abs_path
            .strip_prefix(save_dir)
            .map_err(|_| SaveError::InvalidSourceDir(save_dir.to_path_buf()))?;

        if has_blocked_save_dir_component(rel_path) {
            continue;
        }
        if is_blocked_save_extension(abs_path) {
            continue;
        }

        let archive_rel = path_to_forward_slashes(rel_path);
        if archive_rel == RVSAVE_MANIFEST_FILENAME {
            continue;
        }

        let (size_bytes, sha256) = hash_file(abs_path)?;
        collected.push((
            abs_path.to_path_buf(),
            RvSaveFileEntry {
                path: archive_rel,
                size_bytes,
                sha256,
            },
        ));
    }

    collected.sort_by(|a, b| a.1.path.cmp(&b.1.path));

    if collected.is_empty() {
        return Err(SaveError::NoSaveFilesFound(save_dir.to_path_buf()));
    }

    Ok(collected)
}

/// Packs all eligible save files under `save_dir` into an in-memory ZIP archive with `rvsave.json`.
pub fn pack_save_bytes(
    save_dir: &Path,
    game_slug: &str,
    device_id: &str,
    path_template: Option<&str>,
) -> Result<(Vec<u8>, RvSaveManifest), SaveError> {
    let files = collect_save_files(save_dir)?;
    let entries: Vec<RvSaveFileEntry> = files.iter().map(|(_, e)| e.clone()).collect();
    let content_hash = compute_content_hash(&entries);
    let total_bytes: u64 = entries.iter().map(|e| e.size_bytes).sum();
    let file_count = u32::try_from(entries.len()).unwrap_or(u32::MAX);

    let manifest = RvSaveManifest {
        schema_version: RVSAVE_MANIFEST_SCHEMA_VERSION,
        game_slug: game_slug.to_string(),
        device_id: device_id.to_string(),
        path_template: path_template.map(ToString::to_string),
        created_at: unix_epoch_secs(),
        content_hash,
        file_count,
        total_bytes,
        files: entries,
    };

    let mut buffer = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buffer);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        for (abs_path, entry) in &files {
            writer.start_file(&entry.path, options)?;
            let mut f = File::open(abs_path)?;
            std::io::copy(&mut f, &mut writer)?;
        }

        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
        writer.start_file(RVSAVE_MANIFEST_FILENAME, options)?;
        writer.write_all(&manifest_bytes)?;
        writer.finish()?;
    }

    Ok((buffer.into_inner(), manifest))
}

/// Packs all eligible save files under `save_dir` into `archive_path` on disk.
pub fn pack_save_archive(
    save_dir: &Path,
    archive_path: &Path,
    game_slug: &str,
    device_id: &str,
    path_template: Option<&str>,
) -> Result<RvSaveManifest, SaveError> {
    let (bytes, manifest) = pack_save_bytes(save_dir, game_slug, device_id, path_template)?;
    if let Some(parent) = archive_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(archive_path, bytes)?;
    Ok(manifest)
}

/// Validates every entry in a ZIP archive and parses its embedded `rvsave.json` manifest.
pub fn inspect_save_bytes(bytes: &[u8]) -> Result<RvSaveManifest, SaveError> {
    let cursor = Cursor::new(bytes);
    let mut archive = ZipArchive::new(cursor)?;

    let mut manifest: Option<RvSaveManifest> = None;
    for idx in 0..archive.len() {
        let mut file = archive.by_index(idx)?;
        if file.unix_mode().is_some_and(|m| (m & 0o170000) == 0o120000) {
            return Err(SaveError::SymlinkNotAllowed(file.name().to_string()));
        }
        let rel = sanitize_archive_rel_path(file.name())?;
        if rel == Path::new(RVSAVE_MANIFEST_FILENAME) && !file.is_dir() {
            let mut raw = String::new();
            file.read_to_string(&mut raw)?;
            manifest = Some(serde_json::from_str(&raw)?);
        }
    }

    manifest.ok_or(SaveError::Zip(zip::result::ZipError::FileNotFound))
}

/// Reads and validates a save ZIP archive from disk.
pub fn inspect_save_archive(archive_path: &Path) -> Result<RvSaveManifest, SaveError> {
    let bytes = fs::read(archive_path)?;
    inspect_save_bytes(&bytes)
}

/// Extracts a save ZIP buffer safely into `target_dir` after pre-validating all paths and hashes.
pub fn extract_save_bytes(
    bytes: &[u8],
    target_dir: &Path,
) -> Result<(Option<RvSaveManifest>, usize), SaveError> {
    extract_save_bytes_with_limit(bytes, target_dir, DEFAULT_MAX_EXTRACT_BYTES)
}

/// Extracts a save ZIP buffer safely into `target_dir` with a configurable uncompressed byte limit.
pub fn extract_save_bytes_with_limit(
    bytes: &[u8],
    target_dir: &Path,
    max_extract_bytes: u64,
) -> Result<(Option<RvSaveManifest>, usize), SaveError> {
    let cursor = Cursor::new(bytes);
    let mut archive = ZipArchive::new(cursor)?;

    // First pass: validate every entry path, symlink status, size budget, and optional manifest.
    let mut total_uncompressed: u64 = 0;
    let mut manifest: Option<RvSaveManifest> = None;

    for idx in 0..archive.len() {
        let mut file = archive.by_index(idx)?;
        if file.unix_mode().is_some_and(|m| (m & 0o170000) == 0o120000) {
            return Err(SaveError::SymlinkNotAllowed(file.name().to_string()));
        }
        let clean_rel = sanitize_archive_rel_path(file.name())?;
        total_uncompressed = total_uncompressed.saturating_add(file.size());
        if total_uncompressed > max_extract_bytes {
            return Err(SaveError::ArchiveTooLarge {
                total_bytes: total_uncompressed,
                max_bytes: max_extract_bytes,
            });
        }

        if clean_rel == Path::new(RVSAVE_MANIFEST_FILENAME) && !file.is_dir() {
            let mut raw = String::new();
            file.read_to_string(&mut raw)?;
            manifest = Some(serde_json::from_str(&raw)?);
        }
    }

    let expected_hashes: HashMap<String, String> = manifest
        .as_ref()
        .map(|m| {
            m.files
                .iter()
                .map(|f| (f.path.clone(), f.sha256.clone()))
                .collect()
        })
        .unwrap_or_default();

    fs::create_dir_all(target_dir)?;

    let mut restored_files = 0usize;
    for idx in 0..archive.len() {
        let mut file = archive.by_index(idx)?;
        let clean_rel = sanitize_archive_rel_path(file.name())?;
        if clean_rel == Path::new(RVSAVE_MANIFEST_FILENAME) {
            continue;
        }

        let dest = target_dir.join(&clean_rel);
        if file.is_dir() {
            fs::create_dir_all(&dest)?;
            continue;
        }

        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut out_bytes = Vec::with_capacity(usize::try_from(file.size()).unwrap_or(0));
        file.read_to_end(&mut out_bytes)?;

        let rel_key = path_to_forward_slashes(&clean_rel);
        if let Some(expected) = expected_hashes.get(&rel_key) {
            let actual = hex_encode(&Sha256::digest(&out_bytes));
            if &actual != expected {
                return Err(SaveError::IntegrityMismatch {
                    path: rel_key,
                    expected: expected.clone(),
                    actual,
                });
            }
        }

        fs::write(&dest, &out_bytes)?;
        restored_files += 1;
    }

    Ok((manifest, restored_files))
}

/// Extracts a save ZIP archive from disk safely into `target_dir`.
pub fn extract_save_archive(
    archive_path: &Path,
    target_dir: &Path,
) -> Result<(Option<RvSaveManifest>, usize), SaveError> {
    let bytes = fs::read(archive_path)?;
    extract_save_bytes(&bytes, target_dir)
}

/// Creates a local timestamped pre-restore backup ZIP of `save_dir` under `backup_root/<game_slug>/`.
///
/// Returns `Ok(None)` when `save_dir` does not exist or contains no eligible save files.
pub fn backup_local_saves(
    save_dir: &Path,
    backup_root: &Path,
    game_slug: &str,
) -> Result<Option<PathBuf>, SaveError> {
    validate_slug_for_path(game_slug)?;

    if !save_dir.is_dir() {
        return Ok(None);
    }

    let (bytes, manifest) = match pack_save_bytes(save_dir, game_slug, "local-backup", None) {
        Ok(res) => res,
        Err(SaveError::NoSaveFilesFound(_)) => return Ok(None),
        Err(err) => return Err(err),
    };

    let short_hash: String = manifest.content_hash.chars().take(8).collect();
    let game_backup_dir = backup_root.join(game_slug);
    fs::create_dir_all(&game_backup_dir)?;

    let base_name = format!("backup-{}-{short_hash}", manifest.created_at);
    let mut candidate = game_backup_dir.join(format!("{base_name}.zip"));
    let mut suffix = 1u32;
    while candidate.exists() {
        candidate = game_backup_dir.join(format!("{base_name}-{suffix}.zip"));
        suffix += 1;
    }

    fs::write(&candidate, bytes)?;
    Ok(Some(candidate))
}

/// Safely restores a cloud save archive into `target_save_dir`:
/// 1. Validates archive entries and `rvsave.json` before mutating disk.
/// 2. Automatically backs up existing local saves in `target_save_dir` via [`backup_local_saves`].
/// 3. Extracts the validated save archive into `target_save_dir`.
pub fn restore_save_archive_safely(
    archive_path: &Path,
    target_save_dir: &Path,
    backup_root: &Path,
    game_slug: &str,
) -> Result<RestoreResult, SaveError> {
    validate_slug_for_path(game_slug)?;
    let bytes = fs::read(archive_path)?;

    // Validate before modifying local saves or creating a backup.
    let _ = inspect_save_bytes(&bytes)?;

    let backup_path = backup_local_saves(target_save_dir, backup_root, game_slug)?;
    let (manifest, restored_files) = extract_save_bytes(&bytes, target_save_dir)?;

    Ok(RestoreResult {
        manifest,
        backup_path,
        restored_files,
    })
}

fn validate_slug_for_path(slug: &str) -> Result<(), SaveError> {
    if slug.is_empty()
        || slug == "."
        || slug == ".."
        || slug.contains(['/', '\\', '\0', ':'])
    {
        return Err(SaveError::InvalidSlug(slug.to_string()));
    }
    Ok(())
}

fn hash_file(path: &Path) -> Result<(u64, String), SaveError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;

    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        hasher.update(&buf[..n]);
    }

    Ok((total, hex_encode(&hasher.finalize())))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn path_to_forward_slashes(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn unix_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn blocklist_filters_non_saves_and_dirs() {
        let dir = tempdir().unwrap();
        let save_root = dir.path().join("saves");
        fs::create_dir_all(save_root.join("slot1")).unwrap();
        fs::create_dir_all(save_root.join("ShaderCache")).unwrap();
        fs::create_dir_all(save_root.join("Logs")).unwrap();
        fs::create_dir_all(save_root.join(".backups")).unwrap();
        fs::create_dir_all(save_root.join("mods")).unwrap();

        fs::write(save_root.join("slot1/zelda.sav"), b"save-bytes-1").unwrap();
        fs::write(save_root.join("profile.bin"), b"profile").unwrap();
        // Blocked extensions
        for ext in [
            "game.exe",
            "plugin.DLL",
            "lib.so",
            "rom.z64",
            "rom.n64",
            "rom.v64",
            "disc.iso",
            "game.nsp",
            "game.xci",
            "game.rvz",
            "game.chd",
            "run.log",
            "scratch.tmp",
            "clip.mp4",
            "old.zip",
            "old.7z",
            "old.rar",
        ] {
            fs::write(save_root.join(ext), b"ignored").unwrap();
        }
        // Blocked directories
        fs::write(save_root.join("ShaderCache/compiled.bin"), b"cache").unwrap();
        fs::write(save_root.join("Logs/latest.txt"), b"log").unwrap();
        fs::write(save_root.join(".backups/old.sav"), b"backup").unwrap();
        fs::write(save_root.join("mods/hd.pak"), b"mod").unwrap();

        let collected = collect_save_files(&save_root).unwrap();
        let paths: Vec<String> = collected.into_iter().map(|(_, e)| e.path).collect();
        assert_eq!(paths, vec!["profile.bin", "slot1/zelda.sav"]);
    }

    #[test]
    fn deterministic_content_hash_across_directories() {
        let dir1 = tempdir().unwrap();
        let dir2 = tempdir().unwrap();

        fs::create_dir_all(dir1.path().join("nested")).unwrap();
        fs::create_dir_all(dir2.path().join("nested")).unwrap();

        fs::write(dir1.path().join("b.sav"), b"bravo").unwrap();
        fs::write(dir1.path().join("nested/a.sav"), b"alpha").unwrap();

        // Create in opposite order in dir2
        fs::write(dir2.path().join("nested/a.sav"), b"alpha").unwrap();
        fs::write(dir2.path().join("b.sav"), b"bravo").unwrap();

        let (_, m1) = pack_save_bytes(dir1.path(), "mm-recomp", "dev-1", None).unwrap();
        let (_, m2) = pack_save_bytes(dir2.path(), "mm-recomp", "dev-2", None).unwrap();

        assert_eq!(m1.content_hash, m2.content_hash);
        assert_eq!(m1.file_count, 2);
        assert_eq!(m1.total_bytes, 10);
    }

    #[test]
    fn zip_slip_guard_rejects_traversal_and_absolute_paths() {
        for bad in [
            "../evil.txt",
            "a/../../evil.txt",
            "..\\evil.txt",
            "/etc/passwd",
            "\\Windows\\System32\\cmd.exe",
            "C:\\evil.txt",
            "C:evil.txt",
            "",
            "foo/\0/bar",
        ] {
            assert!(
                sanitize_archive_rel_path(bad).is_err(),
                "expected zip-slip rejection for `{bad}`"
            );
        }

        assert_eq!(
            sanitize_archive_rel_path("slot1\\save.bin").unwrap(),
            PathBuf::from("slot1").join("save.bin")
        );

        // Build malicious zip in memory and ensure extraction fails without writing outside target_dir.
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut w = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default();
            w.start_file("../../escape.txt", opts).unwrap();
            w.write_all(b"pwned").unwrap();
            w.finish().unwrap();
        }

        let target = tempdir().unwrap();
        let err = extract_save_bytes(&cursor.into_inner(), target.path()).unwrap_err();
        assert!(matches!(err, SaveError::UnsafeArchivePath(_)));
        assert!(!target.path().join("escape.txt").exists());
    }

    #[test]
    fn portable_path_template_round_trip() {
        let ctx = PortablePathContext {
            install_dir: Some(PathBuf::from("/games/mm-recomp")),
            data_dir: Some(PathBuf::from("/home/user/.local/share")),
            local_dir: Some(PathBuf::from("/home/user/.local/share")),
            roaming_dir: Some(PathBuf::from("/home/user/.config")),
            documents_dir: Some(PathBuf::from("/home/user/Documents")),
            home_dir: Some(PathBuf::from("/home/user")),
        };

        assert_eq!(
            ctx.resolve_template("{install}/save-profiles/default")
                .unwrap(),
            PathBuf::from("/games/mm-recomp/save-profiles/default")
        );
        assert_eq!(
            ctx.resolve_template("{roaming}\\Zelda64Recompiled")
                .unwrap(),
            PathBuf::from("/home/user/.config/Zelda64Recompiled")
        );
        assert_eq!(
            ctx.to_template(&PathBuf::from("/games/mm-recomp/saves")),
            "{install}/saves"
        );
        assert_eq!(
            ctx.to_template(&PathBuf::from("/home/user/Documents/MySaves")),
            "{documents}/MySaves"
        );
        assert!(matches!(
            ctx.resolve_template("{unknown}/saves"),
            Err(SaveError::InvalidPathTemplate(_))
        ));
    }

    #[test]
    fn pre_restore_backup_and_safe_restore() {
        let tmp = tempdir().unwrap();
        let local_saves = tmp.path().join("game/saves");
        let cloud_src = tmp.path().join("cloud_src");
        let backup_root = tmp.path().join(".backups");
        let archive_path = tmp.path().join("cloud.zip");

        fs::create_dir_all(&local_saves).unwrap();
        fs::create_dir_all(&cloud_src).unwrap();

        fs::write(local_saves.join("slot0.sav"), b"local-progress").unwrap();
        fs::write(cloud_src.join("slot0.sav"), b"cloud-progress").unwrap();

        let packed_manifest = pack_save_archive(
            &cloud_src,
            &archive_path,
            "mm-recomp",
            "desktop-2",
            Some("{install}/saves"),
        )
        .unwrap();

        let result =
            restore_save_archive_safely(&archive_path, &local_saves, &backup_root, "mm-recomp")
                .unwrap();

        assert_eq!(result.restored_files, 1);
        assert_eq!(
            result.manifest.unwrap().content_hash,
            packed_manifest.content_hash
        );
        assert_eq!(
            fs::read(local_saves.join("slot0.sav")).unwrap(),
            b"cloud-progress"
        );

        let backup_zip = result.backup_path.expect("expected pre-restore backup");
        assert!(backup_zip.exists());

        let restored_backup_dir = tmp.path().join("verify_backup");
        extract_save_archive(&backup_zip, &restored_backup_dir).unwrap();
        assert_eq!(
            fs::read(restored_backup_dir.join("slot0.sav")).unwrap(),
            b"local-progress"
        );
    }

    #[test]
    fn integrity_mismatch_is_detected() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("save.dat"), b"original").unwrap();

        let (mut bytes, mut manifest) =
            pack_save_bytes(&src, "test-game", "dev-1", None).unwrap();
        manifest.files[0].sha256 = "0".repeat(64);

        // Rewrite zip with tampered manifest hash
        let mut out_cursor = Cursor::new(Vec::new());
        {
            let mut reader = ZipArchive::new(Cursor::new(&bytes)).unwrap();
            let mut writer = ZipWriter::new(&mut out_cursor);
            let opts = SimpleFileOptions::default();
            let mut f = reader.by_name("save.dat").unwrap();
            let mut data = Vec::new();
            f.read_to_end(&mut data).unwrap();
            writer.start_file("save.dat", opts).unwrap();
            writer.write_all(&data).unwrap();
            writer.start_file(RVSAVE_MANIFEST_FILENAME, opts).unwrap();
            writer
                .write_all(&serde_json::to_vec(&manifest).unwrap())
                .unwrap();
            writer.finish().unwrap();
        }
        bytes = out_cursor.into_inner();

        let dest = tmp.path().join("dest");
        let err = extract_save_bytes(&bytes, &dest).unwrap_err();
        assert!(matches!(err, SaveError::IntegrityMismatch { .. }));
    }
}
