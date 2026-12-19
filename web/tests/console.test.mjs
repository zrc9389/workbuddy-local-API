import test from 'node:test';
import assert from 'node:assert/strict';
import { createLiveProvider } from '../js/api/live-provider.js';
import { createDemoProvider } from '../js/api/demo-provider.js';
import { assertDataProvider } from '../js/api/capabilities.js';
import { createScope } from '../js/core/dom.js';
import { createAuthGate } from '../js/core/auth-gate.js';

// A small event/DOM adapter tests authentication state and cancellation in Node.
// Browser layout and CSP enforcement still require a separate browser pass.
function authHarness(provider, authenticated = () => {}) {
  const saved = new Map(['document', 'FormData', 'requestAnimationFrame', 'matchMedia'].map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  const classes = () => {
    const values = new Set();
    return { add: (...items) => items.forEach(value => values.add(value)), remove: (...items) => items.forEach(value => values.delete(value)), contains: value => values.has(value), toggle(value, force) { const enabled = force ?? !values.has(value); enabled ? values.add(value) : values.delete(value); return enabled; } };
  };
  const doc = new EventTarget();
  const elements = new Map();
  const host = {
    classList: classes(), listeners: {}, attrs: {}, html: '',
    setAttribute(key, value) { this.attrs[key] = value; },
    addEventListener(type, fn) { this.listeners[type] = fn; },
    set innerHTML(value) {
      if (this.button) this.button.isConnected = false;
      this.html = value;
      this.input = { name: 'password', value: '', focus() { doc.activeElement = this; } };
      this.button = { disabled: false, isConnected: true, focus() { doc.activeElement = this; } };
      this.status = { textContent: '' };
      this.form = { classList: classes(), input: this.input, querySelector: selector => selector.includes('button') ? this.button : this.input };
      this.slots = Array.from({ length: 6 }, () => ({ classList: classes() }));
    },
    get innerHTML() { return this.html; },
    querySelector(selector) { return selector === '#login-status' ? this.status : selector.includes('input') ? this.input : this.button; },
    querySelectorAll() { return this.slots; },
    replaceChildren() { this.innerHTML = ''; }
  };
  elements.set('login-overlay', host);
  elements.set('logout', new EventTarget());
  elements.set('sidebar', { inert: false });
  elements.set('main', { inert: false });
  elements.set('page', { focus() { doc.activeElement = this; } });
  doc.getElementById = id => elements.get(id);
  doc.querySelectorAll = () => [];
  doc.body = { classList: classes() };
  globalThis.document = doc;
  globalThis.FormData = class { constructor(form) { this.form = form; } get() { return this.form.input.value; } };
  globalThis.requestAnimationFrame = fn => fn();
  globalThis.matchMedia = () => ({ matches: true });
  const scope = createScope();
  const gate = createAuthGate({ provider, onAuthenticated: authenticated, scope });
  return {
    host, doc, gate,
    submit: () => host.listeners.submit({ preventDefault() {}, target: host.form }),
    input(value) { host.input.value = value; host.listeners.input({ target: host.input }); },
    restore() { scope.dispose(); for (const [key, value] of saved) { if (value) Object.defineProperty(globalThis, key, value); else delete globalThis[key]; } }
  };
}

test('Auth first-run shutter, six key tiles, login error recovery and reduced-motion unlock', async () => {
  let fail = true;
  let attempts = 0;
  let authenticated = 0;
  const harness = authHarness({
    getSession: async () => ({ authenticated: false, initialized: false }),
    login: async ({ password }) => { attempts++; assert.equal(password, 'sixkey'); if (fail) throw new Error('密钥错误'); return { authenticated: true }; },
    logout: async () => ({ authenticated: false })
  }, () => { authenticated++; });
  try {
    await harness.gate.init();
    assert.ok(harness.host.classList.contains('open'));
    assert.ok(harness.doc.body.classList.contains('console-locked'));
    assert.equal(harness.doc.getElementById('main').inert, true);
    assert.match(harness.host.innerHTML, /首次启动：输入至少 6 位新密钥初始化并解锁/);
    assert.equal((harness.host.innerHTML.match(/class="lk-slot"/g) || []).length, 6);
    assert.match(harness.host.innerHTML, /login-shutter login-shutter-top/);
    assert.match(harness.host.innerHTML, /login-shutter login-shutter-bot/);
    harness.input('abc');
    assert.equal(harness.host.slots.filter(slot => slot.classList.contains('lit')).length, 3);
    await harness.submit();
    assert.equal(attempts, 0);
    harness.input('sixkey');
    await harness.submit();
    assert.equal(harness.host.button.disabled, false);
    assert.equal(harness.host.status.textContent, '密钥错误');
    assert.equal(authenticated, 0);
    fail = false;
    const form = harness.host.form;
    await harness.submit();
    assert.equal(authenticated, 1);
    assert.equal(harness.host.classList.contains('open'), false);
    assert.equal(harness.host.classList.contains('splitting'), false);
    assert.equal(form.classList.contains('unlocked'), false);
    assert.equal(harness.doc.body.classList.contains('console-locked'), false);
    assert.equal(harness.doc.getElementById('main').inert, false);
  } finally { harness.restore(); }
});

test('Auth animated shutter completes; locking cancels a stale login and coalesces logout', async () => {
  let resolveLogin;
  let authenticated = 0;
  let logouts = 0;
  const harness = authHarness({
    login: () => new Promise(resolve => { resolveLogin = resolve; }),
    logout: async () => { logouts++; await harness.gate.lock(); }
  }, () => { authenticated++; });
  try {
    harness.gate.show();
    harness.input('sixkey');
    const stale = harness.submit();
    await harness.gate.lock();
    resolveLogin({ authenticated: true }); await stale;
    assert.equal(authenticated, 0);
    assert.equal(logouts, 1);
    assert.ok(harness.host.classList.contains('open'));
    globalThis.matchMedia = () => ({ matches: false });
    harness.input('sixkey');
    const login = harness.submit();
    resolveLogin({ authenticated: true });
    await new Promise(resolve => setImmediate(resolve));
    assert.ok(harness.host.classList.contains('splitting'));
    assert.ok(harness.host.form.classList.contains('unlocked'));
    await login;
    assert.equal(harness.host.classList.contains('open'), false);
    assert.equal(harness.doc.body.classList.contains('console-locked'), false);
  } finally { harness.restore(); }
});

test('Live and Demo implement the complete provider contract', () => {
  for (const provider of [createLiveProvider(), createDemoProvider()]) {
    assert.equal(assertDataProvider(provider), provider);
    provider.dispose();
  }
});

test('Demo account import, item revisions, exclusive binding, force and 12-stage deletion', async () => {
  const provider = createDemoProvider();
  try {
    assert.equal((await provider.login({ password: 'demo-key' })).authenticated, true);
    assert.deepEqual((await provider.importAccounts({ accounts: [{ uid: 'new-account', name: '新增账号' }] })).imported, ['new-account']);
    let account = await provider.getAccount('new-account');
    const occupied = (await provider.getEgress()).nodes.find(node => node.account_uid);
    await assert.rejects(provider.bindAccount(account.uid, { node_id: occupied.id }, { expectedRevision: account.revision }), { status: 409 });
    account = await provider.bindAccount(account.uid, { node_id: occupied.id, force: true }, { expectedRevision: account.revision });
    assert.equal((await provider.getNode(occupied.id)).account_uid, account.uid);
    assert.equal((await provider.getAccount(occupied.account_uid)).node_id, null);
    await assert.rejects(provider.updateAccount(account.uid, { disabled: true }, { expectedRevision: account.revision - 1 }), { status: 409 });
    account = await provider.updateAccount(account.uid, { disabled: true }, { expectedRevision: account.revision });
    assert.equal(account.status, 'disabled');
    const result = await provider.deleteAccount(account.uid, { expectedRevision: account.revision });
    assert.equal(result.stages.length, 12);
    assert.ok(result.stages.every(stage => stage.status === 'done'));
    assert.equal((await provider.getNode(occupied.id)).account_uid, null);
    await assert.rejects(async () => provider.getAccount(account.uid), { status: 404 });
    assert.equal((await provider.logout()).authenticated, false);
  } finally { provider.dispose(); }
});

test('Demo nodes, subscriptions, run/pause/resume excluding token, and refresh cooldown', async () => {
  const provider = createDemoProvider();
  try {
    const node = await provider.importNode({ name: '自定义节点', region: '香港', uri: 'socks5://127.0.0.1:1080' });
    assert.equal(node.protocol, 'socks5');
    assert.equal(node.region, '香港');
    await provider.testNode(node.id, { expectedRevision: node.revision });
    assert.equal((await provider.getNode(node.id)).latency_ms, 42);
    const all = await provider.testAllNodes();
    assert.equal(all.tested, (await provider.getEgress()).nodes.length);
    const subscription = await provider.addSubscription({ name: '订阅', content: 'direct://' });
    assert.ok((await provider.getEgress()).subscriptions.some(value => value.id === subscription.id));
    const token = (await provider.getMaintenance()).tasks.find(task => task.key === 'token');
    await assert.rejects(provider.runTask('token'));
    await provider.runTask('checkin');
    await provider.runAllTasks();
    const before = (await provider.getMaintenance()).tasks;
    assert.equal((await provider.pauseTasks()).paused, true);
    assert.equal((await provider.pauseTasks()).paused, false);
    assert.deepEqual((await provider.getMaintenance()).tasks, before);
    assert.deepEqual((await provider.getMaintenance()).tasks.find(task => task.key === 'token'), token);
    const refresh = await provider.refreshModels();
    assert.ok(Date.parse(refresh.refresh_available_at) - Date.now() > 119000);
    assert.equal((await provider.getModels()).refresh_available_at, refresh.refresh_available_at);
    await assert.rejects(provider.refreshModels(), { status: 429 });
  } finally { provider.dispose(); }
});

test('Demo history ranges remain finite after import; settings conflicts and pairing operations', async () => {
  const provider = createDemoProvider();
  try {
    await provider.importAccounts({ accounts: [{ uid: 'without-history' }] });
    for (const range of ['7D', '30D']) {
      const history = await provider.getCreditHistory({ query: { range } });
      assert.equal(history.points.length, Number.parseInt(range));
      assert.ok(history.points.every(point => Number.isFinite(point.balance)));
    }
    assert.notEqual((await provider.getUsage({ query: { range: '6H' } })).req, (await provider.getUsage({ query: { range: '24H' } })).req);
    let settings = await provider.getSettings();
    await provider.updateSettings({ threshold: 123 }, { expectedRevision: settings.revision });
    await assert.rejects(provider.updateSettings({ threshold: 124 }, { expectedRevision: settings.revision }), { status: 409 });
    assert.equal((await provider.getSettings()).threshold, 123);
    assert.equal((await provider.changePassword({ new_password: 'new-key' })).changed, true);
    const start = Date.now();
    let pairing = await provider.createPairingCode();
    assert.match(pairing.pair_code, /^\d{6}$/);
    assert.ok(Date.parse(pairing.expires_at) - start <= 60000);
    assert.ok(Date.parse(pairing.expires_at) - start >= 59000);
    const previousSPKI = pairing.spki;
    pairing = await provider.rotateSPKI();
    assert.notEqual(pairing.spki, previousSPKI);
    const device = pairing.devices[0];
    const revoked = await provider.revokeDevice(device.id, { expectedRevision: pairing.revision });
    assert.ok(!revoked.devices.some(value => value.id === device.id));
    const logs = await provider.getLogs();
    assert.equal((await provider.getLog(logs.logs[0].id)).id, logs.logs[0].id);
    assert.equal((await provider.checkVersion()).update_available, false);
    const abort = new AbortController(); abort.abort();
    await assert.rejects(provider.getOverview({ signal: abort.signal }), { name: 'AbortError' });
  } finally { provider.dispose(); }
});

test('Live sends the existing methods, paths, CSRF, item revisions and range queries', async () => {
  const requests = [];
  const provider = createLiveProvider({ fetch: async (url, options) => {
    requests.push({ url, ...options, body: options.body ? JSON.parse(options.body) : undefined });
    return Response.json({ authenticated: true, csrf_token: 'test-csrf' });
  } });
  const options = { expectedRevision: 7 };
  const uid = 'account/with space';
  const calls = [
    ['getSession', [], 'GET', '/auth/session'],
    ['login', [{ password: 'test-key' }], 'POST', '/auth/login'],
    ['getOverview', [], 'GET', '/panel/api/overview'],
    ['getAccounts', [], 'GET', '/panel/api/accounts'],
    ['updateAccount', [uid, { disabled: true }, options], 'PATCH', '/panel/api/meta/accounts/account%2Fwith%20space'],
    ['bindAccount', [uid, { node_id: 'node-1', force: true }, options], 'POST', '/panel/api/meta/accounts/account%2Fwith%20space/bind'],
    ['deleteAccount', [uid, options], 'DELETE', '/panel/api/accounts/account%2Fwith%20space'],
    ['importAccounts', [{ accounts: [] }], 'POST', '/panel/api/accounts/import'],
    ['getEgress', [], 'GET', '/panel/api/egress'],
    ['importNode', [{ name: 'node' }], 'POST', '/panel/api/egress/nodes/import'],
    ['addSubscription', [{ name: 'subscription' }], 'POST', '/panel/api/egress/subscriptions'],
    ['testNode', ['node-1', options], 'POST', '/panel/api/egress/nodes/node-1/test'],
    ['testAllNodes', [], 'POST', '/panel/api/egress/test'],
    ['getMaintenance', [], 'GET', '/panel/api/maintenance/status'],
    ['runTask', ['checkin'], 'POST', '/panel/api/maintenance/run'],
    ['runAllTasks', [], 'POST', '/panel/api/maintenance/run'],
    ['pauseTasks', [], 'POST', '/panel/api/maintenance/pause'],
    ['getModels', [], 'GET', '/panel/api/models'],
    ['refreshModels', [], 'POST', '/panel/api/models/refresh'],
    ['getPoints', [], 'GET', '/panel/api/credits'],
    ['getCreditHistory', [{ query: { range: '30D' } }], 'GET', '/panel/api/credits/history?range=30D'],
    ['getUsage', [{ query: { range: '6H' } }], 'GET', '/panel/api/usage?range=6H'],
    ['getLogs', [], 'GET', '/panel/api/logs'],
    ['getLog', ['log-1'], 'GET', '/panel/api/logs/log-1'],
    ['getSettings', [], 'GET', '/panel/api/settings'],
    ['updateSettings', [{ threshold: 99 }, options], 'PATCH', '/panel/api/settings'],
    ['changePassword', [{ new_password: 'new-key' }], 'POST', '/auth/password'],
    ['getPairing', [], 'GET', '/panel/api/pairing'],
    ['createPairingCode', [], 'POST', '/panel/api/pairing/code'],
    ['rotateSPKI', [], 'POST', '/panel/api/pairing/tls/rotate'],
    ['revokeDevice', ['device-1', options], 'DELETE', '/panel/api/pairing/devices/device-1'],
    ['getVersion', [], 'GET', '/panel/api/version'],
    ['checkVersion', [], 'GET', '/panel/api/version/check']
  ];
  try {
    for (const [method, args, verb, path] of calls) {
      await provider[method](...args);
      const request = requests.at(-1);
      assert.equal(request.url, path, method);
      assert.equal(request.method, verb, method);
      assert.equal(request.credentials, 'include');
      if (verb !== 'GET') assert.equal(request.headers['X-CSRF-Token'], 'test-csrf');
      if (args.includes(options)) assert.equal(request.body.expected_revision, 7);
      if (method === 'login') assert.deepEqual(request.body, { password: 'test-key' });
      if (method === 'runAllTasks') assert.deepEqual(request.body.exclude, ['token']);
    }
    const count = requests.length;
    await assert.rejects(provider.runTask('token'));
    assert.equal(requests.length, count);
  } finally { provider.dispose(); }
});

test('Live surfaces 409 conflicts and 401 unauthorized without hiding the server message', async () => {
  for (const [status, event] of [[409, 'conflict'], [401, 'unauthorized']]) {
    const provider = createLiveProvider({ fetch: async () => Response.json({ message: '明确的服务错误' }, { status }) });
    let fired = false;
    provider.events.addEventListener(event, () => { fired = true; });
    try {
      await assert.rejects(provider.updateSettings({ threshold: 1 }), { status, message: '明确的服务错误' });
      assert.equal(fired, true);
    } finally { provider.dispose(); }
  }
});
