import { api, setUnauthorizedHandler } from './api.js';
import {
  renderAccountsTable,
  renderLogEntry,
  renderModelsTable,
  renderPoolGrid,
  formatTimeAgoMs,
} from './render.js';

const $ = (id) => document.getElementById(id);

const state = {
  accounts: [],
  models: [],
  logs: [],
  expandedAccounts: new Set(),
  expandMetrics: false,
  activeView: 'accounts',
  logFilter: 'ALL',
  userScrolledLogs: false,
  isResizingLogs: false,
  sse: null,
  sseReconnectMs: 1000,
  oauthSessionId: null,
  oauthPollTimer: null,
  authRequired: false,
  config: null,
};

function showToast(message, kind = 'ok') {
  const container = $('toast-container');
  const el = document.createElement('div');
  el.className = `toast ${kind === 'err' ? 'toast-err' : 'toast-ok'}`;
  el.textContent = message;
  container.appendChild(el);
  setTimeout(() => el.remove(), 3500);
}

// Theme
function getThemePreference() {
  return localStorage.getItem('codex_proxy_theme') || 'system';
}

function applyTheme() {
  const pref = getThemePreference();
  const isDark =
    pref === 'dark' ||
    (pref === 'system' && window.matchMedia('(prefers-color-scheme: dark)').matches);
  document.documentElement.classList.toggle('dark', isDark);
  const btn = $('btn-theme');
  if (btn) btn.title = `Theme: ${pref} (click to cycle)`;
}

function cycleTheme() {
  const order = { system: 'light', light: 'dark', dark: 'system' };
  const next = order[getThemePreference()] || 'system';
  if (next === 'system') localStorage.removeItem('codex_proxy_theme');
  else localStorage.setItem('codex_proxy_theme', next);
  applyTheme();
}

// Views
function showLoginView(authSource = 'api_key', version = '') {
  stopSse();
  $('app-shell').classList.add('hidden');
  $('login-view').classList.remove('hidden');
  $('login-error').classList.add('hidden');
  if (version) $('login-version').textContent = `v${version}`;
  $('login-auth-hint').textContent =
    authSource === 'web_password'
      ? 'Protected by configured server.web_password'
      : 'Protected by configured server.api_key';
  $('login-password').focus();
}

function showAppView(authInfo) {
  $('login-view').classList.add('hidden');
  $('app-shell').classList.remove('hidden');
  if (authInfo?.version) $('app-version').textContent = `v${authInfo.version}`;
  state.authRequired = Boolean(authInfo?.auth_required);
  $('btn-logout').classList.toggle('hidden', !state.authRequired);
  $('loopback-badge').classList.toggle('hidden', state.authRequired);
  bootstrapAppData();
}

async function bootstrapAppData() {
  try {
    const status = await api.status();
    applyServerSnapshot(status);
  } catch (err) {
    showToast(`Failed to load status: ${err.message}`, 'err');
  }
  startSse();
}

function applyServerSnapshot(data) {
  if (!data) return;
  if (Array.isArray(data.accounts)) state.accounts = data.accounts;
  if (Array.isArray(data.models)) state.models = data.models;
  if (data.version) $('app-version').textContent = `v${data.version}`;
  if (data.upstream_transport) $('app-transport').textContent = data.upstream_transport.toUpperCase();
  if (data.strategy) $('strategy-selector').value = data.strategy;
  if (Array.isArray(data.logs)) {
    state.logs = data.logs;
    renderAllLogs();
  }
  renderDashboard();
}

function renderDashboard() {
  const readyCount = state.accounts.filter((a) => a.status === 'ready').length;
  $('stat-ready-accounts').textContent = String(readyCount);
  $('stat-total-accounts').textContent = String(state.accounts.length);
  $('stat-models-count').textContent = String(state.models.length);
  $('last-updated').textContent = new Date().toLocaleTimeString();

  renderPoolGrid($('pool-grid'), state.accounts, state.models, state.expandMetrics);
  renderAccountsTable($('accounts-table-body'), state.accounts, state.expandedAccounts);
  renderModelsTable($('models-table-body'), state.models);
}

// Logs
function matchesFilter(entry) {
  if (state.logFilter === 'ALL') return true;
  if (state.logFilter === 'PROXY') {
    return ['PROXY', 'REJECTED', 'CONFIG', 'ACCOUNT'].includes(entry.category);
  }
  return entry.category === state.logFilter;
}

function renderAllLogs() {
  const container = $('logs-content');
  container.innerHTML = '';
  for (const entry of state.logs) {
    if (matchesFilter(entry)) {
      container.appendChild(renderLogEntry(entry));
    }
  }
  if (!state.userScrolledLogs) {
    container.scrollTop = container.scrollHeight;
  }
}

function appendLog(entry) {
  state.logs.push(entry);
  if (state.logs.length > 250) state.logs.shift();
  if (!matchesFilter(entry)) return;
  const container = $('logs-content');
  container.appendChild(renderLogEntry(entry));
  while (container.children.length > 250) {
    container.removeChild(container.firstChild);
  }
  if (!state.userScrolledLogs) {
    container.scrollTop = container.scrollHeight;
  }
}

// SSE
function startSse() {
  stopSse();
  const es = new EventSource('/api/sse');
  state.sse = es;

  es.addEventListener('open', () => {
    state.sseReconnectMs = 1000;
  });

  es.addEventListener('init', (e) => {
    try {
      applyServerSnapshot(JSON.parse(e.data));
    } catch {}
  });

  es.addEventListener('update', (e) => {
    try {
      applyServerSnapshot(JSON.parse(e.data));
    } catch {}
  });

  es.addEventListener('models', (e) => {
    try {
      const payload = JSON.parse(e.data);
      if (Array.isArray(payload.models)) {
        state.models = payload.models;
        renderDashboard();
      }
    } catch {}
  });

  es.addEventListener('log', (e) => {
    try {
      appendLog(JSON.parse(e.data));
    } catch {}
  });

  es.addEventListener('flash', (e) => {
    try {
      const { account_id, status } = JSON.parse(e.data);
      const row = document.querySelector(`tr[data-account-id="${CSS.escape(account_id)}"]`);
      if (!row) return;
      const cls = status === 'error' ? 'flash-error' : 'flash-active';
      row.classList.remove('flash-active', 'flash-error');
      void row.offsetWidth;
      row.classList.add(cls);
      const timeEl = row.querySelector('.last-active');
      if (timeEl) {
        const nowMs = Date.now();
        timeEl.setAttribute('data-last-used', String(nowMs));
        timeEl.textContent = 'Just now';
      }
    } catch {}
  });

  es.onerror = () => {
    stopSse();
    const delay = state.sseReconnectMs;
    state.sseReconnectMs = Math.min(delay * 2, 15000);
    setTimeout(async () => {
      try {
        const auth = await api.authStatus();
        if (auth.authenticated) startSse();
        else showLoginView(auth.auth_source, auth.version);
      } catch {
        startSse();
      }
    }, delay);
  };
}

function stopSse() {
  if (state.sse) {
    state.sse.close();
    state.sse = null;
  }
}

// Modals
function openModal(id) {
  $(id).classList.remove('hidden');
}

function closeModal(id) {
  $(id).classList.add('hidden');
  if (id === 'add-account-modal' && state.oauthPollTimer) {
    clearInterval(state.oauthPollTimer);
    state.oauthPollTimer = null;
  }
}

function switchAddTab(tabName) {
  document.querySelectorAll('#add-account-tabs .modal-tab').forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.tab === tabName);
  });
  ['oauth', 'token', 'import'].forEach((t) => {
    $(`tab-${t}`).classList.toggle('hidden', t !== tabName);
  });
}

async function startOAuthFlow() {
  $('oauth-error').classList.add('hidden');
  try {
    const data = await api.oauthStart(true);
    state.oauthSessionId = data.session_id;
    $('oauth-url-box').textContent = data.auth_url;
    $('oauth-url-box').classList.remove('hidden');
    $('oauth-open-link').href = data.auth_url;
    $('oauth-open-link').classList.remove('hidden');
    $('btn-oauth-copy').classList.remove('hidden');
    $('btn-oauth-submit').disabled = false;

    const hint = $('oauth-listener-hint');
    hint.classList.remove('hidden');
    if (data.local_listener_active) {
      hint.textContent =
        'Local 127.0.0.1:1455 listener is active (auto-completes if browser runs on the same host), or paste the callback URL below.';
      startOAuthPolling(data.session_id);
    } else {
      hint.textContent =
        'Remote/Container mode: complete login in your browser, then copy the redirected http://127.0.0.1:1455/auth/callback?... URL from your browser address bar and paste it below.';
    }
  } catch (err) {
    $('oauth-error').textContent = err.message;
    $('oauth-error').classList.remove('hidden');
  }
}

function startOAuthPolling(sessionId) {
  if (state.oauthPollTimer) clearInterval(state.oauthPollTimer);
  state.oauthPollTimer = setInterval(async () => {
    try {
      const res = await api.oauthStatus(sessionId);
      if (res.status === 'completed') {
        clearInterval(state.oauthPollTimer);
        state.oauthPollTimer = null;
        showToast(`Account added: ${res.account?.email || 'success'}`);
        closeModal('add-account-modal');
      } else if (res.status === 'failed') {
        clearInterval(state.oauthPollTimer);
        state.oauthPollTimer = null;
        $('oauth-error').textContent = res.error || 'OAuth failed';
        $('oauth-error').classList.remove('hidden');
      }
    } catch {
      clearInterval(state.oauthPollTimer);
      state.oauthPollTimer = null;
    }
  }, 1500);
}

async function submitOAuthCallback() {
  $('oauth-error').classList.add('hidden');
  const callbackUrl = $('oauth-callback-input').value.trim();
  if (!callbackUrl) {
    $('oauth-error').textContent = 'Please paste the callback URL or code.';
    $('oauth-error').classList.remove('hidden');
    return;
  }
  try {
    const res = await api.oauthCallback({
      session_id: state.oauthSessionId,
      callback_url: callbackUrl,
    });
    showToast(`Account added: ${res.account?.email || 'success'}`);
    $('oauth-callback-input').value = '';
    closeModal('add-account-modal');
  } catch (err) {
    $('oauth-error').textContent = err.message;
    $('oauth-error').classList.remove('hidden');
  }
}

async function openConfigModal() {
  $('config-error').classList.add('hidden');
  try {
    const cfg = await api.config();
    state.config = cfg;
    $('cfg-transport').value = cfg.server.upstream_transport;
    $('cfg-auto-cache').value = String(cfg.server.auto_prompt_cache);
    $('cfg-proxy').value = '';
    $('cfg-clear-proxy').checked = false;
    $('cfg-proxy-current').textContent = cfg.server.proxy_display || 'none';
    $('cfg-strategy').value = cfg.rotation.strategy;
    $('cfg-cooldown-ms').value = cfg.rotation.cooldown_ms;
    $('cfg-max-attempts').value = cfg.retry.max_attempts;
    $('cfg-timeout-ms').value = cfg.retry.timeout_ms;
    $('cfg-refresh-ms').value = cfg.quota.refresh_interval_ms;
    $('cfg-log-level').value = cfg.server.log_level;
    $('cfg-redact').value = String(cfg.server.log_redact_secrets);
    $('cfg-listen-ro').textContent = `${cfg.server.host}:${cfg.server.port}`;
    $('cfg-accounts-ro').textContent = cfg.server.accounts_file;
    $('cfg-apikey-ro').textContent = cfg.server.api_key_configured ? 'Configured' : 'None';
    $('cfg-webpw-ro').textContent = cfg.server.web_password_configured ? 'Configured' : 'Inherit API Key';
    $('cfg-api-key').value = '';
    $('cfg-web-password').value = '';
    $('cfg-clear-webpw').checked = false;
    openModal('config-modal');
  } catch (err) {
    showToast(`Failed to load config: ${err.message}`, 'err');
  }
}

async function submitConfigForm(e) {
  e.preventDefault();
  $('config-error').classList.add('hidden');
  const patch = {
    server: {
      upstream_transport: $('cfg-transport').value,
      auto_prompt_cache: $('cfg-auto-cache').value === 'true',
      clear_proxy: $('cfg-clear-proxy').checked,
      proxy: $('cfg-proxy').value.trim() || null,
      log_level: $('cfg-log-level').value,
      log_redact_secrets: $('cfg-redact').value === 'true',
      api_key: $('cfg-api-key').value.trim() || null,
      clear_web_password: $('cfg-clear-webpw').checked,
      web_password: $('cfg-web-password').value.trim() || null,
    },
    rotation: {
      strategy: $('cfg-strategy').value,
      cooldown_ms: parseInt($('cfg-cooldown-ms').value, 10),
    },
    retry: {
      max_attempts: parseInt($('cfg-max-attempts').value, 10),
      timeout_ms: parseInt($('cfg-timeout-ms').value, 10),
    },
    quota: {
      refresh_interval_ms: parseInt($('cfg-refresh-ms').value, 10),
    },
  };
  try {
    const res = await api.saveConfig(patch);
    closeModal('config-modal');
    const restartFields = res.restart_required || [];
    if (restartFields.length) {
      showToast(`Saved! Restart required for: ${restartFields.join(', ')}`);
    } else {
      showToast('Configuration saved and applied');
    }
  } catch (err) {
    $('config-error').textContent = err.message;
    $('config-error').classList.remove('hidden');
  }
}

function bindEvents() {
  setUnauthorizedHandler(async () => {
    try {
      const auth = await api.authStatus();
      showLoginView(auth.auth_source, auth.version);
    } catch {
      showLoginView('api_key', '');
    }
  });

  // Login form
  $('login-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    $('login-error').classList.add('hidden');
    const pw = $('login-password').value;
    try {
      await api.login(pw);
      $('login-password').value = '';
      const auth = await api.authStatus();
      showAppView(auth);
    } catch (err) {
      $('login-error').textContent = err.message;
      $('login-error').classList.remove('hidden');
    }
  });

  $('toggle-login-visibility').addEventListener('click', () => {
    const inp = $('login-password');
    inp.type = inp.type === 'password' ? 'text' : 'password';
  });

  $('btn-logout').addEventListener('click', async () => {
    try {
      await api.logout();
    } catch {}
    const auth = await api.authStatus();
    showLoginView(auth.auth_source, auth.version);
  });

  $('btn-theme').addEventListener('click', cycleTheme);
  $('btn-settings').addEventListener('click', openConfigModal);
  $('btn-add-account').addEventListener('click', () => {
    switchAddTab('oauth');
    openModal('add-account-modal');
  });

  $('strategy-selector').addEventListener('change', async (e) => {
    try {
      await api.setStrategy(e.target.value);
      showToast(`Strategy set to ${e.target.value}`);
    } catch (err) {
      showToast(err.message, 'err');
    }
  });

  $('btn-refresh-all').addEventListener('click', async () => {
    try {
      await api.refreshAll();
      showToast('All enabled accounts refreshed');
    } catch (err) {
      showToast(err.message, 'err');
    }
  });

  $('btn-reset-all').addEventListener('click', async () => {
    if (!confirm('Clear cooldowns for all accounts?')) return;
    try {
      await api.resetAll();
      showToast('All cooldowns cleared');
    } catch (err) {
      showToast(err.message, 'err');
    }
  });

  $('btn-refresh-models').addEventListener('click', async () => {
    try {
      const res = await api.models(true);
      state.models = res.models || [];
      renderDashboard();
      showToast('Model catalog refreshed');
    } catch (err) {
      showToast(err.message, 'err');
    }
  });

  // View tabs
  document.querySelectorAll('.tab-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.activeView = btn.dataset.view;
      document.querySelectorAll('.tab-btn').forEach((b) => b.classList.toggle('active', b === btn));
      $('view-accounts').classList.toggle('hidden', state.activeView !== 'accounts');
      $('view-models').classList.toggle('hidden', state.activeView !== 'models');
      if (state.activeView === 'models' && !state.models.length) {
        api.models(false).then((res) => {
          state.models = res.models || [];
          renderDashboard();
        }).catch(() => {});
      }
    });
  });

  const toggleAllMetrics = () => {
    state.expandMetrics = !state.expandMetrics;
    $('btn-toggle-all-metrics').textContent = state.expandMetrics ? 'Collapse Metrics' : 'Expand Metrics';
    renderPoolGrid($('pool-grid'), state.accounts, state.models, state.expandMetrics);
  };
  $('btn-toggle-all-metrics').addEventListener('click', toggleAllMetrics);
  $('pool-grid').addEventListener('click', (e) => {
    if (e.target.closest('[data-action="toggle-all-metrics"]')) toggleAllMetrics();
  });

  // Accounts table delegation
  $('accounts-table-body').addEventListener('click', async (e) => {
    const actionEl = e.target.closest('[data-action]');
    if (e.target.closest('[data-stop-propagation="true"]') && (!actionEl || actionEl.dataset.action === 'toggle-expand')) {
      return;
    }
    if (!actionEl) return;
    const action = actionEl.dataset.action;
    if (action === 'toggle-expand') {
      const row = actionEl.closest('tr[data-account-id]');
      const id = row?.dataset.accountId;
      if (!id) return;
      if (state.expandedAccounts.has(id)) state.expandedAccounts.delete(id);
      else state.expandedAccounts.add(id);
      renderAccountsTable($('accounts-table-body'), state.accounts, state.expandedAccounts);
      return;
    }
    const id = actionEl.dataset.id;
    if (!id) return;
    try {
      if (action === 'refresh-account') {
        await api.refreshAccount(id);
        showToast('Account quota refreshed');
      } else if (action === 'reset-account') {
        await api.resetAccount(id);
        showToast('Cooldown cleared');
      } else if (action === 'delete-account') {
        const email = actionEl.dataset.email || id;
        if (!confirm(`Remove / logout account ${email}?`)) return;
        await api.deleteAccount(id);
        state.expandedAccounts.delete(id);
        showToast(`Removed ${email}`);
      }
    } catch (err) {
      showToast(err.message, 'err');
    }
  });

  $('accounts-table-body').addEventListener('change', async (e) => {
    const target = e.target;
    if (target.dataset.action !== 'toggle-enabled') return;
    const id = target.dataset.id;
    const wantEnabled = target.checked;
    try {
      if (wantEnabled) await api.enableAccount(id);
      else await api.disableAccount(id);
      showToast(wantEnabled ? 'Account enabled' : 'Account disabled');
    } catch (err) {
      target.checked = !wantEnabled;
      showToast(err.message, 'err');
    }
  });

  // Modal close buttons & backdrop click
  document.querySelectorAll('[data-close-modal]').forEach((btn) => {
    btn.addEventListener('click', () => closeModal(btn.dataset.closeModal));
  });
  document.querySelectorAll('.modal-backdrop').forEach((bd) => {
    bd.addEventListener('click', (e) => {
      if (e.target === bd) closeModal(bd.id);
    });
  });

  // Add Account modal tabs & actions
  document.querySelectorAll('#add-account-tabs .modal-tab').forEach((btn) => {
    btn.addEventListener('click', () => switchAddTab(btn.dataset.tab));
  });
  $('btn-oauth-start').addEventListener('click', startOAuthFlow);
  $('btn-oauth-copy').addEventListener('click', async () => {
    const text = $('oauth-url-box').textContent;
    if (!text) return;
    await navigator.clipboard.writeText(text);
    showToast('Authorization URL copied');
  });
  $('btn-oauth-submit').addEventListener('click', submitOAuthCallback);

  $('btn-token-submit').addEventListener('click', async () => {
    $('token-error').classList.add('hidden');
    const rt = $('token-input').value.trim();
    if (!rt) {
      $('token-error').textContent = 'Refresh token is required.';
      $('token-error').classList.remove('hidden');
      return;
    }
    try {
      const res = await api.addToken(rt);
      $('token-input').value = '';
      showToast(`Added ${res.account?.email || 'account'}`);
      closeModal('add-account-modal');
    } catch (err) {
      $('token-error').textContent = err.message;
      $('token-error').classList.remove('hidden');
    }
  });

  $('import-file-input').addEventListener('change', async (e) => {
    const file = e.target.files?.[0];
    if (!file) return;
    $('import-json-input').value = await file.text();
  });

  $('btn-import-submit').addEventListener('click', async () => {
    $('import-error').classList.add('hidden');
    try {
      const parsed = JSON.parse($('import-json-input').value);
      const res = await api.importJson(parsed);
      $('import-json-input').value = '';
      $('import-file-input').value = '';
      showToast(`Imported ${res.account?.email || 'account'}`);
      closeModal('add-account-modal');
    } catch (err) {
      $('import-error').textContent = err.message;
      $('import-error').classList.remove('hidden');
    }
  });

  $('config-form').addEventListener('submit', submitConfigForm);

  // Logs panel controls
  $('log-filters').addEventListener('click', (e) => {
    const chip = e.target.closest('.filter-chip');
    if (!chip) return;
    state.logFilter = chip.dataset.filter;
    document.querySelectorAll('.filter-chip').forEach((c) => c.classList.toggle('active', c === chip));
    renderAllLogs();
  });

  $('btn-logs-clear').addEventListener('click', () => {
    state.logs = [];
    $('logs-content').innerHTML = '';
  });

  $('btn-logs-toggle').addEventListener('click', () => {
    const panel = $('logs-panel');
    const collapsed = panel.classList.toggle('collapsed');
    $('btn-logs-toggle').textContent = collapsed ? '▴' : '▾';
  });

  const logsContent = $('logs-content');
  logsContent.addEventListener('scroll', () => {
    const atBottom = logsContent.scrollHeight - logsContent.scrollTop - logsContent.clientHeight <= 16;
    state.userScrolledLogs = !atBottom;
    $('btn-logs-bottom').classList.toggle('hidden', atBottom);
  });

  $('btn-logs-bottom').addEventListener('click', () => {
    state.userScrolledLogs = false;
    logsContent.scrollTop = logsContent.scrollHeight;
    $('btn-logs-bottom').classList.add('hidden');
  });

  $('logs-resizer').addEventListener('mousedown', (e) => {
    state.isResizingLogs = true;
    document.body.style.cursor = 'ns-resize';
    e.preventDefault();
  });
  document.addEventListener('mousemove', (e) => {
    if (!state.isResizingLogs) return;
    const h = window.innerHeight - e.clientY;
    if (h >= 60 && h <= window.innerHeight * 0.75) {
      $('logs-panel').classList.remove('collapsed');
      $('logs-panel').style.height = `${h}px`;
    }
  });
  document.addEventListener('mouseup', () => {
    if (state.isResizingLogs) {
      state.isResizingLogs = false;
      document.body.style.cursor = 'default';
    }
  });

  // Periodic UI timestamp refresh (relative time & cooldown countdown)
  setInterval(() => {
    document.querySelectorAll('.last-active[data-last-used]').forEach((el) => {
      const ts = parseInt(el.dataset.lastUsed, 10);
      el.textContent = formatTimeAgoMs(ts);
    });
  }, 5000);
}

async function init() {
  applyTheme();
  window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', applyTheme);
  bindEvents();
  try {
    const auth = await api.authStatus();
    if (auth.authenticated) showAppView(auth);
    else showLoginView(auth.auth_source, auth.version);
  } catch (err) {
    showToast(`Init failed: ${err.message}`, 'err');
  }
}

init();
