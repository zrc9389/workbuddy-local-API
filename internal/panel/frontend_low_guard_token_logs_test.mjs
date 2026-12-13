import test from 'node:test';
import assert from 'node:assert/strict';
import {setupDOM, flush} from './frontend_helpers_test.mjs';

function installRuntime() {
  const dom = setupDOM();
  dom.Element.prototype.getContext = () => ({
    fillRect() {}, clearRect() {}, beginPath() {}, stroke() {}, fill() {}, moveTo() {}, lineTo() {},
    arc() {}, save() {}, restore() {}, setTransform() {}, resetTransform() {}, scale() {}, translate() {},
    drawImage() {}, measureText() { return {width: 10}; }, fillText() {}, strokeText() {},
    createImageData() { return {data: []}; }, getImageData() { return {data: []}; }, putImageData() {},
    setLineDash() {}, strokeRect() {}
  });
  dom.Element.prototype.blur = () => {};
  globalThis.window = globalThis;
  globalThis.location = {protocol: 'http:', pathname: '/panel/', port: '7863', origin: 'http://127.0.0.1:7863'};
  globalThis.innerWidth = 1200;
  globalThis.innerHeight = 800;
  globalThis.requestAnimationFrame = () => 1;
  globalThis.cancelAnimationFrame = () => {};
  return dom;
}

function plain(html) {
  return String(html || '').replace(/<[^>]*>/g, '');
}

function stepRow(html, code) {
  return String(html || '').split('data-step-code="').find(part => part.startsWith(code)) || '';
}

function maintenanceStatus(token, extra = {}) {
  return {
    running: false,
    paused: false,
    ...extra,
    steps: [
      token,
      {name: 'checkin', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []},
      {name: 'activity', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []},
      {name: 'travel', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []},
      {name: 'blackcat', state: 'dormant', display_state: 'dormant', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []}
    ]
  };
}

test('low guard cycles through force enable, manual disable and back to guard with real APIs', async () => {
  const dom = installRuntime();
  const calls = [];
  let revision = 1;
  const account = {
    uid: 'u1', nickname: 'Alpha', revision,
    manual_disabled: false, force_enabled: false,
    balance_known: true, balance_blocked: true,
    credits: 20, credits_total: 1000, balance_guard_low: 100,
    state: 'HEALTHY', blocked: false, cooling: false, deletion_pending: false
  };
  const overview = () => ({version: '3.1.1', accounts: [{...account, revision}]});
  globalThis.fetch = async (url, options = {}) => {
    const body = options.body ? JSON.parse(options.body) : {};
    calls.push({url, method: options.method, headers: options.headers || {}, body});
    if (url.endsWith('/force_enable')) {
      account.force_enabled = body.force_enabled === true;
      if (account.force_enabled) account.manual_disabled = false;
    } else if (url.endsWith('/toggle_disabled')) {
      account.manual_disabled = body.disabled === true;
      if (account.manual_disabled) account.force_enabled = false;
    }
    account.balance_blocked = !account.force_enabled;
    revision += 1;
    return {
      status: 200,
      ok: true,
      json: async () => ({
        ok: true,
        revision,
        account: {...account, revision},
        overview: overview(),
        nodes: {nodes: [], bindings: []}
      })
    };
  };

  const {bootGeometricRuntime} = await import('./assets/geometric.js');
  bootGeometricRuntime();
  globalThis.csrfToken = 'test-csrf';
  globalThis.WBState.currentChapter = 'accounts';
  globalThis.syncOverviewData(overview());
  globalThis.renderEditorialStage(false);

  let row = dom.$('editorial-stage-body').innerHTML;
  assert.match(row, /低额保护/);
  assert.match(row, /tone-guard/);
  assert.match(plain(row), /启用/);
  assert.equal(globalThis.WBState.accounts[0].forceOverride, false);

  await globalThis.toggleAccountManual('u1');
  await flush();
  let accountCalls = calls.filter(call => call.url.includes('/panel/api/accounts/u1/'));
  assert.equal(accountCalls[0].url, '/panel/api/accounts/u1/force_enable');
  assert.equal(accountCalls[0].body.force_enabled, true);
  assert.equal(accountCalls[0].headers['X-CSRF-Token'], 'test-csrf');
  assert.equal(globalThis.WBState.accounts[0].forceOverride, true);
  assert.equal(globalThis.WBState.accounts[0].balanceBlocked, false);
  row = dom.$('editorial-stage-body').innerHTML;
  assert.match(row, /强行启用/);
  assert.match(row, /tone-forced/);
  assert.match(plain(row), /停用/);

  await globalThis.toggleAccountManual('u1');
  await flush();
  accountCalls = calls.filter(call => call.url.includes('/panel/api/accounts/u1/'));
  assert.equal(accountCalls[1].url, '/panel/api/accounts/u1/toggle_disabled');
  assert.equal(accountCalls[1].body.disabled, true);
  assert.equal(globalThis.WBState.accounts[0].manualOn, false);
  assert.equal(globalThis.WBState.accounts[0].forceOverride, false);
  row = dom.$('editorial-stage-body').innerHTML;
  assert.match(row, /已停用/);
  assert.match(row, /tone-paused/);
  assert.match(plain(row), /启用/);

  await globalThis.toggleAccountManual('u1');
  await flush();
  accountCalls = calls.filter(call => call.url.includes('/panel/api/accounts/u1/'));
  assert.equal(accountCalls[2].url, '/panel/api/accounts/u1/toggle_disabled');
  assert.equal(accountCalls[2].body.disabled, false);
  assert.equal(globalThis.WBState.accounts[0].manualOn, true);
  assert.equal(globalThis.WBState.accounts[0].forceOverride, false);
  assert.equal(globalThis.WBState.accounts[0].balanceBlocked, true);
  row = dom.$('editorial-stage-body').innerHTML;
  assert.match(row, /低额保护/);
  assert.match(row, /tone-guard/);
  assert.match(plain(row), /启用/);
});

test('token empty state stays permission-less while system results render and remain read-only', async () => {
  const dom = installRuntime();
  globalThis.fetch = async () => ({status: 200, ok: true, json: async () => ({})});
  const {bootGeometricRuntime} = await import('./assets/geometric.js');
  bootGeometricRuntime();
  globalThis.WBState.currentChapter = 'tasks';
  globalThis.WBState.tasks.pausedAll = false;
  globalThis.WBState.tasks.scheduleEnabled = true;
  globalThis.WBState.tasks.selectedStepCode = null;

  globalThis.syncMaintenanceData(maintenanceStatus({name: 'token', state: 'pending', display_state: 'no_permission', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []}));
  globalThis.renderEditorialStage(false);
  let row = stepRow(dom.$('editorial-stage-body').innerHTML, '01');
  assert.match(row, /无权限/);
  assert.match(row, /data-empty-track="1"/);
  assert.match(plain(row), /—/);
  assert.match(row, /data-action="set-task-step"/);
  assert.doesNotMatch(row, /立即执行|全量维护|data-action="run/);

  // With pool accounts present under daily lottery (0/4 before first slot runs),
  // 01 shows 0/4 and 0/0 counts matching other tasks while keeping duration "—" and "无权限".
  globalThis.syncMaintenanceData(maintenanceStatus({
    name: 'token', state: 'no_permission', display_state: 'no_permission', total: 0, pool_total: 4, eligible_total: 4,
    completed: 0, skipped: 0, failed: 0, accounts: []
  }));
  globalThis.renderEditorialStage(false);
  row = stepRow(dom.$('editorial-stage-body').innerHTML, '01');
  assert.match(row, /data-empty-track="0"/);
  assert.match(row, /无权限/);
  assert.match(plain(row), /0\/4/);
  assert.match(plain(row), /0\s*\/\s*0/);
  assert.match(plain(row), /—/);

  const exp = 1900000000;
  const skipAccounts = Array.from({length: 5}, (_, idx) => ({
    uid: `u${idx + 1}`, state: 'skipped', skip_reason: 'cooldown',
    message: '有效期充足，剩余 6 天', token_expires_at: exp, token_remaining_sec: 6 * 86400
  }));
  globalThis.syncMaintenanceData(maintenanceStatus({
    name: 'token', state: 'skipped', display_state: 'skipped', total: 5, completed: 0, skipped: 5, failed: 0,
    duration_ms: 3200, accounts: skipAccounts
  }));
  globalThis.renderEditorialStage(false);
  row = stepRow(dom.$('editorial-stage-body').innerHTML, '01');
  assert.match(row, /data-empty-track="0"/);
  assert.match(row, />跳过<\/span>/);
  assert.match(row, /title="访问令牌续期仅允许系统自动执行，无手动执行权限"/);
  assert.match(plain(row), /5\/5/);
  assert.match(plain(row), /5\s*\/\s*0/);

  globalThis.WBState.tasks.selectedStepCode = '01';
  globalThis.renderEditorialStage(false);
  const tokenDetail = dom.$('editorial-stage-body').innerHTML;
  assert.match(tokenDetail, /今日执行/);
  assert.match(tokenDetail, /上一次执行/);
  assert.match(tokenDetail, /Token已刷新 · 剩 6天/);
  assert.match(tokenDetail, /· \d{2}-\d{2}到期/);
  assert.doesNotMatch(tokenDetail, /令牌剩余|有效期充足/);
  assert.doesNotMatch(tokenDetail, /失败账号及原因|已完成账号明细|跳过账号明细/);
  assert.doesNotMatch(tokenDetail, /立即执行|全量维护|data-action="run/);
  assert.doesNotMatch(tokenDetail, /data-action="set-task-step"/);

  globalThis.WBState.tasks.selectedStepCode = null;
  globalThis.syncMaintenanceData(maintenanceStatus({
    name: 'token', state: 'done', display_state: 'done', total: 5, completed: 3, skipped: 2, failed: 0,
    duration_ms: 3200, accounts: [
      ...Array.from({length: 3}, (_, idx) => ({uid: `d${idx}`, state: 'done', message: '有效期充足，剩余 6 天', token_expires_at: exp, token_remaining_sec: 6 * 86400})),
      ...Array.from({length: 2}, (_, idx) => ({uid: `s${idx}`, state: 'skipped', skip_reason: 'cooldown', message: '有效期充足，剩余 6 天', token_expires_at: exp, token_remaining_sec: 6 * 86400}))
    ]
  }));
  globalThis.renderEditorialStage(false);
  row = stepRow(dom.$('editorial-stage-body').innerHTML, '01');
  assert.match(row, /data-empty-track="0"/);
  assert.doesNotMatch(row, /无权限/);
  assert.match(row, /待完成|正常/);
  assert.match(plain(row), /5\/5/);
  assert.match(plain(row), /2\s*\/\s*0/);

  globalThis.syncMaintenanceData(maintenanceStatus({
    name: 'token', state: 'failed', display_state: 'error', total: 5, completed: 3, skipped: 1, failed: 1,
    duration_ms: 4200, accounts: [
      ...Array.from({length: 3}, (_, idx) => ({uid: `d${idx}`, state: 'done', message: '有效期不足 48 小时，已刷新'})),
      {uid: 's0', state: 'skipped', skip_reason: 'cooldown', message: '有效期充足，剩余 6 天'},
      {uid: 'f0', state: 'failed', message: 'refresh token is invalid'}
    ]
  }));
  globalThis.renderEditorialStage(false);
  row = stepRow(dom.$('editorial-stage-body').innerHTML, '01');
  assert.match(row, /data-empty-track="0"/);
  assert.match(row, /报错/);
  assert.match(row, /tone-fault/);
  assert.match(plain(row), /5\/5/);
  assert.match(plain(row), /1\s*\/\s*1/);
  globalThis.WBState.tasks.selectedStepCode = '01';
  globalThis.renderEditorialStage(false);
  const tokenFailDetail = dom.$('editorial-stage-body').innerHTML;
  assert.doesNotMatch(tokenFailDetail, /失败账号及原因|已完成账号明细|跳过账号明细/);
  assert.match(tokenFailDetail, /令牌隔离/);
  assert.ok(tokenFailDetail.indexOf('令牌隔离') < tokenFailDetail.indexOf('Token已刷新'));
});

test('new WARN and OK events filter across all four tabs and render complete detail cards', async () => {
  const dom = installRuntime();
  globalThis.fetch = async () => ({status: 200, ok: true, json: async () => ({})});
  const {bootGeometricRuntime} = await import('./assets/geometric.js');
  bootGeometricRuntime();
  globalThis.WBState.currentChapter = 'logs';
  globalThis.WBState.logView = 'LIST';
  globalThis.WBState.logPage = 0;
  globalThis.WBState.logFilterCode = 'ALL';
  globalThis.syncLogsData({entries: [
    {id: 'ops-low', time: '2026-12-01T14:00:00+08:00', kind: 'account_state', kind_label: '账号状态', log_status: 'warn', status: 300, source: 'manual', summary: '强行启用低额账号: Alpha（余额 20 < 阈值 100）', detail: '低额保护 -> 强行启用：恢复参与选号'},
    {id: 'ops-bind', time: '2026-12-01T14:01:00+08:00', kind: 'egress_binding', kind_label: '出口绑定', log_status: 'ok', status: 200, source: 'manual', summary: '绑定账号出口: Alpha -> JP-TYO-01', detail: '账号 Alpha 已绑定出口节点 JP-TYO-01；代理凭据已脱敏不记录'},
    {id: 'ops-login', time: '2026-12-01T14:02:00+08:00', kind: 'security_alert', kind_label: '安全告警', log_status: 'warn', status: 300, source: 'system', summary: '管理密码触发防爆破冷却 (阶段 1)', detail: '锁定至 2026-12-01T14:02:15+08:00'},
    {id: 'ops-error', time: '2026-12-01T14:03:00+08:00', kind: 'system_error', kind_label: '系统异常', log_status: 'error', status: 500, source: 'system', summary: '节点刷新失败', detail: 'upstream timeout: dial tcp 10.0.0.1:443'}
  ]});

  globalThis.renderEditorialStage(false);
  let html = dom.$('editorial-stage-body').innerHTML;
  for (const label of ['全部', '正常', '警告', '报错']) assert.match(html, new RegExp(label));
  assert.match(html, /强行启用低额账号/);
  assert.match(html, /绑定账号出口/);
  assert.match(html, /管理密码触发防爆破冷却/);
  assert.match(html, /节点刷新失败/);
  assert.match(html, /color:#f0c987/);
  assert.match(html, /color:#98dfc2/);
  assert.match(html, /color:#ff5c74/);

  globalThis.WBState.logFilterCode = 'WARN';
  globalThis.WBState.logPage = 0;
  globalThis.renderEditorialStage(false);
  html = dom.$('editorial-stage-body').innerHTML;
  assert.match(html, /强行启用低额账号/);
  assert.match(html, /管理密码触发防爆破冷却/);
  assert.doesNotMatch(html, /绑定账号出口/);
  assert.doesNotMatch(html, /节点刷新失败/);

  globalThis.WBState.logFilterCode = 'OK';
  globalThis.renderEditorialStage(false);
  html = dom.$('editorial-stage-body').innerHTML;
  assert.match(html, /绑定账号出口/);
  assert.doesNotMatch(html, /强行启用低额账号/);
  assert.doesNotMatch(html, /管理密码触发防爆破冷却/);

  globalThis.WBState.logFilterCode = 'ERROR';
  globalThis.renderEditorialStage(false);
  html = dom.$('editorial-stage-body').innerHTML;
  assert.match(html, /节点刷新失败/);
  assert.doesNotMatch(html, /绑定账号出口/);

  globalThis.WBState.logFilterCode = 'ALL';
  globalThis.WBState.selectedLogId = 'ops-low';
  globalThis.renderEditorialStage(false);
  html = dom.$('editorial-stage-body').innerHTML;
  assert.match(html, /低额保护 -&gt; 强行启用：恢复参与选号/);
  assert.match(html, /强行启用低额账号/);

  globalThis.WBState.selectedLogId = 'ops-bind';
  globalThis.renderEditorialStage(false);
  html = dom.$('editorial-stage-body').innerHTML;
  assert.match(html, /出口绑定详情/);
  assert.match(html, /JP-TYO-01/);
  assert.match(html, /代理凭据已脱敏不记录/);

  globalThis.WBState.selectedLogId = 'ops-login';
  globalThis.renderEditorialStage(false);
  html = dom.$('editorial-stage-body').innerHTML;
  assert.match(html, /安全告警详情/);
  assert.match(html, /锁定至 2026-12-01T14:02:15\+08:00/);

  globalThis.WBState.selectedLogId = 'ops-error';
  globalThis.renderEditorialStage(false);
  html = dom.$('editorial-stage-body').innerHTML;
  assert.match(html, /系统异常详情/);
  assert.match(html, /upstream timeout: dial tcp 10\.0\.0\.1:443/);
});

test('token not_due skip renders as 跳过 instead of 冷却', async () => {
  const dom = installRuntime();
  globalThis.fetch = async () => ({status: 200, ok: true, json: async () => ({})});
  const {bootGeometricRuntime} = await import('./assets/geometric.js');
  bootGeometricRuntime();
  globalThis.WBState.currentChapter = 'logs';
  globalThis.WBState.logView = 'LIST';
  globalThis.syncLogsData({entries: [{
    id: 'ops-token-not-due', time: '2026-12-01T14:00:00+08:00', kind: 'task_round', kind_label: '任务执行',
    log_status: 'ok', status: 200, source: 'auto', summary: '任务执行 · 跳 1',
    account_returns: [{name: 'Token-01', step: 'token', status: 'skipped', skip_reason: 'not_due', message: '有效期充足，剩余 6 天'}]
  }]});
  globalThis.WBState.selectedLogId = 'ops-token-not-due';
  globalThis.renderEditorialStage(false);
  const html = dom.$('editorial-stage-body').innerHTML;
  assert.match(html, />跳过<\/span>/);
  assert.doesNotMatch(html, /冷却跳过/);
});
