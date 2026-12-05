'use strict';

const TOKEN_STORAGE_KEY = 'recompvault_jwt';

const state = {
  token: localStorage.getItem(TOKEN_STORAGE_KEY) || '',
  authMode: 'login',
  authStatus: { needs_setup: false, allow_registration: false },
  me: null,
  games: [],
  devices: [],
  keys: [],
  selectedSlug: '',
};

const el = (id) => document.getElementById(id);

function showToast(message, isError = false) {
  const area = el('toast-area');
  const div = document.createElement('div');
  div.className = `toast ${isError ? 'toast-err' : 'toast-ok'}`;
  div.textContent = message;
  area.replaceChildren(div);
  setTimeout(() => {
    if (div.parentNode === area) {
      div.remove();
    }
  }, 5000);
}

function formatBytes(bytes) {
  if (!bytes) return '0 B';
  const units = ['B', 'KiB', 'MiB', 'GiB'];
  let val = bytes;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx += 1;
  }
  return `${val.toFixed(idx === 0 ? 0 : 1)} ${units[idx]}`;
}

function formatMinutes(minutes) {
  const m = Number(minutes || 0);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  const rem = m % 60;
  return rem === 0 ? `${h}h` : `${h}h ${rem}m`;
}

function formatTime(epochSec) {
  if (!epochSec) return '—';
  return new Date(epochSec * 1000).toLocaleString();
}

async function api(path, options = {}) {
  const headers = new Headers(options.headers || {});
  if (state.token) {
    headers.set('Authorization', `Bearer ${state.token}`);
  }
  if (options.json !== undefined) {
    headers.set('Content-Type', 'application/json');
  }
  const resp = await fetch(path, {
    method: options.method || 'GET',
    headers,
    body: options.json !== undefined ? JSON.stringify(options.json) : options.body,
  });

  if (resp.status === 204) {
    return null;
  }

  const contentType = resp.headers.get('content-type') || '';
  const payload = contentType.includes('application/json')
    ? await resp.json()
    : await resp.text();

  if (!resp.ok) {
    const msg = (payload && payload.error) ? payload.error : `HTTP ${resp.status}`;
    if (resp.status === 401 && state.token) {
      setToken('');
      renderAuthGate();
    }
    throw new Error(msg);
  }
  return payload;
}

function setToken(token) {
  state.token = token || '';
  if (state.token) {
    localStorage.setItem(TOKEN_STORAGE_KEY, state.token);
  } else {
    localStorage.removeItem(TOKEN_STORAGE_KEY);
  }
}

async function checkHealth() {
  const pill = el('health-pill');
  try {
    const data = await api('/api/health');
    pill.textContent = `ONLINE // v${data.version}`;
    pill.className = 'status-pill status-ok';
  } catch {
    pill.textContent = 'NODE UNREACHABLE';
    pill.className = 'status-pill status-err';
  }
}

async function loadAuthStatus() {
  state.authStatus = await api('/api/v1/auth/status');
  const tabs = el('auth-tabs');
  const heading = el('auth-heading');
  const subtitle = el('auth-subtitle');
  const submit = el('auth-submit');

  if (state.authStatus.needs_setup) {
    state.authMode = 'register';
    tabs.classList.add('hidden');
    heading.textContent = 'First-Time Vault Setup';
    subtitle.textContent = 'Create the initial Administrator account to claim this RecompVault node.';
    submit.textContent = 'Create Admin Account';
  } else {
    if (state.authStatus.allow_registration) {
      tabs.classList.remove('hidden');
    } else {
      tabs.classList.add('hidden');
      state.authMode = 'login';
    }
    syncAuthTabUi();
  }
}

function syncAuthTabUi() {
  document.querySelectorAll('[data-auth-tab]').forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.authTab === state.authMode);
  });
  const heading = el('auth-heading');
  const subtitle = el('auth-subtitle');
  const submit = el('auth-submit');
  if (state.authMode === 'register') {
    heading.textContent = 'Register Account';
    subtitle.textContent = 'Public registration is enabled on this node.';
    submit.textContent = 'Create Account';
  } else {
    heading.textContent = 'Operator Sign In';
    subtitle.textContent = 'Sign in with your RecompVault credentials.';
    submit.textContent = 'Sign In';
  }
}

function renderAuthGate() {
  el('auth-view').classList.remove('hidden');
  el('portal-view').classList.add('hidden');
  el('user-pill').classList.add('hidden');
}

async function enterPortal() {
  try {
    state.me = await api('/api/v1/me');
  } catch (err) {
    setToken('');
    renderAuthGate();
    await loadAuthStatus();
    showToast(err.message, true);
    return;
  }

  el('auth-view').classList.add('hidden');
  el('portal-view').classList.remove('hidden');
  el('user-pill').classList.remove('hidden');

  el('user-name').textContent = state.me.username;
  el('user-role').textContent = state.me.role.toUpperCase();
  el('storage-badge').textContent = `${formatBytes(state.me.used_bytes)} (${state.me.snapshot_count} snaps)`;
  el('stat-snapshots').textContent = String(state.me.snapshot_count);
  el('stat-storage').textContent = formatBytes(state.me.used_bytes);

  await Promise.all([loadLibrary(), loadDevices(), loadKeys()]);
}

async function loadLibrary() {
  state.games = await api('/api/v1/games');
  const totalMins = state.games.reduce((acc, g) => acc + (g.playtime_minutes || 0), 0);
  el('stat-games').textContent = String(state.games.length);
  el('stat-playtime').textContent = formatMinutes(totalMins);

  const grid = el('games-list');
  grid.replaceChildren();

  if (state.games.length === 0) {
    const empty = document.createElement('p');
    empty.className = 'muted';
    empty.textContent = 'No games tracked yet. Register one below or launch from the desktop client.';
    grid.appendChild(empty);
  } else {
    for (const game of state.games) {
      const card = document.createElement('article');
      card.className = 'game-card';

      const title = document.createElement('div');
      title.className = 'game-title';
      title.textContent = game.title;

      const meta = document.createElement('div');
      meta.className = 'game-meta mono';
      meta.textContent = `${game.slug} · ${game.platform} · ${formatMinutes(game.playtime_minutes)} · ${game.session_count} sessions`;

      const snapLine = document.createElement('div');
      snapLine.className = 'muted mono';
      snapLine.style.fontSize = '0.76rem';
      snapLine.textContent = game.latest_snapshot
        ? `Latest save: ${game.latest_snapshot.content_hash.slice(0, 12)} (${formatTime(game.latest_snapshot.created_at)})`
        : 'No cloud save snapshots yet';

      const actions = document.createElement('div');
      actions.className = 'game-actions';

      const snapBtn = document.createElement('button');
      snapBtn.type = 'button';
      snapBtn.className = 'btn btn-ghost btn-sm';
      snapBtn.textContent = 'Snapshots';
      snapBtn.addEventListener('click', () => {
        state.selectedSlug = game.slug;
        el('snapshot-game-select').value = game.slug;
        switchView('snapshots');
        loadSnapshots(game.slug);
      });

      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.className = 'btn btn-danger btn-sm';
      delBtn.textContent = 'Delete';
      delBtn.addEventListener('click', async () => {
        if (!confirm(`Delete "${game.title}" and all its cloud snapshots?`)) return;
        try {
          await api(`/api/v1/games/${encodeURIComponent(game.slug)}`, { method: 'DELETE' });
          showToast(`Deleted ${game.slug}`);
          await enterPortal();
        } catch (err) {
          showToast(err.message, true);
        }
      });

      actions.append(snapBtn, delBtn);
      card.append(title, meta, snapLine, actions);
      grid.appendChild(card);
    }
  }

  const select = el('snapshot-game-select');
  select.replaceChildren();
  for (const game of state.games) {
    const opt = document.createElement('option');
    opt.value = game.slug;
    opt.textContent = `${game.title} (${game.slug})`;
    select.appendChild(opt);
  }
  if (state.games.length > 0) {
    if (!state.selectedSlug || !state.games.some((g) => g.slug === state.selectedSlug)) {
      state.selectedSlug = state.games[0].slug;
    }
    select.value = state.selectedSlug;
    await loadSnapshots(state.selectedSlug);
  } else {
    el('snapshots-tbody').replaceChildren();
  }
}

async function loadSnapshots(slug) {
  const tbody = el('snapshots-tbody');
  tbody.replaceChildren();
  if (!slug) return;

  const snaps = await api(`/api/v1/saves/${encodeURIComponent(slug)}`);
  if (snaps.length === 0) {
    const tr = document.createElement('tr');
    const td = document.createElement('td');
    td.colSpan = 7;
    td.className = 'muted';
    td.textContent = 'No snapshots uploaded for this game yet.';
    tr.appendChild(td);
    tbody.appendChild(tr);
    return;
  }

  for (const snap of snaps) {
    const tr = document.createElement('tr');
    const cells = [
      formatTime(snap.created_at),
      snap.device_name || snap.device_id,
      snap.content_hash.slice(0, 14),
      String(snap.file_count),
      formatBytes(snap.size_bytes),
      snap.notes || '—',
    ];
    cells.forEach((val, idx) => {
      const td = document.createElement('td');
      if (idx === 2 || idx === 4) td.className = 'mono';
      td.textContent = val;
      tr.appendChild(td);
    });

    const actTd = document.createElement('td');
    actTd.className = 'right';

    const dlBtn = document.createElement('button');
    dlBtn.type = 'button';
    dlBtn.className = 'btn btn-ghost btn-sm';
    dlBtn.textContent = 'Download';
    dlBtn.addEventListener('click', () => downloadSnapshot(slug, snap.snapshot_id));

    const rmBtn = document.createElement('button');
    rmBtn.type = 'button';
    rmBtn.className = 'btn btn-danger btn-sm';
    rmBtn.style.marginLeft = '0.35rem';
    rmBtn.textContent = 'Delete';
    rmBtn.addEventListener('click', async () => {
      if (!confirm(`Delete snapshot ${snap.snapshot_id.slice(0, 8)}?`)) return;
      try {
        await api(`/api/v1/saves/${encodeURIComponent(slug)}/${encodeURIComponent(snap.snapshot_id)}`, {
          method: 'DELETE',
        });
        showToast('Snapshot deleted');
        await enterPortal();
      } catch (err) {
        showToast(err.message, true);
      }
    });

    actTd.append(dlBtn, rmBtn);
    tr.appendChild(actTd);
    tbody.appendChild(tr);
  }
}

async function downloadSnapshot(slug, snapshotId) {
  try {
    const resp = await fetch(`/api/v1/saves/${encodeURIComponent(slug)}/${encodeURIComponent(snapshotId)}`, {
      headers: { Authorization: `Bearer ${state.token}` },
    });
    if (!resp.ok) {
      throw new Error(`Download failed (HTTP ${resp.status})`);
    }
    const blob = await resp.blob();
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `${slug}-${snapshotId}.zip`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
  } catch (err) {
    showToast(err.message, true);
  }
}

async function loadDevices() {
  state.devices = await api('/api/v1/devices');
  const tbody = el('devices-tbody');
  tbody.replaceChildren();

  if (state.devices.length === 0) {
    const tr = document.createElement('tr');
    const td = document.createElement('td');
    td.colSpan = 5;
    td.className = 'muted';
    td.textContent = 'No devices registered yet.';
    tr.appendChild(td);
    tbody.appendChild(tr);
    return;
  }

  for (const dev of state.devices) {
    const tr = document.createElement('tr');
    const tdName = document.createElement('td');
    tdName.textContent = dev.name;
    const tdOs = document.createElement('td');
    tdOs.className = 'mono';
    tdOs.textContent = `${dev.os}/${dev.arch}`;
    const tdId = document.createElement('td');
    tdId.className = 'mono';
    tdId.textContent = dev.id;
    const tdSeen = document.createElement('td');
    tdSeen.textContent = formatTime(dev.last_seen_at || dev.created_at);

    const tdAct = document.createElement('td');
    tdAct.className = 'right';
    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.className = 'btn btn-danger btn-sm';
    delBtn.textContent = 'Remove';
    delBtn.addEventListener('click', async () => {
      try {
        await api(`/api/v1/devices/${encodeURIComponent(dev.id)}`, { method: 'DELETE' });
        showToast(`Removed device ${dev.name}`);
        await loadDevices();
      } catch (err) {
        showToast(err.message, true);
      }
    });
    tdAct.appendChild(delBtn);

    tr.append(tdName, tdOs, tdId, tdSeen, tdAct);
    tbody.appendChild(tr);
  }
}

async function loadKeys() {
  state.keys = await api('/api/v1/keys');
  const tbody = el('keys-tbody');
  tbody.replaceChildren();

  if (state.keys.length === 0) {
    const tr = document.createElement('tr');
    const td = document.createElement('td');
    td.colSpan = 6;
    td.className = 'muted';
    td.textContent = 'No API keys issued yet.';
    tr.appendChild(td);
    tbody.appendChild(tr);
    return;
  }

  for (const key of state.keys) {
    const tr = document.createElement('tr');
    const tdLabel = document.createElement('td');
    tdLabel.textContent = key.label;
    const tdPrefix = document.createElement('td');
    tdPrefix.className = 'mono';
    tdPrefix.textContent = `${key.prefix}…`;
    const tdScopes = document.createElement('td');
    tdScopes.className = 'mono';
    tdScopes.textContent = (key.scopes || []).join(', ');
    const tdUsed = document.createElement('td');
    tdUsed.textContent = formatTime(key.last_used_at);
    const tdStatus = document.createElement('td');
    tdStatus.textContent = key.revoked ? 'REVOKED' : 'ACTIVE';
    tdStatus.style.color = key.revoked ? 'var(--danger)' : 'var(--emerald)';

    const tdAct = document.createElement('td');
    tdAct.className = 'right';
    if (!key.revoked) {
      const revBtn = document.createElement('button');
      revBtn.type = 'button';
      revBtn.className = 'btn btn-danger btn-sm';
      revBtn.textContent = 'Revoke';
      revBtn.addEventListener('click', async () => {
        try {
          await api(`/api/v1/keys/${encodeURIComponent(key.id)}`, { method: 'DELETE' });
          showToast(`Revoked key ${key.label}`);
          await loadKeys();
        } catch (err) {
          showToast(err.message, true);
        }
      });
      tdAct.appendChild(revBtn);
    }
    tr.append(tdLabel, tdPrefix, tdScopes, tdUsed, tdStatus, tdAct);
    tbody.appendChild(tr);
  }
}

function switchView(viewName) {
  document.querySelectorAll('.nav-btn').forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.view === viewName);
  });
  document.querySelectorAll('.view-section').forEach((sec) => {
    sec.classList.toggle('hidden', sec.id !== `view-${viewName}`);
  });
}

function bindEvents() {
  document.querySelectorAll('[data-auth-tab]').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.authMode = btn.dataset.authTab;
      syncAuthTabUi();
    });
  });

  document.querySelectorAll('.nav-btn').forEach((btn) => {
    btn.addEventListener('click', () => switchView(btn.dataset.view));
  });

  el('auth-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const username = el('auth-username').value.trim();
    const password = el('auth-password').value;
    const endpoint = state.authMode === 'register' ? '/api/v1/auth/register' : '/api/v1/auth/login';
    try {
      const session = await api(endpoint, { method: 'POST', json: { username, password } });
      setToken(session.token);
      el('auth-password').value = '';
      showToast(`Authenticated as ${session.user.username}`);
      await enterPortal();
    } catch (err) {
      showToast(err.message, true);
    }
  });

  el('logout-btn').addEventListener('click', async () => {
    setToken('');
    renderAuthGate();
    await loadAuthStatus();
  });

  el('game-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    try {
      await api('/api/v1/games', {
        method: 'POST',
        json: {
          slug: el('game-slug').value.trim(),
          title: el('game-title').value.trim(),
          platform: el('game-platform').value.trim(),
          save_path_template: el('game-save-tpl').value.trim() || null,
        },
      });
      showToast('Game entry saved');
      el('game-form').reset();
      el('game-platform').value = 'n64-recomp';
      await loadLibrary();
    } catch (err) {
      showToast(err.message, true);
    }
  });

  el('snapshot-game-select').addEventListener('change', (e) => {
    state.selectedSlug = e.target.value;
    loadSnapshots(state.selectedSlug);
  });

  el('upload-save-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const slug = el('snapshot-game-select').value;
    const file = el('upload-save-file').files[0];
    if (!slug || !file) {
      showToast('Select a game and save .zip file first', true);
      return;
    }
    try {
      const bytes = await file.arrayBuffer();
      const headers = new Headers({ 'Content-Type': 'application/zip' });
      const notes = el('upload-save-notes').value.trim();
      if (notes) headers.set('X-Notes', notes);
      if (el('upload-save-force').checked) headers.set('X-Force', 'true');
      await api(`/api/v1/saves/${encodeURIComponent(slug)}`, {
        method: 'PUT',
        headers,
        body: bytes,
      });
      showToast(`Uploaded save snapshot for ${slug}`);
      el('upload-save-form').reset();
      await enterPortal();
    } catch (err) {
      showToast(err.message, true);
    }
  });

  el('device-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    try {
      await api('/api/v1/devices', {
        method: 'POST',
        json: {
          name: el('device-name').value.trim(),
          os: el('device-os').value.trim(),
          arch: el('device-arch').value.trim(),
        },
      });
      showToast('Device registered');
      el('device-form').reset();
      el('device-os').value = 'windows';
      el('device-arch').value = 'x86_64';
      await loadDevices();
    } catch (err) {
      showToast(err.message, true);
    }
  });

  el('key-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const scopes = Array.from(document.querySelectorAll('input[name="scope"]:checked')).map((c) => c.value);
    if (scopes.length === 0) {
      showToast('Select at least one API key scope', true);
      return;
    }
    try {
      const created = await api('/api/v1/keys', {
        method: 'POST',
        json: { label: el('key-label').value.trim(), scopes },
      });
      el('new-key-value').textContent = created.plaintext_token;
      el('new-key-banner').classList.remove('hidden');
      el('key-label').value = '';
      showToast('API key created');
      await loadKeys();
    } catch (err) {
      showToast(err.message, true);
    }
  });

  el('copy-key-btn').addEventListener('click', async () => {
    const tok = el('new-key-value').textContent;
    if (!tok) return;
    await navigator.clipboard.writeText(tok);
    showToast('Copied rv_ token to clipboard');
  });

  el('preview-export-btn').addEventListener('click', async () => {
    try {
      const data = await api('/api/v1/export/trophyvault');
      el('export-preview').textContent = JSON.stringify(data, null, 2);
    } catch (err) {
      showToast(err.message, true);
    }
  });

  el('refresh-library-btn').addEventListener('click', () => enterPortal());
  el('refresh-snapshots-btn').addEventListener('click', () => loadSnapshots(el('snapshot-game-select').value));
  el('refresh-devices-btn').addEventListener('click', () => loadDevices());
  el('refresh-keys-btn').addEventListener('click', () => loadKeys());
}

async function init() {
  bindEvents();
  await checkHealth();
  await loadAuthStatus();
  if (state.token) {
    await enterPortal();
  } else {
    renderAuthGate();
  }
}

init();
