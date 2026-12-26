/**
 * WorkBuddy V4.0.0-beta.5 — 控制台 HTTP/SSE API 桥接层（CSRF + 乐观锁修订号管理）。
 */
(() => {
  'use strict';

  let csrfToken = '';
  let settingsRevision = 1;
  let pairingRevision = 1;
  let preferencesRevision = 1;
  let isLive = false;
  let onAuthExpired = null;

  function notifyAuthExpired(status) {
    if (status === 401) {
      csrfToken = '';
      if (typeof onAuthExpired === 'function') {
        try { onAuthExpired(); } catch {}
      }
    }
  }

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
        const isAuth = String(path || '').startsWith('/auth/');
        const te = new Error(isAuth ? '认证请求超时，请检查网关连接' : `接口请求超时（${path}），请稍后重试`);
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
      const pStr = String(path || '');
      if (!pStr.startsWith('/auth/login') && !pStr.startsWith('/auth/password')) {
        notifyAuthExpired(resp.status);
      }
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
    set onAuthExpired(fn) {
      onAuthExpired = typeof fn === 'function' ? fn : null;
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
      const [overview, egress, maintenance, models, logs, settings, pairing, telemetry, version, routing, creditHistory7, preferences, plugins] =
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
          api('/panel/api/preferences').catch(() => null),
          api('/panel/api/plugins').catch(() => null),
        ]);
      if (settings && settings.revision != null) settingsRevision = settings.revision;
      if (pairing && pairing.revision != null) pairingRevision = pairing.revision;
      if (preferences && preferences.revision != null) preferencesRevision = preferences.revision;
      return { overview, egress, maintenance, models, logs, settings, pairing, telemetry, version, routing, creditHistory7, preferences: preferences || { revision: preferencesRevision, preferences: {} }, plugins };
    },
    async refreshSnapshot() {
      return api('/panel/api/refresh', { method: 'POST', body: {}, timeoutMs: 45000 });
    },
    async pollLive(page, opts = {}) {
      const canUpdateSettingsRev = typeof opts.canUpdateSettingsRevision === 'function' ? opts.canUpdateSettingsRevision : () => true;
      const canUpdatePairingRev = typeof opts.canUpdatePairingRevision === 'function' ? opts.canUpdatePairingRevision : () => true;
      const jobs = [
        ['telemetry', api('/panel/api/telemetry')],
        ['overview', api('/panel/api/overview')],
      ];
      if (page === 'tasks' || page === 'logs') jobs.push(['maintenance', api('/panel/api/maintenance/status')]);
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
      if (authExpired) {
        notifyAuthExpired(401);
        return { __authExpired: true };
      }
      const out = Object.fromEntries(entries);
      if (out.settings && out.settings.revision != null && canUpdateSettingsRev()) settingsRevision = out.settings.revision;
      if (out.pairing && out.pairing.revision != null && canUpdatePairingRev()) pairingRevision = out.pairing.revision;
      return out;
    },
    async importAccountsBatch(items) {
      return api('/panel/api/accounts/import', { method: 'POST', body: { accounts: items } });
    },
    async refreshAccountCredits(uid) {
      return api(`/panel/api/accounts/${encodeURIComponent(uid)}/refresh`, { method: 'POST', body: {}, timeoutMs: 30000 });
    },
    async startOAuth(payload = 'cn_personal') {
      const body = typeof payload === 'string' ? { realm: payload } : payload;
      return api('/panel/api/login/start', { method: 'POST', body, timeoutMs: 25000 });
    },
    async pollOAuth(id) {
      return api(`/panel/api/login/poll?id=${encodeURIComponent(id)}`, { timeoutMs: 25000 });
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
      return api('/panel/api/egress/subscriptions', { method: 'POST', body: payload, timeoutMs: 45000 });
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
      return api(`/panel/api/egress/subscriptions/${encodeURIComponent(id)}/refresh`, { method: 'POST', body: {}, timeoutMs: 45000 });
    },
    async savePreferences(prefs) {
      try {
        const res = await api('/panel/api/preferences', {
          method: 'POST',
          body: { ...(prefs || {}) },
          expectedRevision: preferencesRevision,
        });
        if (res && res.revision != null) preferencesRevision = res.revision;
        return res;
      } catch (err) {
        if (err && err.status === 409) {
          const latest = await api('/panel/api/preferences').catch(() => null);
          if (latest && latest.revision != null) {
            preferencesRevision = latest.revision;
            const retry = await api('/panel/api/preferences', {
              method: 'POST',
              body: { ...(prefs || {}) },
              expectedRevision: preferencesRevision,
            });
            if (retry && retry.revision != null) preferencesRevision = retry.revision;
            return retry;
          }
        }
        throw err;
      }
    },
    async getCreditHistory(range = '7D') {
      return api(`/panel/api/credits/history?range=${encodeURIComponent(range)}`);
    },
    async getVersion() {
      return api('/panel/api/version');
    },
    async checkVersion() {
      return api('/panel/api/version/check', { method: 'POST', body: {}, timeoutMs: 25000 });
    },
    async applyVersionUpdate() {
      return api('/panel/api/version/update', { method: 'POST', body: {}, timeoutMs: 120000 });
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
      const ctrl = typeof AbortController !== 'undefined' ? new AbortController() : null;
      const timer = ctrl ? setTimeout(() => ctrl.abort(), 60000) : null;
      let resp;
      try {
        resp = await fetch('/panel/api/accounts/export-zip', {
          method: 'POST',
          credentials: 'include',
          cache: 'no-store',
          headers,
          signal: ctrl ? ctrl.signal : undefined,
          body: JSON.stringify({ uids }),
        });
      } catch (fetchErr) {
        if (timer) clearTimeout(timer);
        if (fetchErr && fetchErr.name === 'AbortError') {
          throw new Error('导出 ZIP 超时，请减少单次选择数量后重试');
        }
        throw fetchErr;
      }
      if (timer) clearTimeout(timer);
      const hdrCsrf = resp.headers.get('X-CSRF-Token');
      if (hdrCsrf) csrfToken = hdrCsrf;
      if (!resp.ok) {
        notifyAuthExpired(resp.status);
        let msg = `导出 ZIP 失败 (${resp.status})`;
        const ct = resp.headers.get('content-type') || '';
        if (ct.includes('json')) {
          const d = await resp.json().catch(() => null);
          if (d && d.csrf_token) csrfToken = d.csrf_token;
          if (d && (d.message || d.error)) msg = d.message || (typeof d.error === 'string' ? d.error : d.error.message);
        }
        throw new Error(msg);
      }
      const disp = resp.headers.get('content-disposition') || '';
      const mStar = disp.match(/filename\*\s*=\s*UTF-8''([^;\s]+)/i);
      const mPlain = disp.match(/filename="?([^";]+)"?/i);
      let filename = 'isolated-accounts.zip';
      if (mStar && mStar[1]) {
        try { filename = decodeURIComponent(mStar[1]); } catch { filename = mStar[1]; }
      } else if (mPlain && mPlain[1]) {
        filename = mPlain[1];
      }
      const blob = await resp.blob();
      return { blob, filename };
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
      if (opts.refreshSubs) payload.refresh_subs = true;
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
      return api('/panel/api/models/refresh', { method: 'POST', body: {}, timeoutMs: 45000 });
    },
    async updateModelPolicy({ id, realm, disabled, contextLength }) {
      const body = { id };
      if (realm != null) body.realm = realm;
      if (typeof disabled === 'boolean') body.disabled = disabled;
      if (contextLength != null) body.context_length = Number(contextLength);
      return api('/panel/api/model_policy', { method: 'POST', body });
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
    async getPlugins() {
      return api('/panel/api/plugins');
    },
    async rescanPlugins() {
      return api('/panel/api/plugins/rescan', { method: 'POST', body: {} });
    },
    async trustPlugin(id, { enable = true, grantedCapabilities, expectedRevision } = {}) {
      const body = { enable };
      if (Array.isArray(grantedCapabilities)) body.granted_capabilities = grantedCapabilities;
      return api(`/panel/api/plugins/${encodeURIComponent(id)}/trust`, {
        method: 'POST',
        body,
        expectedRevision,
      });
    },
    async updatePlugin(id, patch, expectedRevision) {
      return api(`/panel/api/plugins/${encodeURIComponent(id)}`, {
        method: 'PATCH',
        body: patch,
        expectedRevision,
      });
    },
    async getPluginUi(id) {
      return api(`/panel/api/plugins/${encodeURIComponent(id)}/ui`, { timeoutMs: 12000 });
    },
    async invokePluginAction(id, payload) {
      return api(`/panel/api/plugins/${encodeURIComponent(id)}/action`, {
        method: 'POST',
        body: payload || {},
        timeoutMs: 45000,
      });
    },
  };

  window.WB_BRIDGE = WB_BRIDGE;
})();
