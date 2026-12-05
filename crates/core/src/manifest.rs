//! Optional `recompvault.json` / `recomplauncher.json` parsing and local folder auto-detection.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use walkdir::WalkDir;

use crate::saves::{is_blocked_save_dir, PortablePathContext};

/// Manifest filenames recognized inside a game folder (ordered by precedence).
pub const MANIFEST_FILENAMES: &[&str] = &["recompvault.json", "recomplauncher.json"];

/// Known directory names commonly used by recompilation ports and PC games for saves.
const COMMON_SAVE_DIR_NAMES: &[&str] = &[
    "saves",
    "save",
    "recompdata",
    "savedata",
    "save_data",
    "savegames",
    "user",
    "userdata",
    "sram",
    "memcard",
    "memorycard",
];

/// Executable filename substrings excluded from candidate launcher detection.
const IGNORED_EXECUTABLE_PATTERNS: &[&str] = &[
    "unins",
    "uninstall",
    "crashhandler",
    "crash_handler",
    "crashreporter",
    "crash_reporter",
    "breakpad",
    "bugsplat",
    "vcredist",
    "dxsetup",
    "dotnetfx",
    "ue4prereq",
    "redist",
];

/// Errors returned while parsing manifests or inspecting a local game directory.
#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("manifest JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("directory walk error: {0}")]
    WalkDir(#[from] walkdir::Error),
    #[error("invalid game directory: {0}")]
    InvalidDirectory(PathBuf),
}

/// Identifies which manifest file was discovered in a game folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManifestKind {
    RecompVault,
    RecompLauncher,
}

/// Launch configuration parsed from `start` inside `recomplauncher.json` / `recompvault.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartConfig {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub working_dir: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// Structured `saves` section inside a manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavesManifestConfig {
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub profile_glob: Option<String>,
}

/// Flexible `saves` representation supporting either `["{install}/saves"]` or `{ "paths": [...] }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SavesManifestField {
    Paths(Vec<String>),
    Structured(SavesManifestConfig),
}

impl SavesManifestField {
    /// Returns all save path templates declared by this manifest field.
    pub fn templates(&self) -> Vec<String> {
        match self {
            Self::Paths(paths) => paths.clone(),
            Self::Structured(cfg) => cfg.paths.clone(),
        }
    }
}

/// Optional `recomplauncher.json` or `recompvault.json` game manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameManifest {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub start: Option<StartConfig>,
    #[serde(default)]
    pub saves: Option<SavesManifestField>,
    /// Preserved for future Easy-Setup Wizard ROM/Disc verification.
    #[serde(default)]
    pub inputs: Option<serde_json::Value>,
    /// Preserved for future Easy-Setup Wizard preparation steps.
    #[serde(default)]
    pub prepare: Option<serde_json::Value>,
}

impl GameManifest {
    /// Returns the preferred human-readable title (`title`, falling back to `name`).
    pub fn display_title(&self) -> Option<&str> {
        self.title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.name.as_deref().filter(|s| !s.trim().is_empty()))
    }

    /// Returns a normalized kebab-case slug from `slug`, `id`, or title.
    pub fn resolved_slug(&self) -> Option<String> {
        self.slug
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(slugify)
            .or_else(|| {
                self.id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(slugify)
            })
            .or_else(|| self.display_title().map(slugify))
    }

    /// Returns all save path templates declared in `saves`.
    pub fn save_templates(&self) -> Vec<String> {
        self.saves
            .as_ref()
            .map(SavesManifestField::templates)
            .unwrap_or_default()
    }
}

/// Candidate game executable discovered inside a local game folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateExecutable {
    pub path: PathBuf,
    pub relative_path: String,
    pub file_name: String,
    pub score: i32,
}

/// Suggested save directory discovered from a manifest or local folder heuristics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestedSaveDir {
    pub path: PathBuf,
    pub relative_path: String,
    pub template: String,
    pub source: String,
    pub exists: bool,
}

/// Result of inspecting a local game installation folder with [`detect_game_folder`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedGameFolder {
    pub root_dir: PathBuf,
    pub manifest_path: Option<PathBuf>,
    pub manifest_kind: Option<ManifestKind>,
    pub manifest: Option<GameManifest>,
    pub suggested_title: String,
    pub suggested_slug: String,
    pub candidate_executables: Vec<CandidateExecutable>,
    pub suggested_save_dirs: Vec<SuggestedSaveDir>,
}

/// Converts an arbitrary title or folder name into a stable lowercase kebab-case slug.
pub fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_dash = false;

    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }

    while out.ends_with('-') {
        out.pop();
    }

    if out.is_empty() {
        "untitled-game".to_string()
    } else {
        out
    }
}

/// Parses a `recompvault.json` or `recomplauncher.json` string into [`GameManifest`].
pub fn parse_manifest_str(json: &str) -> Result<GameManifest, ManifestError> {
    Ok(serde_json::from_str(json)?)
}

/// Reads and parses a manifest JSON file from disk.
pub fn parse_manifest_file(path: &Path) -> Result<GameManifest, ManifestError> {
    let raw = fs::read_to_string(path)?;
    parse_manifest_str(&raw)
}

/// Checks `dir` for `recompvault.json` or `recomplauncher.json`.
pub fn find_manifest_in_dir(dir: &Path) -> Option<(PathBuf, ManifestKind)> {
    let rv = dir.join("recompvault.json");
    if rv.is_file() {
        return Some((rv, ManifestKind::RecompVault));
    }
    let rl = dir.join("recomplauncher.json");
    if rl.is_file() {
        return Some((rl, ManifestKind::RecompLauncher));
    }
    None
}

/// Returns `true` if an executable filename belongs to an uninstaller, crash handler, or redistributable.
pub fn is_ignored_executable_name(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    IGNORED_EXECUTABLE_PATTERNS
        .iter()
        .any(|pat| lower.contains(pat))
}

/// Inspects a local game folder, loading any manifest and auto-detecting candidate executables and save directories.
pub fn detect_game_folder(dir: &Path) -> Result<DetectedGameFolder, ManifestError> {
    if !dir.is_dir() {
        return Err(ManifestError::InvalidDirectory(dir.to_path_buf()));
    }

    let found_manifest = find_manifest_in_dir(dir);
    let (manifest_path, manifest_kind, manifest) = match found_manifest {
        Some((path, kind)) => {
            let parsed = parse_manifest_file(&path)?;
            (Some(path), Some(kind), Some(parsed))
        }
        None => (None, None, None),
    };

    let folder_name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Recomp Game");

    let suggested_title = manifest
        .as_ref()
        .and_then(GameManifest::display_title)
        .unwrap_or(folder_name)
        .to_string();

    let suggested_slug = manifest
        .as_ref()
        .and_then(GameManifest::resolved_slug)
        .unwrap_or_else(|| slugify(&suggested_title));

    let manifest_program = manifest
        .as_ref()
        .and_then(|m| m.start.as_ref())
        .map(|s| s.program.replace('\\', "/"));

    let candidate_executables = detect_candidate_executables(dir, manifest_program.as_deref())?;
    let suggested_save_dirs = detect_suggested_save_dirs(dir, manifest.as_ref())?;

    Ok(DetectedGameFolder {
        root_dir: dir.to_path_buf(),
        manifest_path,
        manifest_kind,
        manifest,
        suggested_title,
        suggested_slug,
        candidate_executables,
        suggested_save_dirs,
    })
}

fn detect_candidate_executables(
    dir: &Path,
    manifest_program: Option<&str>,
) -> Result<Vec<CandidateExecutable>, ManifestError> {
    let mut candidates = Vec::new();

    let walker = WalkDir::new(dir)
        .max_depth(2)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_type().is_dir() {
                return entry.file_name().to_str().is_none_or(|name| {
                    name != ".git" && name != "node_modules" && !is_blocked_save_dir(name)
                });
            }
            true
        });

    for entry_res in walker {
        let entry = entry_res?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };

        if is_ignored_executable_name(file_name) {
            continue;
        }

        let Some(base_score) = score_executable_candidate(path, file_name) else {
            continue;
        };

        let rel_path = path
            .strip_prefix(dir)
            .ok()
            .map(path_to_forward_slashes)
            .unwrap_or_else(|| file_name.to_string());

        let mut score = base_score;
        if entry.depth() == 1 {
            score += 20;
        }
        if let Some(expected) = manifest_program {
            let expected_clean = expected.trim_start_matches("./");
            if rel_path.eq_ignore_ascii_case(expected_clean)
                || file_name.eq_ignore_ascii_case(expected_clean)
            {
                score += 100;
            }
        }

        candidates.push(CandidateExecutable {
            path: path.to_path_buf(),
            relative_path: rel_path,
            file_name: file_name.to_string(),
            score,
        });
    }

    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });

    Ok(candidates)
}

fn score_executable_candidate(path: &Path, file_name: &str) -> Option<i32> {
    let lower = file_name.to_ascii_lowercase();
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());

    match ext.as_deref() {
        Some("exe") => return Some(60),
        Some("appimage") => return Some(55),
        Some("bat") | Some("cmd") | Some("sh") => return Some(25),
        Some(_) => {
            // Non-executable extensions (assets, libraries, configs, ROMs) are ignored.
            if !is_unix_executable(path) || is_non_launcher_extension(&lower) {
                return None;
            }
            return Some(40);
        }
        None => {
            if is_unix_executable(path) {
                return Some(55);
            }
        }
    }

    None
}

fn is_non_launcher_extension(lower_name: &str) -> bool {
    const NON_EXEC_EXTS: &[&str] = &[
        ".dll", ".so", ".dylib", ".pdb", ".json", ".toml", ".yaml", ".yml", ".txt", ".md", ".log",
        ".png", ".jpg", ".jpeg", ".webp", ".svg", ".ico", ".zip", ".7z", ".rar", ".iso", ".z64",
        ".n64", ".v64", ".nsp", ".xci", ".rvz", ".chd", ".pak", ".bin", ".dat", ".sav",
    ];
    NON_EXEC_EXTS.iter().any(|ext| lower_name.ends_with(ext))
}

#[cfg(unix)]
fn is_unix_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_unix_executable(_path: &Path) -> bool {
    false
}

fn detect_suggested_save_dirs(
    dir: &Path,
    manifest: Option<&GameManifest>,
) -> Result<Vec<SuggestedSaveDir>, ManifestError> {
    let ctx = PortablePathContext::from_env(Some(dir.to_path_buf()));
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut suggestions = Vec::new();

    // 1. Manifest-declared save templates.
    if let Some(m) = manifest {
        for template in m.save_templates() {
            if let Ok(resolved) = ctx.resolve_template(&template) {
                if seen_paths.insert(resolved.clone()) {
                    let rel = resolved
                        .strip_prefix(dir)
                        .ok()
                        .map(path_to_forward_slashes)
                        .unwrap_or_else(|| template.clone());
                    suggestions.push(SuggestedSaveDir {
                        exists: resolved.is_dir(),
                        path: resolved,
                        relative_path: rel,
                        template,
                        source: "manifest".to_string(),
                    });
                }
            }
        }
    }

    // 2. `save-profiles/*` subdirectories (common in N64Recompiled / Zelda64Recomp).
    let save_profiles_dir = dir.join("save-profiles");
    if save_profiles_dir.is_dir() {
        let mut profile_subdirs = Vec::new();
        for entry_res in fs::read_dir(&save_profiles_dir)? {
            let entry = entry_res?;
            let path = entry.path();
            if path.is_dir() {
                if path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(is_blocked_save_dir)
                {
                    continue;
                }
                profile_subdirs.push(path);
            }
        }
        profile_subdirs.sort();

        for sub in &profile_subdirs {
            if seen_paths.insert(sub.clone()) {
                let rel = sub
                    .strip_prefix(dir)
                    .ok()
                    .map(path_to_forward_slashes)
                    .unwrap_or_default();
                suggestions.push(SuggestedSaveDir {
                    template: ctx.to_template(sub),
                    path: sub.clone(),
                    relative_path: rel,
                    source: "save-profiles/*".to_string(),
                    exists: true,
                });
            }
        }

        if profile_subdirs.is_empty() && seen_paths.insert(save_profiles_dir.clone()) {
            suggestions.push(SuggestedSaveDir {
                template: "{install}/save-profiles".to_string(),
                path: save_profiles_dir,
                relative_path: "save-profiles".to_string(),
                source: "save-profiles".to_string(),
                exists: true,
            });
        }
    }

    // 3. Common save directory names inside the game folder (depth 1..=2).
    let walker = WalkDir::new(dir)
        .min_depth(1)
        .max_depth(2)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            if !entry.file_type().is_dir() {
                return false;
            }
            entry.file_name().to_str().is_none_or(|name| {
                name != ".git" && name != "node_modules" && !is_blocked_save_dir(name)
            })
        });

    let mut heuristic_hits = Vec::new();
    for entry_res in walker {
        let entry = entry_res?;
        let Some(name) = entry.file_name().to_str() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if COMMON_SAVE_DIR_NAMES.contains(&lower.as_str()) {
            heuristic_hits.push(entry.path().to_path_buf());
        }
    }
    heuristic_hits.sort();

    for hit in heuristic_hits {
        if seen_paths.insert(hit.clone()) {
            let rel = hit
                .strip_prefix(dir)
                .ok()
                .map(path_to_forward_slashes)
                .unwrap_or_default();
            let reason = hit
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("heuristic")
                .to_ascii_lowercase();
            suggestions.push(SuggestedSaveDir {
                template: ctx.to_template(&hit),
                path: hit,
                relative_path: rel,
                source: reason,
                exists: true,
            });
        }
    }

    Ok(suggestions)
}

fn path_to_forward_slashes(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn parses_recomplauncher_json_with_array_and_inputs() {
        let raw = r#"{
            "id": "majoras-mask-recomp",
            "title": "Majora's Mask Recompiled",
            "platform": "n64-recomp",
            "start": {
                "program": "Zelda64Recompiled.exe",
                "args": ["--fullscreen"]
            },
            "saves": ["{install}/save-profiles/default", "{roaming}/Zelda64Recompiled"],
            "inputs": [{ "name": "rom", "sha1": "deadbeef" }],
            "prepare": [{ "action": "extract" }]
        }"#;

        let manifest = parse_manifest_str(raw).unwrap();
        assert_eq!(
            manifest.display_title(),
            Some("Majora's Mask Recompiled")
        );
        assert_eq!(
            manifest.resolved_slug().as_deref(),
            Some("majoras-mask-recomp")
        );
        assert_eq!(
            manifest.start.as_ref().unwrap().program,
            "Zelda64Recompiled.exe"
        );
        assert_eq!(
            manifest.start.as_ref().unwrap().args,
            vec!["--fullscreen"]
        );
        assert_eq!(
            manifest.save_templates(),
            vec![
                "{install}/save-profiles/default",
                "{roaming}/Zelda64Recompiled"
            ]
        );
        assert!(manifest.inputs.is_some());
        assert!(manifest.prepare.is_some());
    }

    #[test]
    fn detects_game_folder_executables_and_saves_excluding_noise() {
        let tmp = tempdir().unwrap();
        let game_dir = tmp.path().join("Zelda64Recomp");
        fs::create_dir_all(&game_dir).unwrap();

        fs::write(
            game_dir.join("recomplauncher.json"),
            r#"{
                "title": "Zelda 64 Recompiled",
                "start": { "program": "Zelda64Recompiled.exe", "args": [] },
                "saves": ["{install}/save-profiles/default"]
            }"#,
        )
        .unwrap();

        // Candidate executables + noise that must be excluded
        fs::write(game_dir.join("Zelda64Recompiled.exe"), b"mz").unwrap();
        fs::write(game_dir.join("unins000.exe"), b"mz").unwrap();
        fs::write(game_dir.join("UnityCrashHandler64.exe"), b"mz").unwrap();
        fs::write(game_dir.join("SDL2.dll"), b"mz").unwrap();

        // Save directories + excluded dirs
        fs::create_dir_all(game_dir.join("save-profiles/default")).unwrap();
        fs::create_dir_all(game_dir.join("save-profiles/slot2")).unwrap();
        fs::create_dir_all(game_dir.join("saves")).unwrap();
        fs::create_dir_all(game_dir.join("recompdata")).unwrap();
        fs::create_dir_all(game_dir.join("ShaderCache")).unwrap();
        fs::create_dir_all(game_dir.join("logs")).unwrap();

        let detected = detect_game_folder(&game_dir).unwrap();
        assert_eq!(detected.manifest_kind, Some(ManifestKind::RecompLauncher));
        assert_eq!(detected.suggested_title, "Zelda 64 Recompiled");
        assert_eq!(detected.suggested_slug, "zelda-64-recompiled");

        let exe_names: Vec<&str> = detected
            .candidate_executables
            .iter()
            .map(|c| c.file_name.as_str())
            .collect();
        assert_eq!(exe_names, vec!["Zelda64Recompiled.exe"]);

        let rel_saves: Vec<&str> = detected
            .suggested_save_dirs
            .iter()
            .map(|s| s.relative_path.as_str())
            .collect();
        assert!(rel_saves.contains(&"save-profiles/default"));
        assert!(rel_saves.contains(&"save-profiles/slot2"));
        assert!(rel_saves.contains(&"saves"));
        assert!(rel_saves.contains(&"recompdata"));
        assert!(!rel_saves.contains(&"ShaderCache"));
        assert!(!rel_saves.contains(&"logs"));
    }

    #[test]
    fn detects_folder_without_manifest() {
        let tmp = tempdir().unwrap();
        let game_dir = tmp.path().join("StarFox64_Recomp");
        fs::create_dir_all(game_dir.join("save")).unwrap();
        fs::write(game_dir.join("Starship.exe"), b"mz").unwrap();

        let detected = detect_game_folder(&game_dir).unwrap();
        assert!(detected.manifest.is_none());
        assert_eq!(detected.suggested_title, "StarFox64_Recomp");
        assert_eq!(detected.suggested_slug, "starfox64-recomp");
        assert_eq!(detected.candidate_executables.len(), 1);
        assert_eq!(detected.candidate_executables[0].file_name, "Starship.exe");
        assert_eq!(detected.suggested_save_dirs.len(), 1);
        assert_eq!(detected.suggested_save_dirs[0].template, "{install}/save");
    }
}
