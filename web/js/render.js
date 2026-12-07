export function escapeHtml(str) {
  return String(str ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export function formatRemainingUnix(unixSec) {
  if (unixSec === null || unixSec === undefined) return '-';
  const diff = unixSec - Math.floor(Date.now() / 1000);
  if (diff <= 0) return 'ready';
  const days = Math.floor(diff / 86400);
  const hours = Math.floor((diff % 86400) / 3600);
  const mins = Math.floor((diff % 3600) / 60);
  if (days > 0) return `${days}d ${hours}h ${mins}m`;
  if (hours > 0) return `${hours}h ${mins}m`;
  return `${mins}m`;
}

export function formatTimeAgoMs(ms) {
  if (!ms) return '-';
  const diff = Date.now() - ms;
  if (diff < 1000) return 'Just now';
  if (diff < 60000) return `${Math.floor(diff / 1000)}s ago`;
  if (diff < 3600000) return `${Math.floor(diff / 60000)}m ago`;
  if (diff < 86400000) return `${Math.floor(diff / 3600000)}h ago`;
  return `${Math.floor(diff / 86400000)}d ago`;
}

export function formatTimestamp(unixSec) {
  if (!unixSec) return '-';
  return new Date(unixSec * 1000).toLocaleString();
}

function barColorClass(pct) {
  if (pct === null || pct === undefined) return 'bg-muted';
  if (pct >= 60) return 'bg-emerald';
  if (pct >= 20) return 'bg-amber';
  return 'bg-rose';
}

function textColorClass(pct) {
  if (pct === null || pct === undefined) return '';
  if (pct >= 60) return 'text-emerald';
  if (pct >= 20) return 'text-amber';
  return 'text-rose';
}

function statusBadge(acc) {
  const nowSec = Math.floor(Date.now() / 1000);
  switch (acc.status) {
    case 'ready':
      return '<span class="badge badge-emerald">READY</span>';
    case 'cooldown': {
      const rem = acc.cooldown_until && acc.cooldown_until > nowSec ? ` ${acc.cooldown_until - nowSec}s` : '';
      return `<span class="badge badge-amber">COOLDOWN${rem}</span>`;
    }
    case 'exhausted':
      return '<span class="badge badge-rose">EXHAUSTED</span>';
    case 'disabled':
      return '<span class="badge badge-muted">DISABLED</span>';
    case 'expired':
      return '<span class="badge badge-purple">EXPIRED</span>';
    default:
      return `<span class="badge badge-muted">${escapeHtml(acc.status)}</span>`;
  }
}

export function renderPoolGrid(container, accounts, models, expandMetrics) {
  const enabled = accounts.filter((a) => a.enabled);
  const readyCount = accounts.filter((a) => a.status === 'ready').length;
  const cooldownCount = accounts.filter((a) => a.status === 'cooldown').length;
  const exhaustedCount = accounts.filter((a) => a.status === 'exhausted').length;
  const disabledCount = accounts.filter((a) => !a.enabled).length;

  const fiveHourAccs = enabled.filter((a) => !a.quota_five_hour_not_applicable && a.quota_five_hour !== null);
  const fiveHourAvg = fiveHourAccs.length
    ? Math.round(fiveHourAccs.reduce((s, a) => s + a.quota_five_hour, 0) / fiveHourAccs.length)
    : null;
  const fiveHourReset = fiveHourAccs.reduce((min, a) => {
    if (!a.quota_primary_reset) return min;
    return min === null || a.quota_primary_reset < min ? a.quota_primary_reset : min;
  }, null);

  const weeklyAccs = enabled.filter((a) => a.quota_weekly !== null);
  const weeklyAvg = weeklyAccs.length
    ? Math.round(weeklyAccs.reduce((s, a) => s + a.quota_weekly, 0) / weeklyAccs.length)
    : null;
  const weeklyReset = weeklyAccs.reduce((min, a) => {
    if (!a.quota_secondary_reset) return min;
    return min === null || a.quota_secondary_reset < min ? a.quota_secondary_reset : min;
  }, null);

  const renderMiniRows = (list, getPct, getReset) => {
    if (!expandMetrics) return '';
    if (!list.length) {
      return '<div class="pool-card-details"><span class="pool-card-sub">No quota data</span></div>';
    }
    const rows = [...list]
      .sort((a, b) => (getPct(b) ?? -1) - (getPct(a) ?? -1))
      .map((a) => {
        const pct = getPct(a);
        const pctRound = pct !== null ? Math.round(pct) : 0;
        return `
          <div class="pool-mini-row">
            <span class="pool-mini-name" title="${escapeHtml(a.email)}">${escapeHtml(a.email.split('@')[0])}</span>
            <div class="pool-mini-track"><div class="pool-bar-fill ${barColorClass(pct)}" style="width:${pctRound}%"></div></div>
            <span class="pool-mini-reset">${pct !== null ? `${pctRound}%` : '-'} · ${escapeHtml(formatRemainingUnix(getReset(a)))}</span>
          </div>`;
      })
      .join('');
    return `<div class="pool-card-details">${rows}</div>`;
  };

  container.innerHTML = `
    <div class="pool-card">
      <div class="pool-card-top" data-action="toggle-all-metrics">
        <div class="pool-card-label">5-Hour Quota Pool</div>
        <div class="pool-card-value-row">
          <span class="pool-card-value ${textColorClass(fiveHourAvg)}">${fiveHourAvg !== null ? `${fiveHourAvg}%` : '-'}</span>
          <span class="pool-card-sub">Next reset: ${escapeHtml(formatRemainingUnix(fiveHourReset))}</span>
        </div>
      </div>
      <div class="pool-bar-track"><div class="pool-bar-fill ${barColorClass(fiveHourAvg)}" style="width:${fiveHourAvg ?? 0}%"></div></div>
      ${renderMiniRows(fiveHourAccs, (a) => a.quota_five_hour, (a) => a.quota_primary_reset)}
    </div>

    <div class="pool-card">
      <div class="pool-card-top" data-action="toggle-all-metrics">
        <div class="pool-card-label">Weekly Quota Pool</div>
        <div class="pool-card-value-row">
          <span class="pool-card-value ${textColorClass(weeklyAvg)}">${weeklyAvg !== null ? `${weeklyAvg}%` : '-'}</span>
          <span class="pool-card-sub">Next reset: ${escapeHtml(formatRemainingUnix(weeklyReset))}</span>
        </div>
      </div>
      <div class="pool-bar-track"><div class="pool-bar-fill ${barColorClass(weeklyAvg)}" style="width:${weeklyAvg ?? 0}%"></div></div>
      ${renderMiniRows(weeklyAccs, (a) => a.quota_weekly, (a) => a.quota_secondary_reset)}
    </div>

    <div class="pool-card">
      <div class="pool-card-top" data-action="toggle-all-metrics">
        <div class="pool-card-label">Pool Health &amp; Catalog</div>
        <div class="pool-card-value-row">
          <span class="pool-card-value ${readyCount > 0 ? 'text-emerald' : 'text-rose'}">${readyCount}/${accounts.length}</span>
          <span class="pool-card-sub">${models.length} upstream models</span>
        </div>
      </div>
      <div class="pool-bar-track"><div class="pool-bar-fill ${readyCount > 0 ? 'bg-emerald' : 'bg-rose'}" style="width:${accounts.length ? Math.round((readyCount / accounts.length) * 100) : 0}%"></div></div>
      ${
        expandMetrics
          ? `<div class="pool-card-details">
              <div class="kv-list">
                <div class="kv-item"><span class="kv-key">Ready</span><span class="kv-val text-emerald">${readyCount}</span></div>
                <div class="kv-item"><span class="kv-key">Cooldown</span><span class="kv-val text-amber">${cooldownCount}</span></div>
                <div class="kv-item"><span class="kv-key">Exhausted</span><span class="kv-val text-rose">${exhaustedCount}</span></div>
                <div class="kv-item"><span class="kv-key">Disabled</span><span class="kv-val">${disabledCount}</span></div>
              </div>
            </div>`
          : ''
      }
    </div>
  `;
}

export function renderAccountsTable(tbody, accounts, expandedSet) {
  if (!accounts.length) {
    tbody.innerHTML = '<tr><td colspan="5" class="empty-cell">// No accounts configured yet. Click + ADD ACCOUNT to login.</td></tr>';
    return;
  }

  tbody.innerHTML = accounts
    .map((acc) => {
      const expanded = expandedSet.has(acc.id);
      const initials = (acc.email || acc.id || '?').slice(0, 2).toUpperCase();
      const shortId = acc.id.length > 16 ? `${acc.id.slice(0, 8)}…${acc.id.slice(-4)}` : acc.id;

      const fiveHourCell = acc.quota_five_hour_not_applicable
        ? '<span class="quota-reset">-</span>'
        : renderQuotaCell(acc.quota_five_hour, acc.quota_primary_reset);
      const weeklyCell = renderQuotaCell(acc.quota_weekly, acc.quota_secondary_reset);

      return `
        <tr class="account-row ${acc.enabled ? '' : 'is-disabled'}" data-account-id="${escapeHtml(acc.id)}" data-action="toggle-expand">
          <td>
            <div class="identity-cell">
              <div class="avatar">${escapeHtml(initials)}</div>
              <div class="identity-meta">
                <div class="identity-email">
                  <span>${escapeHtml(acc.email)}</span>
                  ${statusBadge(acc)}
                </div>
                <div class="identity-id" title="${escapeHtml(acc.id)}">${escapeHtml(shortId)}</div>
              </div>
            </div>
          </td>
          <td class="quota-cell">${fiveHourCell}</td>
          <td class="quota-cell">${weeklyCell}</td>
          <td><span class="last-active" data-last-used="${acc.last_used}">${escapeHtml(formatTimeAgoMs(acc.last_used))}</span></td>
          <td class="text-right">
            <div class="actions-cell" data-stop-propagation="true">
              <label class="switch" title="${acc.enabled ? 'Disable account' : 'Enable account'}">
                <input type="checkbox" ${acc.enabled ? 'checked' : ''} data-action="toggle-enabled" data-id="${escapeHtml(acc.id)}">
                <span class="slider"></span>
              </label>
              <button class="btn-icon" data-action="refresh-account" data-id="${escapeHtml(acc.id)}" title="Refresh Token &amp; Quota">↻</button>
              <button class="btn-icon" data-action="reset-account" data-id="${escapeHtml(acc.id)}" title="Clear Cooldown">⟲</button>
              <button class="btn-icon danger" data-action="delete-account" data-id="${escapeHtml(acc.id)}" data-email="${escapeHtml(acc.email)}" title="Remove / Logout">🗑</button>
              <span class="btn-icon" title="Details">${expanded ? '▴' : '▾'}</span>
            </div>
          </td>
        </tr>
        <tr class="detail-row ${expanded ? '' : 'hidden'}" data-detail-for="${escapeHtml(acc.id)}">
          <td colspan="5">
            <div class="detail-grid">
              <div class="detail-box">
                <h4>Quota &amp; Session Metadata</h4>
                <div class="kv-list">
                  <div class="kv-item"><span class="kv-key">Full Account ID</span><span class="kv-val">${escapeHtml(acc.id)}</span></div>
                  <div class="kv-item"><span class="kv-key">5-Hour Reset</span><span class="kv-val">${acc.quota_five_hour_not_applicable ? 'N/A' : `${escapeHtml(formatRemainingUnix(acc.quota_primary_reset))} (${escapeHtml(formatTimestamp(acc.quota_primary_reset))})`}</span></div>
                  <div class="kv-item"><span class="kv-key">Weekly Reset</span><span class="kv-val">${escapeHtml(formatRemainingUnix(acc.quota_secondary_reset))} (${escapeHtml(formatTimestamp(acc.quota_secondary_reset))})</span></div>
                  <div class="kv-item"><span class="kv-key">Token Expiry</span><span class="kv-val">${escapeHtml(formatTimestamp(acc.expires_at))}</span></div>
                </div>
              </div>
              <div class="detail-box">
                <h4>Account Controls</h4>
                <div class="kv-list">
                  <div class="kv-item"><span class="kv-key">Refresh Token</span><span class="kv-val">${acc.has_refresh_token ? 'Available' : 'Missing'}</span></div>
                  <div class="kv-item"><span class="kv-key">Cached Models</span><span class="kv-val">${acc.models_count}</span></div>
                  <div class="kv-item"><span class="kv-key">Last Active</span><span class="kv-val">${escapeHtml(acc.last_used ? new Date(acc.last_used).toLocaleString() : 'Never')}</span></div>
                </div>
              </div>
            </div>
          </td>
        </tr>`;
    })
    .join('');
}

function renderQuotaCell(pct, resetAt) {
  if (pct === null || pct === undefined) {
    return '<span class="quota-reset">unknown</span>';
  }
  const rounded = Math.round(pct);
  return `
    <div class="quota-top">
      <span class="${textColorClass(pct)}">${pct.toFixed(1)}%</span>
      <span class="quota-reset">${escapeHtml(formatRemainingUnix(resetAt))}</span>
    </div>
    <div class="quota-track"><div class="pool-bar-fill ${barColorClass(pct)}" style="width:${rounded}%"></div></div>
  `;
}

export function renderModelsTable(tbody, models) {
  if (!models || !models.length) {
    tbody.innerHTML = '<tr><td colspan="6" class="empty-cell">// No upstream models cached. Click Refresh Catalog.</td></tr>';
    return;
  }
  tbody.innerHTML = models
    .map((m) => `
      <tr>
        <td class="font-bold">${escapeHtml(m.slug)}</td>
        <td>${escapeHtml(m.display_name)}</td>
        <td>${escapeHtml((m.reasoning_levels || []).join(', ') || '-')}</td>
        <td>${m.context_window ? escapeHtml(m.context_window.toLocaleString()) : '-'}</td>
        <td><span class="badge badge-muted">${escapeHtml(m.visibility)}</span></td>
        <td class="text-right" title="${escapeHtml((m.accounts || []).join(', '))}">${m.available_accounts}</td>
      </tr>
    `)
    .join('');
}

export function renderLogEntry(entry) {
  const div = document.createElement('div');
  div.className = 'log-line';
  const cat = entry.category || 'PROXY';
  div.innerHTML = `<span class="log-time">${escapeHtml(entry.timestamp)}</span><span class="log-cat log-cat-${escapeHtml(cat)}">[${escapeHtml(cat)}]</span><span>${escapeHtml(entry.message)}</span>`;
  return div;
}
