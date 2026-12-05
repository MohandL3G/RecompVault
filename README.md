# RecompVault (`v0.0.1-pre-release`)

**RecompVault** is a self-hosted cloud save synchronization server, playtime tracker, and cross-platform desktop launcher built for native PC ports and static recompilation projects (such as N64 Recompiled, Ship of Harkinian, and standalone PC decomps), featuring native **TrophyVault** export integration.

---

## Features

- **Cross-Platform Desktop Launcher (`apps/desktop`)** — Built with Tauri v2 (`0.0.1`):
  - **Local Folder Auto-Detection** (`recomplauncher.json` / `recompvault.json` & heuristic scanner) automatically suggests title, executable, launch arguments, environment variables, and save directories (`save-profiles/*`, `saves`, `recompdata`, etc.) while excluding uninstallers and crash handlers.
  - **Deterministic Save Archival & Zip-Slip Protection** — Packs save files into ZIP archives containing `rvsave.json` and a deterministic SHA-256 `content_hash`, filtering out ROMs, executables, logs, and shader caches.
  - **Conflict Detection & Safe Restore** — Pre-launch and manual cloud sync checks compare local and cloud hashes, automatically pulling clean updates and prompting you (`Keep Local`, `Use Cloud`, `Keep Both`, or `Cancel`) when saves diverge. Every cloud restore automatically writes a local safety backup under `.backups/<slug>/` (retaining the newest 10 archives).
  - **Playtime & Session Telemetry** — Tracks session duration (`>= 10s`), updates local stats, and pushes monotonic playtime updates to the server (with automatic offline queuing).
  - **System Tray Support** — Optional minimize/close-to-tray behavior with quick Show/Quit controls.
- **Self-Hosted Backend API & Web Portal (`crates/api`)**:
  - **PostgreSQL 18 + RustFS S3 Storage** — Stores user/device/game metadata in PostgreSQL and immutable save ZIP snapshots in S3-compatible RustFS (`recompvault` bucket).
  - **Auth, Devices & Scoped API Keys** — Argon2id passwords, HS256 JWT sessions, first-user admin bootstrap, and scoped `rv_...` API keys for headless integrations.
  - **TrophyVault Export Endpoint** — `GET /api/v1/export/trophyvault` (`schema_version: 1`) exports aggregated cross-device playtime and session telemetry for **TrophyVault**.
  - **Built-in Web Account Portal** — Cyber-Tactical dark UI served directly from `/` for managing sessions, devices, cloud save snapshots, and TrophyVault API keys.

---

## Workspace Structure

```text
RecompVault/
├── Cargo.toml                  # Rust workspace (crates/core, crates/api)
├── crates/
│   ├── core/                   # Shared DTOs, manifest auto-detector, safe ZIP save engine
│   └── api/                    # Axum REST API, SQLx Postgres migrations, RustFS S3 client, web UI
├── apps/
│   └── desktop/                # Independent Tauri v2 desktop app (src-tauri + vanilla HTML/CSS/JS UI)
├── Dockerfile
├── docker-compose.yml
└── .github/workflows/ci-release.yml
```

---

## Self-Hosted CT 100 Deployment

RecompVault's backend API runs in Docker Compose alongside PostgreSQL 18 and connects to RustFS object storage (`http://192.168.0.100:9000`, bucket `recompvault`):

1. Copy `.env.example` to `.env` inside `/root/compose/recompvault/` and configure:
   - `POSTGRES_PASSWORD` / `DATABASE_URL`
   - `JWT_SECRET`
   - `S3_ENDPOINT=http://192.168.0.100:9000`
   - `S3_BUCKET=recompvault`
   - `S3_ACCESS_KEY` & `S3_SECRET_KEY`
   - `ALLOW_REGISTRATION=false` (the very first registered account automatically receives `admin` role)
2. Start the stack:
   ```bash
   docker compose pull && docker compose up -d
   ```
3. Default public API endpoint for the desktop client: `https://recompapi.mohandl3g.ly` (port `5060` behind reverse proxy).

---

## Desktop Usage

1. Download the `0.0.1-pre-release` bundle for your OS from [GitHub Releases](https://github.com/MohandL3G/RecompVault/releases/tag/0.0.1-pre-release):
   - **Windows x64**: NSIS Installer (`RecompVault_0.0.1_x64-setup.exe`) or Portable ZIP (`RecompVault_0.0.1_x64-portable.zip`)
   - **Linux x64**: `.deb` package or `.AppImage`
2. Open **Settings** to configure your server URL (`https://recompapi.mohandl3g.ly`), sign in or complete first-time admin setup, and set your device name.
3. Click **+ Add Game** -> **Browse Folder** to scan any recomp/port directory, verify the detected executable and save template, and click **Play**.

### Screenshots

_Desktop Library & Save Sync UI screenshots will be attached here after pre-release verification._

---

## Development & Testing

```bash
# Run core & API tests + clippy
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Run desktop backend unit tests (requires WebKit2GTK 4.1 dev libraries on Linux)
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml

# Validate desktop frontend JS syntax
node --check apps/desktop/ui/app.js
```

---

## License

MIT — see [LICENSE](./LICENSE).
