(() => {
  'use strict';

  let csrfToken = '';
  let settingsRevision = 1;
  let pairingRevision = 1;
  let preferencesRevision = 1;
  let isLive = false;

  async function api(path, { method = 'GET', body, expectedRevision, timeoutMs = 15000 } = {}) {
    const headers = { Accept: 'application/json' };
    if (method !== 'GET' && method !== 'HEAD' && csrfToken) {
      headers['X-CSRF-Token'] = csrfToken;
    }
    let payload = body;
    if (expectedRevision != null && payload && typeof payload === 'object') {
      payload = { ...payload, expected_revision: expectedRevision };
    }
    if (payload !== undefined) {
      headers['Content-Type'] = 'application/json';
    }
    const ctrl = typeof AbortController !== 'undefined' ? new AbortController() : null;
    const timer = ctrl && timeoutMs > 0 ? setTimeout(() => ctrl.abort(), timeoutMs) : null;
    let resp;
    try {
      resp = await fetch(path, {
        method,
        credentials: 'include',
        cache: 'no-store',
        headers,
        signal: ctrl ? ctrl.signal : undefined,
        body: payload !== undefined ? JSON.stringify(payload) : undefined,
      });
    } catch (fetchErr) {
      if (timer) clearTimeout(timer);
      if (fetchErr && fetchErr.name === 'AbortError') {
        const te = new Error('认证或接口请求超时，请检查网关连接');
        te.isTimeout = true;
        throw te;
      }
      throw fetchErr;
    }
    if (timer) clearTimeout(timer);
    const hdrCsrf = resp.headers.get('X-CSRF-Token');
    if (hdrCsrf) csrfToken = hdrCsrf;
    let data = null;
    const ct = resp.headers.get('content-type') || '';
    if (ct.includes('json')) {
      data = await resp.json().catch(() => null);
    }
    if (data && data.csrf_token) csrfToken = data.csrf_token;
    if (!resp.ok) {
      const msg =
        (data && (data.message || (typeof data.error === 'string' ? data.error : data.error?.message))) ||
        `请求失败 (${resp.status})`;
      const err = new Error(msg);
      err.status = resp.status;
      err.data = data;
      throw err;
    }
    return data || {};
  }

  const WB_BRIDGE = {
    get isLive() {
      return isLive;
    },
    get settingsRevision() {
      return settingsRevision;
    },
    get pairingRevision() {
      return pairingRevision;
    },
    get preferencesRevision() {
      return preferencesRevision;
    },
    async getSession() {
      try {
        const s = await api('/auth/session', { timeoutMs: 6000 });
        isLive = true;
        return s;
      } catch {
        isLive = false;
        return null;
      }
    },
    async login(password) {
      const s = await api('/auth/login', { method: 'POST', body: { password }, timeoutMs: 12000 });
      isLive = true;
      return s;
    },
    async logout() {
      try {
        await api('/auth/logout', { method: 'POST', body: {} });
      } finally {
        csrfToken = '';
      }
    },
    async changePassword(currentPassword, newPassword) {
      return api('/auth/password', {
        method: 'POST',
        body: { current_password: currentPassword, new_password: newPassword },
        timeoutMs: 12000,
      });
    },
    async syncAll() {
      const [overview, egress, maintenance, models, logs, settings, pairing, telemetry, version, routing, creditHistory7, preferences] =
        await Promise.all([
          api('/panel/api/overview'),
          api('/panel/api/egress'),
          api('/panel/api/maintenance/status'),
          api('/panel/api/models'),
          api('/panel/api/logs'),
          api('/panel/api/settings'),
          api('/panel/api/pairing'),
          api('/panel/api/telemetry'),
          api('/panel/api/version'),
          api('/panel/api/routing/recent'),
          api('/panel/api/credits/history?range=7D'),
          api('/panel/api/preferences').catch(() => ({ revision: 1, preferences: {} })),
        ]);
      if (settings && settings.revision != null) settingsRevision = settings.revision;
      if (pairing && pairing.revision != null) pairingRevision = pairing.revision;
      if (preferences && preferences.revision != null) preferencesRevision = preferences.revision;
      return { overview, egress, maintenance, models, logs, settings, pairing, telemetry, version, routing, creditHistory7, preferences };
    },
    async refreshSnapshot() {
      return api('/panel/api/refresh', { method: 'POST', body: {} });
    },
    async getTelemetry() {
      return api('/panel/api/telemetry');
    },
    async pollLive(page) {
      const jobs = [
        ['telemetry', api('/panel/api/telemetry')],
        ['overview', api('/panel/api/overview')],
        ['maintenance', api('/panel/api/maintenance/status')],
      ];
      if (page === 'exit') jobs.push(['egress', api('/panel/api/egress')]);
      if (page === 'box') jobs.push(['models', api('/panel/api/models')]);
      if (page === 'logs') jobs.push(['logs', api('/panel/api/logs')]);
      if (page === 'settings') {
        jobs.push(['settings', api('/panel/api/settings')]);
        jobs.push(['pairing', api('/panel/api/pairing')]);
      }
      let authExpired = false;
      const entries = await Promise.all(
        jobs.map(([k, p]) =>
          p.then(v => [k, v]).catch(err => {
            if (err && err.status === 401) authExpired = true;
            return [k, null];
          })
        )
      );
      if (authExpired) return { __authExpired: true };
      return Object.fromEntries(entries);
    },
    async importAccount(item) {
      return api('/panel/api/accounts/import', { method: 'POST', body: { accounts: [item] } });
    },
    async importAccountsBatch(items) {
      return api('/panel/api/accounts/import', { method: 'POST', body: { accounts: items } });
    },
    async refreshAccountCredits(uid) {
      return api(`/panel/api/accounts/${encodeURIComponent(uid)}/refresh`, { method: 'POST', body: {} });
    },
    async startOAuth(payload = 'cn_personal') {
      const body = typeof payload === 'string' ? { realm: payload } : payload;
      return api('/panel/api/login/start', { method: 'POST', body });
    },
    async pollOAuth(id) {
      return api(`/panel/api/login/poll?id=${encodeURIComponent(id)}`);
    },
    async testNode(id) {
      return api(`/panel/api/egress/nodes/${encodeURIComponent(id)}/test`, { method: 'POST', body: {}, timeoutMs: 25000 });
    },
    async forceEnableAccount(uid, forceEnabled, rev) {
      return api(`/panel/api/meta/accounts/${encodeURIComponent(uid)}/force-enable`, {
        method: 'POST',
        body: { force_enabled: forceEnabled },
        expectedRevision: rev,
      });
    },
    async addSubscription(payload) {
      return api('/panel/api/egress/subscriptions', { method: 'POST', body: payload });
    },
    async updateSubscription(id, patch, rev) {
      return api(`/panel/api/egress/subscriptions/${encodeURIComponent(id)}`, {
        method: 'PATCH',
        body: patch,
        expectedRevision: rev,
      });
    },
    async deleteSubscription(id) {
      return api(`/panel/api/egress/subscriptions/${encodeURIComponent(id)}`, {
        method: 'DELETE',
        body: {},
      });
    },
    async refreshSubscription(id) {
      return api(`/panel/api/egress/subscriptions/${encodeURIComponent(id)}/refresh`, { method: 'POST', body: {} });
    },
    async togglePauseMaintenance() {
      return api('/panel/api/maintenance/pause', { method: 'POST', body: {} });
    },
    async getPreferences() {
      const res = await api('/panel/api/preferences');
      if (res && res.revision != null) preferencesRevision = res.revision;
      return res;
    },
    async savePreferences(prefs) {
      const res = await api('/panel/api/preferences', {
        method: 'POST',
        body: { ...(prefs || {}) },
        expectedRevision: preferencesRevision,
      });
      if (res && res.revision != null) preferencesRevision = res.revision;
      return res;
    },
    async getCreditHistory(range = '7D') {
      return api(`/panel/api/credits/history?range=${encodeURIComponent(range)}`);
    },
    async getUsage(range = '24H') {
      return api(`/panel/api/usage?range=${encodeURIComponent(range)}`);
    },
    async getVersion() {
      return api('/panel/api/version');
    },
    async checkVersion() {
      return api('/panel/api/version/check');
    },
    async applyVersionUpdate() {
      return api('/panel/api/version/update', { method: 'POST', body: {} });
    },
    connectRoutingEvents({ onSnapshot, onRouting, onError } = {}) {
      if (typeof EventSource === 'undefined') return { close() {} };
      const es = new EventSource('/panel/api/events/routing', { withCredentials: true });
      es.addEventListener('snapshot', evt => {
        try { onSnapshot && onSnapshot(JSON.parse(evt.data)); } catch {}
      });
      es.addEventListener('routing', evt => {
        try { onRouting && onRouting(JSON.parse(evt.data)); } catch {}
      });
      es.onerror = err => {
        if (onError) onError(err);
      };
      return es;
    },
    async updateAccount(uid, patch, rev) {
      return api(`/panel/api/meta/accounts/${encodeURIComponent(uid)}`, {
        method: 'PATCH',
        body: patch,
        expectedRevision: rev,
      });
    },
    async bindAccount(uid, nodeId, force = false, rev) {
      return api(`/panel/api/meta/accounts/${encodeURIComponent(uid)}/bind`, {
        method: 'POST',
        body: { node_id: nodeId, force },
        expectedRevision: rev,
      });
    },
    async exportAccount(uid) {
      return api(`/panel/api/accounts/${encodeURIComponent(uid)}/export`);
    },
    async exportAccountsZip(uids) {
      const headers = { 'Content-Type': 'application/json', Accept: 'application/zip' };
      if (csrfToken) headers['X-CSRF-Token'] = csrfToken;
      const resp = await fetch('/panel/api/accounts/export-zip', {
        method: 'POST',
        credentials: 'include',
        cache: 'no-store',
        headers,
        body: JSON.stringify({ uids }),
      });
      if (!resp.ok) {
        let msg = `导出 ZIP 失败 (${resp.status})`;
        const ct = resp.headers.get('content-type') || '';
        if (ct.includes('json')) {
          const d = await resp.json().catch(() => null);
          if (d && (d.message || d.error)) msg = d.message || (typeof d.error === 'string' ? d.error : d.error.message);
        }
        throw new Error(msg);
      }
      const disp = resp.headers.get('content-disposition') || '';
      const m = disp.match(/filename="?([^";]+)"?/i);
      const blob = await resp.blob();
      return { blob, filename: m ? m[1] : 'isolated-accounts.zip' };
    },
    async deleteAccount(uid) {
      return api(`/panel/api/accounts/${encodeURIComponent(uid)}`, {
        method: 'DELETE',
        body: {},
      });
    },
    async testAllNodes(opts = {}) {
      const payload = {};
      if (opts.subId && opts.subId !== 'all') payload.sub_id = opts.subId;
      if (Array.isArray(opts.nodeIds) && opts.nodeIds.length) payload.node_ids = opts.nodeIds;
      return api('/panel/api/egress/test', { method: 'POST', body: payload, timeoutMs: 120000 });
    },
    async runTask(taskKey, opts = {}) {
      return api('/panel/api/maintenance/run', {
        method: 'POST',
        body: { task: taskKey, incremental: !opts.onlyFailed, only_failed: !!opts.onlyFailed },
        timeoutMs: 90000,
      });
    },
    async runAllTasks() {
      return api('/panel/api/maintenance/run', {
        method: 'POST',
        body: { incremental: true, exclude: ['token'] },
        timeoutMs: 90000,
      });
    },
    async refreshModels() {
      return api('/panel/api/models/refresh', { method: 'POST', body: {} });
    },
    async saveSettings(patch) {
      const res = await api('/panel/api/settings', {
        method: 'PATCH',
        body: patch,
        expectedRevision: settingsRevision,
      });
      if (res && res.revision != null) settingsRevision = res.revision;
      return res;
    },
    async createPairingCode() {
      const res = await api('/panel/api/pairing/code', { method: 'POST', body: {} });
      if (res && res.revision != null) pairingRevision = res.revision;
      return res;
    },
    async updatePairing(endpoint) {
      const res = await api('/panel/api/pairing', {
        method: 'PATCH',
        body: { endpoint },
        expectedRevision: pairingRevision,
      });
      if (res && res.revision != null) pairingRevision = res.revision;
      return res;
    },
    async rotateSpki() {
      const res = await api('/panel/api/pairing/tls/rotate', { method: 'POST', body: {} });
      if (res && res.revision != null) pairingRevision = res.revision;
      return res;
    },
    async revokeDevice(id) {
      const res = await api(`/panel/api/pairing/devices/${encodeURIComponent(id)}`, {
        method: 'DELETE',
        body: {},
      });
      if (res && res.revision != null) pairingRevision = res.revision;
      return res;
    },
  };

  window.WB_BRIDGE = WB_BRIDGE;
})();
