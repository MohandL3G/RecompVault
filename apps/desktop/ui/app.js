const state = {
  games: [],
  settings: null,
  activePlatform: "all",
  searchQuery: "",
  sortBy: "last_played",
  selectedSlug: null,
  authTab: "signin",
  pendingConflictSlug: null,
  conflictActionSource: "launch", // "launch" | "sync"
  startingSlugs: new Set(),
  devtoolsEnabled: false,
};

function tauriCore() {
  return window.__TAURI__?.core;
}

function tauriDialog() {
  return window.__TAURI__?.dialog;
}

function tauriEvent() {
  return window.__TAURI__?.event;
}

async function invokeCmd(cmd, args = {}) {
  const core = tauriCore();
  if (!core?.invoke) {
    throw new Error("Tauri runtime API unavailable");
  }
  return core.invoke(cmd, args);
}

function $(id) {
  return document.getElementById(id);
}

function escapeHtml(str) {
  return String(str ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function showToast(message, kind = "ok") {
  const stack = $("toastStack");
  const el = document.createElement("div");
  el.className = `toast ${kind}`;
  el.textContent = message;
  stack.appendChild(el);
  setTimeout(() => {
    el.remove();
  }, 4200);
}

function formatPlaytime(minutes) {
  const m = Number(minutes || 0);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  const rem = m % 60;
  return rem === 0 ? `${h}h` : `${h}h ${rem}m`;
}

function formatEpoch(epochSec) {
  if (!epochSec) return "Never";
  try {
    return new Date(Number(epochSec) * 1000).toLocaleString();
  } catch {
    return String(epochSec);
  }
}

function formatBytes(bytes) {
  const n = Number(bytes || 0);
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

function makeMonogram(title) {
  const words = String(title || "RV")
    .trim()
    .split(/\s+/)
    .filter(Boolean);
  if (words.length >= 2) {
    return (words[0][0] + words[1][0]).toUpperCase();
  }
  return String(title || "RV").slice(0, 2).toUpperCase();
}

function parseLaunchArgs(raw) {
  const text = String(raw || "").trim();
  if (!text) return [];
  const args = [];
  const regex = /"([^"]*)"|'([^']*)'|(\S+)/g;
  let match;
  while ((match = regex.exec(text)) !== null) {
    args.push(match[1] ?? match[2] ?? match[3]);
  }
  return args;
}

function parseEnvVars(raw) {
  const env = {};
  const lines = String(raw || "").split(/\r?\n/);
  for (const line of lines) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    const eq = trimmed.indexOf("=");
    if (eq > 0) {
      const k = trimmed.slice(0, eq).trim();
      const v = trimmed.slice(eq + 1).trim();
      if (k) env[k] = v;
    }
  }
  return env;
}

function formatEnvVars(envMap) {
  if (!envMap || typeof envMap !== "object") return "";
  return Object.entries(envMap)
    .map(([k, v]) => `${k}=${v}`)
    .join("\n");
}

function openModal(id) {
  $(id)?.classList.remove("hidden");
}

function closeModal(id) {
  $(id)?.classList.add("hidden");
}

function renderSidebarStatsAndFilters() {
  const totalGames = state.games.length;
  const totalMinutes = state.games.reduce((acc, g) => acc + (g.playtime_minutes || 0), 0);
  $("statTotalGames").textContent = String(totalGames);
  $("statTotalHours").textContent = formatPlaytime(totalMinutes);
  $("statPendingSync").textContent = String(state.settings?.pending_playtime_count || 0);

  const platforms = Array.from(
    new Set(state.games.map((g) => g.platform).filter(Boolean))
  ).sort();

  const container = $("platformFilters");
  const btns = [
    `<button class="filter-btn ${state.activePlatform === "all" ? "active" : ""}" data-platform="all">All Games (${totalGames})</button>`,
    ...platforms.map((p) => {
      const count = state.games.filter((g) => g.platform === p).length;
      const active = state.activePlatform === p ? "active" : "";
      return `<button class="filter-btn ${active}" data-platform="${escapeHtml(p)}">${escapeHtml(p)} (${count})</button>`;
    }),
  ];
  container.innerHTML = btns.join("");
}

function getFilteredSortedGames() {
  const q = state.searchQuery.trim().toLowerCase();
  let list = state.games.filter((g) => {
    if (state.activePlatform !== "all" && g.platform !== state.activePlatform) {
      return false;
    }
    if (!q) return true;
    return (
      g.title.toLowerCase().includes(q) ||
      g.slug.toLowerCase().includes(q) ||
      g.platform.toLowerCase().includes(q)
    );
  });

  list = [...list];
  if (state.sortBy === "title") {
    list.sort((a, b) => a.title.localeCompare(b.title));
  } else if (state.sortBy === "playtime") {
    list.sort((a, b) => (b.playtime_minutes || 0) - (a.playtime_minutes || 0));
  } else {
    list.sort(
      (a, b) =>
        (b.last_played || 0) - (a.last_played || 0) || a.title.localeCompare(b.title)
    );
  }
  return list;
}

function renderGameGrid() {
  const grid = $("gameGrid");
  const empty = $("emptyState");
  const list = getFilteredSortedGames();

  if (state.games.length === 0) {
    empty.classList.remove("hidden");
    grid.innerHTML = "";
    return;
  }

  empty.classList.add("hidden");
  if (list.length === 0) {
    grid.innerHTML = `<div class="muted-text">No games match the current filter.</div>`;
    return;
  }

  grid.innerHTML = list
    .map((g) => {
      const isStarting = state.startingSlugs.has(g.slug) && !g.is_running;
      const runningBadge = g.is_running
        ? `<span class="card-running-pill">RUNNING</span>`
        : isStarting
        ? `<span class="card-running-pill starting">STARTING...</span>`
        : "";
      const playLabel = g.is_running
        ? "Running..."
        : isStarting
        ? "Starting..."
        : "Play";
      const playClass =
        g.is_running || isStarting
          ? `btn btn-play ${g.is_running ? "running" : "starting"} btn-sm`
          : "btn btn-play btn-sm";
      const playDisabled = g.is_running || isStarting ? "disabled" : "";
      const syncHint = g.cloud_sync_enabled
        ? g.last_synced_hash
          ? "Cloud Synced"
          : "Sync Ready"
        : "Local Only";

      return `
        <article class="game-card" data-slug="${escapeHtml(g.slug)}">
          <div class="card-banner">
            <span class="card-platform">${escapeHtml(g.platform)}</span>
            ${runningBadge}
            <span class="card-monogram">${escapeHtml(makeMonogram(g.title))}</span>
          </div>
          <div class="card-body">
            <h3 class="card-title">${escapeHtml(g.title)}</h3>
            <div class="card-meta">
              <span>${escapeHtml(formatPlaytime(g.playtime_minutes))}</span>
              <span>${escapeHtml(g.last_played ? formatEpoch(g.last_played) : "Never played")}</span>
            </div>
            <div class="card-footer">
              <span class="sync-dot-label">${escapeHtml(syncHint)}</span>
              <button class="${playClass}" data-play-slug="${escapeHtml(g.slug)}" ${playDisabled} type="button">${playLabel}</button>
            </div>
          </div>
        </article>
      `;
    })
    .join("");
}

function renderConnectionPill() {
  const pill = $("connectionPill");
  const label = $("connectionLabel");
  if (state.settings?.authenticated && state.settings?.user) {
    pill.classList.remove("offline");
    pill.classList.add("online");
    label.textContent = `${state.settings.user.username} • Cloud`;
  } else {
    pill.classList.remove("online");
    pill.classList.add("offline");
    label.textContent = "Local Mode (Sign In)";
  }
}

async function refreshLibrary() {
  try {
    state.games = await invokeCmd("list_games");
    renderSidebarStatsAndFilters();
    renderGameGrid();
    if (state.selectedSlug && !$("detailModal").classList.contains("hidden")) {
      await openGameDetail(state.selectedSlug);
    }
  } catch (err) {
    showToast(`Failed to load library: ${err}`, "err");
  }
}

async function refreshSettings() {
  try {
    state.settings = await invokeCmd("get_account_settings");
    renderConnectionPill();
    renderSidebarStatsAndFilters();
  } catch (err) {
    showToast(`Failed to load settings: ${err}`, "err");
  }
}

function applyDetailPlayButton(playBtn, isRunning, isStarting) {
  if (!playBtn) return;
  playBtn.disabled = !!(isRunning || isStarting);
  playBtn.textContent = isRunning
    ? "Running..."
    : isStarting
    ? "Starting..."
    : "Play";
  playBtn.classList.toggle("running", !!isRunning);
  playBtn.classList.toggle("starting", !!isStarting);
}

async function openGameDetail(slug) {
  try {
    state.selectedSlug = slug;
    const game = await invokeCmd("get_game", { slug });
    $("detailPlatformBadge").textContent = game.platform || "recomp";
    $("detailTitle").textContent = game.title;
    $("detailSlug").textContent = game.slug;
    $("detailPlaytime").textContent = formatPlaytime(game.playtime_minutes);
    $("detailSessions").textContent = String(game.session_count || 0);
    $("detailLastPlayed").textContent = formatEpoch(game.last_played);
    $("detailExePath").textContent = game.exe_path || "-";
    $("detailSaveTemplate").textContent = game.save_path_template || "Not configured";
    $("detailResolvedSave").textContent = game.resolved_save_dir || "-";

    const isStarting = state.startingSlugs.has(game.slug) && !game.is_running;
    applyDetailPlayButton($("btnDetailPlay"), !!game.is_running, isStarting);

    openModal("detailModal");
    await refreshSavesPanel(slug);
  } catch (err) {
    showToast(`Error opening game details: ${err}`, "err");
  }
}

async function refreshSavesPanel(slug) {
  const localEl = $("localBackupsList");
  const cloudEl = $("cloudSnapshotsList");
  localEl.innerHTML = `<div class="muted-text">Loading...</div>`;
  cloudEl.innerHTML = `<div class="muted-text">Loading...</div>`;

  try {
    const listing = await invokeCmd("list_game_saves", { slug });
    const localShort = listing.local_hash ? listing.local_hash.slice(0, 10) : "none";
    const syncedShort = listing.last_synced_hash ? listing.last_synced_hash.slice(0, 10) : "none";
    $("detailHashes").textContent = `local: ${localShort} | synced: ${syncedShort}`;

    if (listing.local_backups.length === 0) {
      localEl.innerHTML = `<div class="muted-text">No local backups yet.</div>`;
    } else {
      localEl.innerHTML = listing.local_backups
        .map(
          (b) => `
          <div class="snapshot-item">
            <div class="snapshot-info">
              <div class="snapshot-title">${escapeHtml(b.file_name)}</div>
              <div class="snapshot-sub">${escapeHtml(formatEpoch(b.created_at))} • ${escapeHtml(formatBytes(b.size_bytes))}</div>
            </div>
            <button class="btn btn-secondary btn-sm" data-restore-source="local" data-restore-id="${escapeHtml(b.id)}" type="button">Restore</button>
          </div>
        `
        )
        .join("");
    }

    if (listing.cloud_error) {
      cloudEl.innerHTML = `<div class="muted-text">${escapeHtml(listing.cloud_error)}</div>`;
    } else if (!state.settings?.authenticated) {
      cloudEl.innerHTML = `<div class="muted-text">Sign in under Settings to view cloud snapshots.</div>`;
    } else if (listing.cloud_snapshots.length === 0) {
      cloudEl.innerHTML = `<div class="muted-text">No cloud snapshots uploaded yet.</div>`;
    } else {
      cloudEl.innerHTML = listing.cloud_snapshots
        .map(
          (s) => `
          <div class="snapshot-item">
            <div class="snapshot-info">
              <div class="snapshot-title">${escapeHtml(s.device_name || s.device_id)} (${escapeHtml(s.content_hash.slice(0, 8))})</div>
              <div class="snapshot-sub">${escapeHtml(formatEpoch(s.created_at))} • ${escapeHtml(formatBytes(s.size_bytes))}</div>
            </div>
            <button class="btn btn-secondary btn-sm" data-restore-source="cloud" data-restore-id="${escapeHtml(s.snapshot_id)}" type="button">Restore</button>
          </div>
        `
        )
        .join("");
    }
  } catch (err) {
    localEl.innerHTML = `<div class="muted-text">Failed: ${escapeHtml(err)}</div>`;
    cloudEl.innerHTML = "";
  }
}

function showConflictDialog(conflict, source = "launch") {
  state.pendingConflictSlug = conflict.game_slug;
  state.conflictActionSource = source;
  $("conflictReason").textContent = conflict.reason || "Local and cloud saves diverged.";
  $("conflictLocalHash").textContent = (conflict.local_hash || "").slice(0, 14) || "empty";
  $("conflictCloudHash").textContent = (conflict.cloud_snapshot?.content_hash || "").slice(0, 14);
  $("conflictCloudDevice").textContent =
    conflict.cloud_snapshot?.device_name || conflict.cloud_snapshot?.device_id || "unknown";
  $("conflictCloudTime").textContent = formatEpoch(conflict.cloud_snapshot?.created_at);
  openModal("conflictModal");
}

function updateLaunchButtonVisuals(slug) {
  renderGameGrid();
  if (state.selectedSlug === slug && !$("detailModal").classList.contains("hidden")) {
    const game = state.games.find((item) => item.slug === slug);
    const isRunning = !!game?.is_running;
    const isStarting = state.startingSlugs.has(slug) && !isRunning;
    applyDetailPlayButton($("btnDetailPlay"), isRunning, isStarting);
  }
}

async function handleLaunchGame(slug, conflictResolution = null) {
  if (state.startingSlugs.has(slug)) {
    return;
  }
  state.startingSlugs.add(slug);
  updateLaunchButtonVisuals(slug);

  let launched = false;
  try {
    const res = await invokeCmd("launch_game", {
      slug,
      conflictResolution,
    });
    if (res.conflict) {
      showConflictDialog(res.conflict, "launch");
      return;
    }
    if (res.cancelled) {
      showToast(res.message || "Launch cancelled.", "warn");
      return;
    }
    if (res.launched) {
      launched = true;
      await refreshLibrary();
    }
  } catch (err) {
    showToast(`Launch failed: ${err}`, "err");
  } finally {
    state.startingSlugs.delete(slug);
    if (!launched) {
      updateLaunchButtonVisuals(slug);
    }
  }
}

function resetGameForm() {
  $("formModeSlug").value = "";
  $("gameFormHeading").textContent = "Add Local Game";
  $("formInstallDir").value = "";
  $("formTitle").value = "";
  $("formPlatform").value = "recomp";
  $("formExePath").value = "";
  $("formSaveTemplate").value = "";
  $("formLaunchArgs").value = "";
  $("formSlugPreview").value = "";
  $("formSlugPreview").disabled = false;
  $("formEnvVars").value = "";
  $("formCloudSync").checked = true;
  $("scanBanner").classList.add("hidden");
  $("exeCandidatesWrap").classList.add("hidden");
  $("saveCandidatesWrap").classList.add("hidden");
}

async function openEditGameModal(slug) {
  const g = state.games.find((item) => item.slug === slug);
  if (!g) return;
  resetGameForm();
  $("formModeSlug").value = g.slug;
  $("gameFormHeading").textContent = `Edit ${g.title}`;
  $("formInstallDir").value = g.install_dir || "";
  $("formTitle").value = g.title || "";
  $("formPlatform").value = g.platform || "recomp";
  $("formExePath").value = g.exe_path || "";
  $("formSaveTemplate").value = g.save_path_template || "";
  $("formLaunchArgs").value = (g.launch_args || []).join(" ");
  $("formSlugPreview").value = g.slug;
  $("formSlugPreview").disabled = true;
  $("formEnvVars").value = formatEnvVars(g.env_vars);
  $("formCloudSync").checked = !!g.cloud_sync_enabled;
  openModal("gameFormModal");
}

async function scanSelectedFolder(folder) {
  if (!folder) return;
  try {
    const scan = await invokeCmd("scan_game_folder", { folder });
    $("formInstallDir").value = scan.root_dir;
    if (!$("formModeSlug").value) {
      $("formTitle").value = scan.suggested_title || "";
      $("formSlugPreview").value = scan.suggested_slug || "";
      $("formPlatform").value = scan.suggested_platform || "recomp";
    }
    if (scan.suggested_exe_path) {
      $("formExePath").value = scan.suggested_exe_path;
    }
    if (scan.suggested_launch_args?.length) {
      $("formLaunchArgs").value = scan.suggested_launch_args.join(" ");
    }
    if (scan.suggested_env_vars && Object.keys(scan.suggested_env_vars).length > 0) {
      $("formEnvVars").value = formatEnvVars(scan.suggested_env_vars);
    }
    if (scan.suggested_save_template) {
      $("formSaveTemplate").value = scan.suggested_save_template;
    }

    const exeSel = $("exeCandidatesSelect");
    if (scan.candidate_executables?.length > 0) {
      exeSel.innerHTML = scan.candidate_executables
        .map(
          (c) =>
            `<option value="${escapeHtml(c.path)}">${escapeHtml(c.relative_path)} (score ${c.score})</option>`
        )
        .join("");
      $("exeCandidatesWrap").classList.remove("hidden");
    } else {
      $("exeCandidatesWrap").classList.add("hidden");
    }

    const saveSel = $("saveCandidatesSelect");
    if (scan.suggested_save_dirs?.length > 0) {
      saveSel.innerHTML = scan.suggested_save_dirs
        .map(
          (s) =>
            `<option value="${escapeHtml(s.template)}">${escapeHtml(s.template)} [${escapeHtml(s.source)}]</option>`
        )
        .join("");
      $("saveCandidatesWrap").classList.remove("hidden");
    } else {
      $("saveCandidatesWrap").classList.add("hidden");
    }

    const banner = $("scanBanner");
    banner.textContent = scan.manifest_path
      ? `Manifest detected (${scan.manifest_kind}): pre-filled launcher & save settings.`
      : `Scanned folder: ${scan.candidate_executables.length} executable(s), ${scan.suggested_save_dirs.length} save candidate(s).`;
    banner.classList.remove("hidden");
  } catch (err) {
    showToast(`Folder scan failed: ${err}`, "err");
  }
}

async function openSettingsModal() {
  await refreshSettings();
  const s = state.settings;
  $("settingApiUrl").value = s.api_url || "https://recompapi.mohandl3g.ly";
  $("settingDeviceName").value = s.device_name || "";
  $("settingDeviceId").value = s.device_id || "";
  $("settingCloseToTray").checked = !!s.close_to_tray;
  $("apiTestStatus").textContent = "";

  if (s.authenticated && s.user) {
    $("signedInBox").classList.remove("hidden");
    $("authFormsBox").classList.add("hidden");
    $("accountUsername").textContent = s.user.username;
    $("accountRoleBadge").textContent = s.user.role;
    $("accountPendingCount").textContent = String(s.pending_playtime_count || 0);
  } else {
    $("signedInBox").classList.add("hidden");
    $("authFormsBox").classList.remove("hidden");
  }
  openModal("settingsModal");
}

function wireEvents() {
  // Disable browser right-click context menu outside editable inputs (unless Dev build).
  document.addEventListener("contextmenu", (e) => {
    if (state.devtoolsEnabled) {
      return;
    }
    const target = e.target;
    if (
      target instanceof Element &&
      target.closest("input, textarea, [contenteditable='true']")
    ) {
      return;
    }
    e.preventDefault();
  });

  // Enable F12 and Ctrl+Shift+I in Dev builds to open WebView DevTools.
  document.addEventListener("keydown", (e) => {
    if (!state.devtoolsEnabled) {
      return;
    }
    const isF12 = e.key === "F12";
    const isCtrlShiftI =
      (e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === "i";
    if (isF12 || isCtrlShiftI) {
      invokeCmd("open_devtools").catch(() => {});
    }
  });

  // Close modals
  document.querySelectorAll("[data-close]").forEach((btn) => {
    btn.addEventListener("click", () => closeModal(btn.getAttribute("data-close")));
  });

  // Search, sort, filters
  $("searchInput").addEventListener("input", (e) => {
    state.searchQuery = e.target.value;
    renderGameGrid();
  });

  $("sortSelect").addEventListener("change", (e) => {
    state.sortBy = e.target.value;
    renderGameGrid();
  });

  $("platformFilters").addEventListener("click", (e) => {
    const btn = e.target.closest(".filter-btn");
    if (!btn) return;
    state.activePlatform = btn.getAttribute("data-platform") || "all";
    renderSidebarStatsAndFilters();
    renderGameGrid();
  });

  // Grid interactions
  $("gameGrid").addEventListener("click", async (e) => {
    const playBtn = e.target.closest("[data-play-slug]");
    if (playBtn) {
      e.stopPropagation();
      const slug = playBtn.getAttribute("data-play-slug");
      if (slug) await handleLaunchGame(slug);
      return;
    }
    const card = e.target.closest(".game-card");
    if (card) {
      const slug = card.getAttribute("data-slug");
      if (slug) await openGameDetail(slug);
    }
  });

  // Add Game buttons
  const openAddWizard = () => {
    resetGameForm();
    openModal("gameFormModal");
  };
  $("btnAddGame").addEventListener("click", openAddWizard);
  $("btnEmptyAdd").addEventListener("click", openAddWizard);

  // Browse folder / exe / save dir via Tauri Dialog
  $("btnBrowseFolder").addEventListener("click", async () => {
    try {
      const selected = await tauriDialog()?.open({
        directory: true,
        multiple: false,
        title: "Select Game Installation Folder",
      });
      if (typeof selected === "string" && selected) {
        await scanSelectedFolder(selected);
      }
    } catch (err) {
      showToast(`Dialog failed: ${err}`, "err");
    }
  });

  $("btnRescanFolder").addEventListener("click", async () => {
    await scanSelectedFolder($("formInstallDir").value.trim());
  });

  $("btnBrowseExe").addEventListener("click", async () => {
    try {
      const selected = await tauriDialog()?.open({
        directory: false,
        multiple: false,
        title: "Select Game Executable",
      });
      if (typeof selected === "string" && selected) {
        $("formExePath").value = selected;
      }
    } catch (err) {
      showToast(`Dialog failed: ${err}`, "err");
    }
  });

  $("btnBrowseSaveDir").addEventListener("click", async () => {
    try {
      const selected = await tauriDialog()?.open({
        directory: true,
        multiple: false,
        title: "Select Save Folder",
      });
      if (typeof selected === "string" && selected) {
        const tpl = await invokeCmd("collapse_save_path_to_template", {
          installDir: $("formInstallDir").value.trim(),
          saveDir: selected,
        });
        $("formSaveTemplate").value = tpl;
      }
    } catch (err) {
      showToast(`Dialog failed: ${err}`, "err");
    }
  });

  $("exeCandidatesSelect").addEventListener("change", (e) => {
    $("formExePath").value = e.target.value;
  });

  $("saveCandidatesSelect").addEventListener("change", (e) => {
    $("formSaveTemplate").value = e.target.value;
  });

  $("gameForm").addEventListener("submit", async (e) => {
    e.preventDefault();
    const editingSlug = $("formModeSlug").value.trim();
    const payload = {
      title: $("formTitle").value.trim(),
      platform: $("formPlatform").value.trim(),
      install_dir: $("formInstallDir").value.trim(),
      exe_path: $("formExePath").value.trim(),
      launch_args: parseLaunchArgs($("formLaunchArgs").value),
      env_vars: parseEnvVars($("formEnvVars").value),
      save_path_template: $("formSaveTemplate").value.trim() || null,
      cover_data_url: null,
      cloud_sync_enabled: $("formCloudSync").checked,
    };

    try {
      if (editingSlug) {
        await invokeCmd("update_game", { slug: editingSlug, input: payload });
        showToast("Updated game configuration.", "ok");
      } else {
        await invokeCmd("add_game", {
          input: {
            ...payload,
            slug: $("formSlugPreview").value.trim() || null,
          },
        });
        showToast("Game added to RecompVault library.", "ok");
      }
      closeModal("gameFormModal");
      await refreshLibrary();
    } catch (err) {
      showToast(`Failed to save game: ${err}`, "err");
    }
  });

  // Detail modal buttons
  $("btnDetailPlay").addEventListener("click", async () => {
    if (state.selectedSlug) await handleLaunchGame(state.selectedSlug);
  });

  $("btnDetailEdit").addEventListener("click", async () => {
    if (state.selectedSlug) {
      closeModal("detailModal");
      await openEditGameModal(state.selectedSlug);
    }
  });

  $("btnDetailRemove").addEventListener("click", async () => {
    if (!state.selectedSlug) return;
    try {
      await invokeCmd("remove_game", {
        slug: state.selectedSlug,
        deleteLocalBackups: false,
      });
      closeModal("detailModal");
      state.selectedSlug = null;
      showToast("Game removed from library (local backups preserved).", "ok");
      await refreshLibrary();
    } catch (err) {
      showToast(`Remove failed: ${err}`, "err");
    }
  });

  $("btnBackupNow").addEventListener("click", async () => {
    if (!state.selectedSlug) return;
    try {
      const backup = await invokeCmd("backup_now", { slug: state.selectedSlug });
      showToast(`Created backup ${backup.file_name}`, "ok");
      await refreshSavesPanel(state.selectedSlug);
    } catch (err) {
      showToast(`Backup failed: ${err}`, "err");
    }
  });

  $("btnSyncNow").addEventListener("click", async () => {
    if (!state.selectedSlug) return;
    try {
      const res = await invokeCmd("sync_now", { slug: state.selectedSlug });
      if (res.conflict) {
        showConflictDialog(res.conflict, "sync");
        return;
      }
      showToast(res.message, "ok");
      await refreshSavesPanel(state.selectedSlug);
    } catch (err) {
      showToast(`Sync failed: ${err}`, "err");
    }
  });

  const handleRestoreClick = async (e) => {
    const btn = e.target.closest("[data-restore-id]");
    if (!btn || !state.selectedSlug) return;
    const source = btn.getAttribute("data-restore-source");
    const id = btn.getAttribute("data-restore-id");
    try {
      const msg = await invokeCmd("restore_save", {
        slug: state.selectedSlug,
        source,
        id,
      });
      showToast(msg, "ok");
      await refreshSavesPanel(state.selectedSlug);
    } catch (err) {
      showToast(`Restore failed: ${err}`, "err");
    }
  };
  $("localBackupsList").addEventListener("click", handleRestoreClick);
  $("cloudSnapshotsList").addEventListener("click", handleRestoreClick);

  // Conflict modal buttons
  const resolveConflict = async (decision) => {
    const slug = state.pendingConflictSlug;
    closeModal("conflictModal");
    if (!slug) return;
    if (state.conflictActionSource === "launch") {
      await handleLaunchGame(slug, decision);
    } else {
      try {
        const res = await invokeCmd("resolve_sync_conflict", { slug, decision });
        showToast(res.message, res.ready ? "ok" : "warn");
        await refreshSavesPanel(slug);
      } catch (err) {
        showToast(`Conflict resolution failed: ${err}`, "err");
      }
    }
  };

  $("btnConflictKeepLocal").addEventListener("click", () => resolveConflict("keep_local"));
  $("btnConflictUseCloud").addEventListener("click", () => resolveConflict("use_cloud"));
  $("btnConflictKeepBoth").addEventListener("click", () => resolveConflict("keep_both"));
  $("btnConflictCancel").addEventListener("click", () => resolveConflict("skip"));

  // Settings & Auth modal
  $("btnSettings").addEventListener("click", openSettingsModal);
  $("connectionPill").addEventListener("click", openSettingsModal);

  $("tabSignIn").addEventListener("click", () => {
    state.authTab = "signin";
    $("tabSignIn").classList.add("active");
    $("tabRegister").classList.remove("active");
    $("inviteCodeWrap").classList.add("hidden");
    $("btnAuthSubmit").textContent = "Sign In";
  });

  $("tabRegister").addEventListener("click", () => {
    state.authTab = "register";
    $("tabRegister").classList.add("active");
    $("tabSignIn").classList.remove("active");
    $("inviteCodeWrap").classList.remove("hidden");
    $("btnAuthSubmit").textContent = "Create Account";
  });

  $("btnTestApi").addEventListener("click", async () => {
    try {
      const res = await invokeCmd("check_api_connection", {
        apiUrlOverride: $("settingApiUrl").value.trim(),
      });
      if (!res.reachable) {
        $("apiTestStatus").textContent = `Unreachable: ${res.error}`;
        return;
      }
      const setupHint = res.auth_status?.needs_setup
        ? "First-time setup required (first registered account becomes Admin)."
        : res.auth_status?.allow_registration
        ? "Registration open."
        : "Registration closed (sign in with existing account).";
      $("apiTestStatus").textContent = `Online (v${res.health?.version || "?"}) • ${setupHint}`;
    } catch (err) {
      $("apiTestStatus").textContent = `Check failed: ${err}`;
    }
  });

  $("btnSaveSettings").addEventListener("click", async () => {
    try {
      state.settings = await invokeCmd("update_app_settings", {
        input: {
          api_url: $("settingApiUrl").value.trim(),
          close_to_tray: $("settingCloseToTray").checked,
          device_name: $("settingDeviceName").value.trim(),
        },
      });
      renderConnectionPill();
      closeModal("settingsModal");
      showToast("Settings saved.", "ok");
    } catch (err) {
      showToast(`Failed to save settings: ${err}`, "err");
    }
  });

  $("btnAuthSubmit").addEventListener("click", async () => {
    const username = $("authUsername").value.trim();
    const password = $("authPassword").value;
    if (!username || !password) {
      showToast("Enter both username and password.", "warn");
      return;
    }
    try {
      // Save server URL first if edited
      await invokeCmd("update_app_settings", {
        input: {
          api_url: $("settingApiUrl").value.trim(),
          close_to_tray: $("settingCloseToTray").checked,
          device_name: $("settingDeviceName").value.trim(),
        },
      });

      if (state.authTab === "register") {
        state.settings = await invokeCmd("auth_register", {
          username,
          password,
          inviteCode: $("authInviteCode").value.trim() || null,
        });
        showToast("Account created and signed in.", "ok");
      } else {
        state.settings = await invokeCmd("auth_login", { username, password });
        showToast("Signed in to RecompVault Cloud.", "ok");
      }
      $("authPassword").value = "";
      await openSettingsModal();
    } catch (err) {
      showToast(`Authentication failed: ${err}`, "err");
    }
  });

  $("btnLogout").addEventListener("click", async () => {
    try {
      state.settings = await invokeCmd("auth_logout");
      showToast("Signed out.", "ok");
      await openSettingsModal();
    } catch (err) {
      showToast(`Sign out failed: ${err}`, "err");
    }
  });
}

async function init() {
  try {
    state.devtoolsEnabled = Boolean(await invokeCmd("is_devtools_enabled"));
  } catch {
    state.devtoolsEnabled = false;
  }

  if (state.devtoolsEnabled) {
    const versionEl = document.querySelector(".brand-version");
    if (versionEl && !versionEl.textContent.includes("(DEV)")) {
      versionEl.textContent = `${versionEl.textContent.trim()} (DEV)`;
    }
  }

  wireEvents();
  await refreshSettings();
  await refreshLibrary();

  const ev = tauriEvent();
  if (ev?.listen) {
    await ev.listen("game-state-changed", async (event) => {
      const payload = event.payload;
      if (!payload) return;
      if (!payload.running) {
        const msg = payload.sync_message || "Session finished.";
        showToast(msg, payload.error ? "err" : "ok");
      }
      await refreshLibrary();
      await refreshSettings();
    });

    await ev.listen("library-updated", async () => {
      await refreshLibrary();
      await refreshSettings();
    });
  }
}

document.addEventListener("DOMContentLoaded", init);
