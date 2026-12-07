let onUnauthorizedCallback = null;

export function setUnauthorizedHandler(fn) {
  onUnauthorizedCallback = fn;
}

export async function apiRequest(path, options = {}) {
  const res = await fetch(path, {
    credentials: 'same-origin',
    headers: {
      'Content-Type': 'application/json',
      ...(options.headers || {}),
    },
    ...options,
  });

  if (res.status === 401 && path !== '/api/auth/login' && path !== '/api/auth/status') {
    if (onUnauthorizedCallback) onUnauthorizedCallback();
    throw new Error('Authentication required');
  }

  let data = null;
  const text = await res.text();
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = { raw: text };
    }
  }

  if (!res.ok) {
    const msg = (data && data.error) || `HTTP ${res.status}`;
    throw new Error(msg);
  }
  return data;
}

export const api = {
  authStatus: () => apiRequest('/api/auth/status'),
  login: (password) => apiRequest('/api/auth/login', { method: 'POST', body: JSON.stringify({ password }) }),
  logout: () => apiRequest('/api/auth/logout', { method: 'POST' }),
  status: () => apiRequest('/api/status'),
  models: (refresh = false) => apiRequest(`/api/models${refresh ? '?refresh=true' : ''}`),
  config: () => apiRequest('/api/config'),
  saveConfig: (patch) => apiRequest('/api/config', { method: 'POST', body: JSON.stringify(patch) }),
  setStrategy: (strategy) => apiRequest('/api/strategy', { method: 'POST', body: JSON.stringify({ strategy }) }),
  enableAccount: (id) => apiRequest(`/api/accounts/${encodeURIComponent(id)}/enable`, { method: 'POST' }),
  disableAccount: (id) => apiRequest(`/api/accounts/${encodeURIComponent(id)}/disable`, { method: 'POST' }),
  refreshAccount: (id) => apiRequest(`/api/accounts/${encodeURIComponent(id)}/refresh`, { method: 'POST' }),
  refreshAll: () => apiRequest('/api/accounts/refresh-all', { method: 'POST' }),
  resetAccount: (id) => apiRequest(`/api/accounts/${encodeURIComponent(id)}/reset`, { method: 'POST' }),
  resetAll: () => apiRequest('/api/accounts/reset-all', { method: 'POST' }),
  deleteAccount: (id) => apiRequest(`/api/accounts/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  oauthStart: (tryLocalListener = true) =>
    apiRequest('/api/oauth/start', { method: 'POST', body: JSON.stringify({ try_local_listener: tryLocalListener }) }),
  oauthCallback: (payload) =>
    apiRequest('/api/oauth/callback', { method: 'POST', body: JSON.stringify(payload) }),
  oauthStatus: (sessionId) => apiRequest(`/api/oauth/status/${encodeURIComponent(sessionId)}`),
  addToken: (refreshToken) =>
    apiRequest('/api/accounts/token', { method: 'POST', body: JSON.stringify({ refresh_token: refreshToken }) }),
  importJson: (jsonObj) =>
    apiRequest('/api/accounts/import', { method: 'POST', body: JSON.stringify(jsonObj) }),
};
