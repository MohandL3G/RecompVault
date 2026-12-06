# Agent Working Guide: RecompVault

**RecompVault** is a self-hosted cloud save sync, playtime tracker, and desktop launcher ecosystem for native PC ports and recompilation projects (e.g., N64 Recompiled, Ship of Harkinian, Savage Wind, etc.), with native **TrophyVault** export integration.

---

## 1. Workspace Layout

This repository is a Cargo workspace (`resolver = "2"`, `edition = "2021"`):

```text
.
├── Cargo.toml                  # Workspace root (package.version = "0.0.2")
├── AGENTS.md                   # This guide
├── .gitignore
├── crates/
│   ├── core/                   # `recompvault-core`: shared DTOs, manifest parser, safe ZIP save engine
│   └── api/                    # `recompvault-api`: Axum REST API, SQLite index, RustFS S3 client
└── apps/
    └── desktop/                # Tauri v2 desktop launcher & save-sync client (`apps/desktop/src-tauri`)
```

### Registering New Workspace Members
`Cargo.toml` starts with `members = ["crates/core"]` so `cargo test --workspace` runs cleanly during foundation setup:
- When adding `crates/api`, append `"crates/api"` to `[workspace].members` in `Cargo.toml`.
- When adding the desktop Tauri backend, append `"apps/desktop/src-tauri"` to `[workspace].members` in `Cargo.toml`.
- All workspace crates should inherit `version.workspace = true` and `edition.workspace = true`.

---

## 2. Version Freeze Rule (Strict)

- **NEVER bump `0.0.2` / `0.0.2-pre-release` unless explicitly requested by the user.**
- Keep `[workspace.package].version = "0.0.2"` across all PRs, manifests, Docker tags, and desktop configs until Mohand explicitly authorizes a version bump.

---

## 3. Git & PR Conventions

1. **Issue Tracking:**
   - Check open issues (`gh issue list`).
   - When creating issues (`gh issue create`), **ALWAYS** include `--assignee "@me"` and an appropriate label (`--label "enhancement"`, `--label "bug"`, or `--label "documentation"`).
2. **Branching:**
   - Work in dedicated feature branches (`git checkout -b <issue-number>-<short-description>`).
   - Never commit feature work directly to `main`.
3. **Commits:**
   - Use Conventional Commits (`feat:`, `fix:`, `docs:`, `chore:`, `refactor:`, `test:`, `ci:`).
4. **Pull Requests:**
   - Create PRs with `gh pr create --assignee "@me" --label "<label>"` and reference the issue (`Closes #<id>`).
   - Merge verified PRs using squash merge (`gh pr merge <PR_NUM> --squash --delete-branch`).

---

## 4. Testing

- Run the full workspace test suite before opening or merging any PR:
  ```bash
  cargo test --workspace
  ```
- Also run formatting and lints when available:
  ```bash
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  ```
- All tests must use isolated temporary directories (`tempfile`) and mock/ephemeral stores—never touch production CT 100 data or live RustFS buckets during automated tests.

---

## 5. CI/CD Workflows

- **CI Workflow (`.github/workflows/ci.yml`):** Runs `cargo fmt --check`, `cargo clippy --workspace --all-targets`, and `cargo test --workspace` on PRs and pushes to `main`.
- **Docker Publish Workflow (`.github/workflows/docker.yml`):** Builds multi-stage production container image for `recompvault-api` and publishes to GHCR (`ghcr.io/mohandl3g/recompvault`) on `main` / release tags.
- **Desktop Release Workflow (when enabled):** Builds cross-platform Tauri binaries (Windows/Linux) after all workspace tests pass.

---

## 6. CT 100 Production Docker & RustFS Layout

- **Host:** CT 100 (`master`, Docker Compose)
- **Compose directory:** `/root/compose/recompvault`
- **Persistent app data:** `/root/appdata/recompvault` (mounted to `/data` in container for SQLite DB & local state)
- **Object storage (RustFS S3):**
  - Endpoint: `http://192.168.0.100:9000`
  - Bucket: `recompvault`
- **Security:** Keep `.env` files out of Git (only `.env.example` may be committed). Never log, print, or commit S3 credentials, JWT secrets, or API keys.
