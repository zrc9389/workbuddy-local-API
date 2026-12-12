import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {setupDOM} from './frontend_helpers_test.mjs';
import {handleDataAction} from './assets/editorial-events.js';

test('task buttons enable and run immediately, disable future schedules, and stop on save failure', async () => {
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
  const calls = [];
  let failSchedule = false;
  globalThis.fetch = async (url, options = {}) => {
    calls.push({url, options});
    if (url === '/panel/api/tasks/schedule' && failSchedule) return {status: 500, ok: false, json: async () => ({})};
    if (url === '/panel/api/maintenance/run') return {status: 200, ok: true, json: async () => ({running: true, steps: [{name:'token', state:'running', display_state:'running', total:16, completed:7, skipped:1, failed:8, accounts:[...Array.from({length:7}, (_, i) => ({uid:'ok'+i, state:'done'})), ...Array.from({length:8}, (_, i) => ({uid:'bad'+i, state:'failed', message:'401'})), {uid:'off', state:'skipped'}]}]})};
    if (url === '/panel/api/maintenance/pause') {
      const paused = JSON.parse(options.body).paused;
      return {status:200, ok:true, json:async () => ({running:true, paused, steps:[]})};
    }
    const enabled = options.body ? JSON.parse(options.body).enabled : true;
    return {status: 200, ok: true, json: async () => ({enabled, status: enabled ? 'enabled' : 'disabled'})};
  };
  const { bootGeometricRuntime } = await import('./assets/geometric.js');
  bootGeometricRuntime();
  globalThis.WBState.currentChapter = 'tasks';
  globalThis.csrfToken = 'test-csrf';
  await dom.$('btn-page-chord').fire('click');
  await new Promise(resolve => setImmediate(resolve));
  const call = calls.find(item => item.url === '/panel/api/tasks/schedule');
  assert.ok(call, 'task start click must reach schedule API');
  assert.equal(call.options.method, 'POST');
  assert.equal(call.options.headers['X-CSRF-Token'], 'test-csrf');
  assert.equal(call.options.body, JSON.stringify({enabled: true}));
  const run = calls.find(item => item.url === '/panel/api/maintenance/run');
  assert.ok(run, 'start must immediately run the maintenance batch');
  assert.ok(calls.indexOf(call) < calls.indexOf(run));
  assert.equal(run.options.method, 'POST');
  assert.equal(run.options.headers['X-CSRF-Token'], 'test-csrf');
  assert.deepEqual(JSON.parse(run.options.body), {});
  assert.equal(globalThis.WBState.tasks.steps[0].processedCount, 16);
  assert.equal(globalThis.WBState.tasks.steps[0].okCount, 7);
  assert.equal(globalThis.WBState.tasks.steps[0].skippedCount, 1);
  assert.equal(globalThis.WBState.tasks.steps[0].failures.length, 8);
  assert.match(dom.$('editorial-stage-body').innerHTML, /data-step-code="01"[\s\S]*?data-empty-track="0"/);
  globalThis.WBState.tasks.selectedStepCode = '01';
  globalThis.renderEditorialStage(false);
  assert.match(dom.$('editorial-stage-body').innerHTML, /已处理 16\/16，成功 7，失败 8，跳过 1/);
  globalThis.WBState.tasks.selectedStepCode = null;
  globalThis.renderEditorialStage(false);
  handleDataAction({dataset:{action:'toggle-maintenance-pause'}}, {});
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(globalThis.WBState.tasks.pausedAll, true);
  handleDataAction({dataset:{action:'toggle-maintenance-pause'}}, {});
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(globalThis.WBState.tasks.pausedAll, false);
  assert.deepEqual(calls.filter(item => item.url === '/panel/api/maintenance/pause').map(item => JSON.parse(item.options.body).paused), [true, false]);
  const stopButton = dom.$('btn-page-ripple');
  for (const handler of stopButton.listeners.get('click') || []) await handler.call(stopButton, {});
  await new Promise(resolve => setImmediate(resolve));
  const disable = calls.filter(item => item.url === '/panel/api/tasks/schedule').at(-1);
  assert.equal(disable.options.method, 'POST');
  assert.equal(disable.options.headers['X-CSRF-Token'], 'test-csrf');
  assert.equal(disable.options.body, JSON.stringify({enabled: false}));
  assert.equal(globalThis.WBState.tasks.scheduleEnabled, false);
  assert.equal(calls.filter(item => item.url === '/panel/api/maintenance/run').length, 1, 'disable must not start a batch');
  for (const handler of stopButton.listeners.get('click') || []) await handler.call(stopButton, {});
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(JSON.parse(calls.filter(item => item.url === '/panel/api/tasks/schedule').at(-1).options.body).enabled, true);
  assert.equal(globalThis.WBState.tasks.scheduleEnabled, true);
  assert.equal(calls.filter(item => item.url === '/panel/api/maintenance/run').length, 1, 're-enabling the schedule must not start a batch');
  failSchedule = true;
  await dom.$('btn-page-chord').fire('click');
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(calls.filter(item => item.url === '/panel/api/maintenance/run').length, 1, 'failed schedule save must not start a batch');

  // Single-stage execution stays fixed even after chapter switches.
  failSchedule = false;
  globalThis.WBState.tasks.twoStageTokenArmed = false;
  globalThis.WBState.tasks.running = false;
  await dom.$('btn-page-chord').fire('click');
  await new Promise(resolve => setImmediate(resolve));
  const dailyRun = calls.filter(item => item.url === '/panel/api/maintenance/run').at(-1);
  assert.deepEqual(JSON.parse(dailyRun.options.body), {});
  assert.equal(globalThis.WBState.tasks.twoStageTokenArmed, false);
  assert.equal(dom.$('btn-page-chord').getAttribute('data-scramble'), 'START ALL TASKS');

  // Preserve active ring busy + spin acceleration across chapter switch
  globalThis.setPreviewFrameState('busy', 0);
  globalThis.switchChapterInPlace('overview');
  assert.equal(globalThis.WBState.ringState, 'busy');
  assert.equal(globalThis.WBState.isGlobalSpinning, true);
  assert.equal(globalThis.WBState.tasks.twoStageTokenArmed, false);

  // Return to tasks page: no token re-arm, every click runs the same four daily steps.
  globalThis.switchChapterInPlace('tasks');
  assert.equal(dom.$('btn-page-chord').getAttribute('data-scramble'), 'START ALL TASKS');
  globalThis.WBState.tasks.running = false;
  await dom.$('btn-page-chord').fire('click');
  await new Promise(resolve => setImmediate(resolve));
  const repeatedRun = calls.filter(item => item.url === '/panel/api/maintenance/run').at(-1);
  assert.deepEqual(JSON.parse(repeatedRun.options.body), {});
  assert.equal(globalThis.WBState.tasks.twoStageTokenArmed, false);
  assert.equal(dom.$('btn-page-chord').getAttribute('data-scramble'), 'START ALL TASKS');
  for (const btnId of ['btn-page-chord', 'btn-page-ripple']) {
    const cls = dom.$(btnId).className || '';
    assert.equal(/\baction-feedback-(busy|success|error)\b/.test(cls), false, `${btnId} must not flash action-feedback classes on task actions`);
  }

  const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8');
  assert.ok(!source.includes('RENEW TOKENS'), 'token renewal button label must be removed');

  // 系统未执行 token 时显示无权限；休眠轨道仍使用统一浅灰满轨。
  const dormantStatus = {running: true, paused: false, steps: [
    {name:'token', state:'pending', display_state:'no_permission', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'checkin', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'activity', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'travel', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'growth', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'blackcat', state:'dormant', display_state:'dormant', total:3, completed:2, skipped:0, failed:0, accounts:[]}
  ]};
  globalThis.syncMaintenanceData(dormantStatus);
  globalThis.WBState.tasks.running = false;
  globalThis.WBState.tasks.activeStep = -1;
  globalThis.renderEditorialStage(false);
  const dormantHTML = dom.$('editorial-stage-body').innerHTML;
  assert.equal(globalThis.WBState.tasks.steps[0].progress, 0);
  assert.match(dormantHTML, /data-step-code="01"[\s\S]*?data-empty-track="1"[\s\S]*?无权限/);
  const dormantBlackcatRow = dormantHTML.split('data-step-code="').find(part => part.startsWith('06')) || '';
  assert.match(dormantBlackcatRow, /data-empty-track="0"/, 'dormant blackcat with active counts must keep its columns');
  assert.match(dormantBlackcatRow, /task-active-track[^>]*width:100%/);
  assert.match(dormantBlackcatRow, /task-gray-track[^>]*right:0[^>]*width:0%/, 'active dormant counts must not become a gray overlay');
  assert.doesNotMatch(dormantHTML, /data-step-code="01"[\s\S]*?待执行[\s\S]*?data-step-code="02"/);
  assert.doesNotMatch(dormantHTML, /data-step-code="01"[\s\S]*?执行中[\s\S]*?data-step-code="02"/);

  // Token pending uses 无权限 while other steps stay 待执行/休眠.
  const pendingStatus = {running: false, paused: false, steps: [
    {name:'token', state:'pending', display_state:'no_permission', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'checkin', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'activity', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'travel', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'growth', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'blackcat', state:'dormant', display_state:'dormant', total:2, completed:1, failed:0, accounts:[]}
  ]};
  globalThis.syncMaintenanceData(pendingStatus);
  globalThis.renderEditorialStage(false);
  const pendingHTML = dom.$('editorial-stage-body').innerHTML;
  assert.match(pendingHTML, /data-step-code="01"[\s\S]*?无权限[\s\S]*?data-step-code="02"/);
  assert.match(pendingHTML, /data-step-code="02"[\s\S]*?待执行[\s\S]*?data-step-code="03"/);
  const pendingTokenRow = pendingHTML.split('data-step-code="').find(part => part.startsWith('01')) || '';
  assert.match(pendingTokenRow, /data-empty-track="1"/);
  assert.match(pendingTokenRow, /task-gray-track[^>]*right:0[^>]*width:100%/, 'no-permission token must show a full light-grey track');

  // Token 仍无手动权限，但自动执行有明细时必须展示真实进度与计数。
  const tokenDoneStatus = {running: false, paused: false, steps: [
    {name:'token', state:'done', display_state:'pending_run', total:4, completed:3, skipped:1, failed:0, accounts:[
      {uid:'a', state:'done'}, {uid:'b', state:'done'}, {uid:'c', state:'done'}, {uid:'d', state:'skipped', skip_reason:'cooldown', message:'Token 本周期已刷新成功'}
    ]},
    {name:'checkin', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'activity', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'travel', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'growth', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'blackcat', state:'dormant', display_state:'dormant', total:0, completed:0, skipped:0, failed:0, accounts:[]}
  ]};
  globalThis.syncMaintenanceData(tokenDoneStatus);
  globalThis.renderEditorialStage(false);
  const tokenDoneHTML = dom.$('editorial-stage-body').innerHTML;
  const tokenDoneRow = tokenDoneHTML.split('data-step-code="').find(part => part.startsWith('01')) || '';
  assert.doesNotMatch(tokenDoneRow, /无权限/);
  assert.match(tokenDoneRow, /待完成/);
  assert.match(tokenDoneRow, /data-empty-track="0"/);
  assert.match(tokenDoneRow, /title="访问令牌续期仅允许系统自动执行，无手动执行权限"/);
  assert.equal(globalThis.WBState.tasks.steps[0].skippedCount, 1);

  // Token 自动执行有失败时必须显示红色报错与真实比例计数。
  const tokenFaultStatus = {running: false, paused: false, steps: [
    {name:'token', state:'done', display_state:'error', total:4, completed:2, skipped:1, failed:1, accounts:[
      {uid:'a', state:'done'}, {uid:'b', state:'done'}, {uid:'c', state:'skipped', skip_reason:'cooldown', message:'冷却跳过'},
      {uid:'d', state:'failed', message:'upstream 500'}
    ]},
    {name:'checkin', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'activity', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'travel', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'growth', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
    {name:'blackcat', state:'dormant', display_state:'dormant', total:0, completed:0, skipped:0, failed:0, accounts:[]}
  ]};
  globalThis.syncMaintenanceData(tokenFaultStatus);
  globalThis.renderEditorialStage(false);
  const tokenFaultHTML = dom.$('editorial-stage-body').innerHTML;
  const tokenFaultRow = tokenFaultHTML.split('data-step-code="').find(part => part.startsWith('01')) || '';
  assert.match(tokenFaultRow, /报错/);
  assert.match(tokenFaultRow, /tone-fault/);
  assert.match(tokenFaultRow, /data-empty-track="0"/);
  assert.match(tokenFaultRow, /title="访问令牌续期仅允许系统自动执行，无手动执行权限"/);
  assert.equal(globalThis.WBState.tasks.steps[0].failures.length, 1);

  // Schedule disabled: all six tracks, including dormant/empty, show a full gray bar.
  globalThis.WBState.tasks.scheduleEnabled = false;
  globalThis.WBState.tasks.pausedAll = false;
  globalThis.WBState.tasks.steps.forEach(step => { step.displayState = 'paused'; });
  dom.$('editorial-stage-body').innerHTML = '';
  globalThis.renderEditorialStage(false);
  const disabledHTML = dom.$('editorial-stage-body').innerHTML;
  for (let i = 1; i <= 6; i++) {
    const code = String(i).padStart(2, '0');
    const row = disabledHTML.split('data-step-code="').find(part => part.startsWith(code)) || '';
    if (code === '01') {
      assert.match(row, /tone-paused[^>]*>已暂停<\/span>/);
      assert.match(row, /title="访问令牌续期仅允许系统自动执行，无手动执行权限"/);
    } else {
      assert.match(row, /tone-paused[^>]*>已暂停<\/span>/, `disabled task ${code} must show 已暂停`);
    }
    assert.match(row, /task-gray-track[^>]*right:0[^>]*width:100%/, `disabled task ${code} must fill its right-anchored gray track`);
    assert.match(row, /task-gray-track[^>]*box-shadow:-2\.5px 0 0 0 #050605/, `disabled task ${code} must use the original gray bar shadow`);
    assert.match(row, /task-active-track[^>]*left-0[^>]*transition:width 0\.45s cubic-bezier\(0, 0, 0\.2, 1\)/, `disabled task ${code} must restore the original active-track easing`);
  }

  // Returning to the task page while disabled must seed at the right edge and expand right-to-left.
  const rafQueue = [];
  const previousRaf = globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame = callback => {
    rafQueue.push(callback);
    return rafQueue.length;
  };
  dom.$('editorial-stage-body').innerHTML = '';
  globalThis.renderEditorialStage(true);
  const transitionStartHTML = dom.$('editorial-stage-body').innerHTML;
  for (let i = 1; i <= 6; i++) {
    const code = String(i).padStart(2, '0');
    const row = transitionStartHTML.split('data-step-code="').find(part => part.startsWith(code)) || '';
    assert.match(row, /task-gray-track[^>]*right:0[^>]*width:0%/, `disabled task ${code} must seed its gray track at the right edge`);
    assert.match(row, /transition:width 0\.55s cubic-bezier\(0, 0, 0\.2, 1\), box-shadow 0\.2s ease/, `disabled task ${code} must use the page-entry easing`);
  }
  assert.ok(rafQueue.length > 0, 'disabled task tracks must schedule their width transition');
  assert.match(source, /const initGrayWidth = \(animateBars && unifiedGray\) \? '0%' : \(unifiedGray \? '100%' : '0%'\)/);
  assert.match(source, /grayTrack\.style\.width = \(metrics\.isPaused \|\| metrics\.isEmpty\) \? '100%' : '0%'/);
  assert.match(source, /grayTrack\.style\.boxShadow = metrics\.isPaused \? '-2\.5px 0 0 0 #050605' : 'none'/);
  globalThis.requestAnimationFrame = previousRaf;

  // Re-enabling keeps only token/dormant-empty tracks as unified light-grey full bars.
  globalThis.WBState.tasks.scheduleEnabled = true;
  dom.$('editorial-stage-body').innerHTML = '';
  globalThis.renderEditorialStage(false);
  const enabledHTML = dom.$('editorial-stage-body').innerHTML;
  for (let i = 1; i <= 6; i++) {
    const code = String(i).padStart(2, '0');
    const row = enabledHTML.split('data-step-code="').find(part => part.startsWith(code)) || '';
    const fullGray = code === '06';
    assert.match(row, new RegExp(`task-gray-track[^>]*right:0[^>]*width:${fullGray ? '100' : '0'}%`), `enabled task ${code} gray overlay target`);
    assert.match(row, /task-active-track[^>]*width:100%/, `enabled task ${code} active track must stay full width`);
    assert.match(row, /task-gray-track[^>]*box-shadow:none/, `enabled task ${code} must clear the gray edge shadow`);
    if (code === '01') {
      assert.match(row, /data-empty-track="0"/, 'active token progress must not use empty-track semantics');
      assert.match(row, /title="访问令牌续期仅允许系统自动执行，无手动执行权限"/);
    }
  }
});

test('account token expiry column and skipped-deleted import notice', () => {
  const localDom = setupDOM();
  const now = Date.now();
  const secondsFromNow = days => Math.floor((now + days * 86400000) / 1000);
  globalThis.syncOverviewData({accounts: [
    {uid: 't30', nickname: 'Token30', realm: 'cn', token_expires_at: secondsFromNow(30.2)},
    {uid: 't5', nickname: 'Token5', realm: 'cn', token_expires_at: secondsFromNow(5.2)},
    {uid: 'texp', nickname: 'TokenExpired', realm: 'cn', token_expires_at: secondsFromNow(-1)},
    {uid: 'tzero', nickname: 'TokenZero', realm: 'cn'}
  ]});
  globalThis.WBState.currentChapter = 'accounts';
  globalThis.WBState.accountFilter = 'ALL';
  globalThis.WBState.accountPage = 0;
  globalThis.renderEditorialStage(false);
  const html = localDom.$('editorial-stage-body').innerHTML;
  assert.match(html, /grid-template-columns: 108px 46px 74px 62px 54px/);
  assert.match(html, /flex items-center shrink-0 ml-4/);
  assert.match(html, /w-\[30px\] text-left shrink-0 ml-5" data-action="toggle-account-manual"/);
  assert.match(html, /title="访问令牌剩余有效期"/);
  const rowFor = name => html.split('data-hover-label="ACC // ').find(part => part.startsWith(name.toUpperCase())) || '';
  assert.match(rowFor('Token30'), /30d/);
  assert.match(rowFor('Token5'), /5\.[12]d/);
  assert.match(rowFor('TokenExpired'), /已过期/);
  assert.match(rowFor('TokenExpired'), /tone-fault/);
  assert.match(rowFor('TokenZero'), /—/);
  assert.match(globalThis.accountImportNotice({skipped_deleted: 2}, '新增 1 个账号'), /已拦截 2 个已删除账号未导入/);
});

test('token row stays a light-grey empty track when it did not execute, and empty maintenance clears stale rows', () => {
  const localDom = setupDOM();
  const steps = [
    {name: 'token', state: 'done', display_state: 'no_permission', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []},
    {name: 'checkin', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []},
    {name: 'activity', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []},
    {name: 'travel', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []},
    {name: 'growth', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []},
    {name: 'blackcat', state: 'dormant', display_state: 'dormant', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []}
  ];
  globalThis.WBState.currentChapter = 'tasks';
  globalThis.WBState.tasks.scheduleEnabled = true;
  globalThis.WBState.tasks.pausedAll = false;
  globalThis.WBState.tasks.steps = [];
  localDom.$('editorial-stage-body').innerHTML = '';
  globalThis.syncMaintenanceData({running: true, paused: false, steps});
  globalThis.renderEditorialStage(false);
  const html = localDom.$('editorial-stage-body').innerHTML;
  const tokenRow = html.split('data-step-code="').find(part => part.startsWith('01')) || '';
  assert.match(tokenRow, /data-empty-track="1"/);
  assert.match(tokenRow, /无权限/);
  assert.match(tokenRow, /task-active-track[^>]*width:100%/);

  // Even if the runtime briefly points activeStep at the token row, an empty token track stays silent.
  globalThis.WBState.tasks.running = true;
  globalThis.WBState.tasks.activeStep = 0;
  localDom.$('editorial-stage-body').innerHTML = '';
  globalThis.renderEditorialStage(false);
  const runningEmptyTokenRow = localDom.$('editorial-stage-body').innerHTML
    .split('data-step-code="').find(part => part.startsWith('01')) || '';
  assert.match(runningEmptyTokenRow, /data-empty-track="1"/);
  assert.match(runningEmptyTokenRow, /无权限/);
  assert.doesNotMatch(runningEmptyTokenRow, /执行中/);
  assert.match(runningEmptyTokenRow, /task-active-track[^>]*width:100%/);

  globalThis.syncMaintenanceData({running: false, paused: false, steps: []});
  assert.equal(globalThis.WBState.tasks.steps.length, 0, 'empty steps must clear stale rows');
  globalThis.syncMaintenanceData({running: false, paused: false, steps: null});
  assert.equal(globalThis.WBState.tasks.steps.length, 0, 'non-array steps must clear stale rows');
});

test('pending task columns keep derived totals and durations across pause and schedule toggles', async () => {
  const localDom = setupDOM();
  localDom.Element.prototype.getContext = () => ({
    fillRect() {}, clearRect() {}, beginPath() {}, stroke() {}, fill() {}, moveTo() {}, lineTo() {},
    arc() {}, save() {}, restore() {}, setTransform() {}, resetTransform() {}, scale() {}, translate() {},
    drawImage() {}, measureText() { return {width: 10}; }, fillText() {}, strokeText() {},
    createImageData() { return {data: []}; }, getImageData() { return {data: []}; }, putImageData() {},
    setLineDash() {}, strokeRect() {}
  });
  localDom.Element.prototype.blur = () => {};
  globalThis.window = globalThis;
  globalThis.location = {protocol: 'http:', pathname: '/panel/', port: '7863', origin: 'http://127.0.0.1:7863'};
  globalThis.innerWidth = 1200;
  globalThis.innerHeight = 800;
  globalThis.requestAnimationFrame = () => 1;
  const {bootGeometricRuntime} = await import('./assets/geometric.js');
  bootGeometricRuntime();
  globalThis.WBState.currentChapter = 'tasks';
  globalThis.WBState.tasks.selectedStepCode = null;
  globalThis.WBState.tasks.scheduleEnabled = true;
  globalThis.WBState.tasks.pausedAll = false;
  globalThis.WBState.accounts = [
    {uid: 'a1'}, {uid: 'a2'}, {uid: 'a3'},
    {uid: 'blocked', blocked: true},
    {uid: 'deleted', deletionPending: true}
  ];
  globalThis.syncMaintenanceData({running: false, paused: false, steps: [
    {name: 'token', state: 'pending', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []},
    {name: 'checkin', state: 'pending', total: 0, completed: 0, skipped: 0, failed: 0, duration_ms: 1250, accounts: []},
    {name: 'activity', state: 'pending', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []},
    {name: 'travel', state: 'pending', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []},
    {name: 'growth', state: 'pending', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []},
    {name: 'blackcat', state: 'dormant', total: 0, completed: 0, skipped: 0, failed: 0, accounts: []}
  ]});
  for (const code of ['02', '03', '04']) {
    const step = globalThis.WBState.tasks.steps.find(item => item.code === code);
    assert.equal(step.totalCount, 3, `${code} must derive eligible active account total`);
  }
  assert.equal(globalThis.WBState.tasks.steps[1].dur, '1.3s', 'pending duration must remain visible when backend supplies it');

  const rowFor = html => code => (html.split('data-step-code="').find(part => part.startsWith(code)) || '');
  const assertColumns = (html, stateLabel) => {
    for (const code of ['02', '03', '04']) {
      const row = rowFor(html)(code);
      assert.match(row, /<span style="color:#fff">0<\/span><span[^>]*>\/3<\/span>/, `${code} ratio must stay 0/3 while ${stateLabel}`);
      assert.match(row, /<span class="text-white\/45">0<\/span><span[^>]*>\/<\/span><span class="text-white\/45">0<\/span>/, `${code} skip/fail must stay 0/0 while ${stateLabel}`);
      assert.doesNotMatch(row, /color:rgba\(255,255,255,.35\)">—</, `${code} must not collapse to an em dash while ${stateLabel}`);
    }
    const checkinRow = rowFor(html)('02');
    assert.match(checkinRow, /1\.3s/, `duration must persist while ${stateLabel}`);
  };

  globalThis.renderEditorialStage(false);
  assertColumns(localDom.$('editorial-stage-body').innerHTML, 'pending');

  globalThis.WBState.tasks.pausedAll = true;
  globalThis.updateTaskScheduleVisual(true, true);
  globalThis.renderEditorialStage(false);
  assertColumns(localDom.$('editorial-stage-body').innerHTML, 'paused');

  globalThis.WBState.tasks.pausedAll = false;
  globalThis.WBState.tasks.scheduleEnabled = false;
  globalThis.updateTaskScheduleVisual(false, true);
  globalThis.renderEditorialStage(false);
  assertColumns(localDom.$('editorial-stage-body').innerHTML, 'schedule-disabled');

  globalThis.WBState.tasks.scheduleEnabled = true;
  globalThis.updateTaskScheduleVisual(true, true);
  globalThis.renderEditorialStage(false);
  assertColumns(localDom.$('editorial-stage-body').innerHTML, 'resumed');

  const tokenRow = rowFor(localDom.$('editorial-stage-body').innerHTML)('01');
  const dormantRow = rowFor(localDom.$('editorial-stage-body').innerHTML)('06');
  assert.match(tokenRow, /color:rgba\(255,255,255,.35\)">—</);
  assert.match(dormantRow, /color:rgba\(255,255,255,.35\)">—</);
});

test('task segment animations are defined once and never replay scaleX', () => {
  const indexSrc = readFileSync(new URL('./index.html', import.meta.url), 'utf8');
  const cssSrc = readFileSync(new URL('./assets/tailwind.css', import.meta.url), 'utf8');
  assert.equal((indexSrc.match(/@keyframes taskSkipReveal/g) || []).length, 0);
  assert.equal((indexSrc.match(/@keyframes taskFaultBurst/g) || []).length, 0);
  assert.equal((cssSrc.match(/@keyframes taskSkipReveal/g) || []).length, 1);
  assert.equal((cssSrc.match(/@keyframes taskFaultBurst/g) || []).length, 1);
  assert.equal((indexSrc.match(/\.task-skip-pop\s*\{/g) || []).length, 0);
  assert.equal((cssSrc.match(/\.task-skip-pop\s*\{/g) || []).length, 1);
  assert.doesNotMatch(cssSrc, /taskFaultBurst[\s\S]{0,160}scaleX/);
  assert.doesNotMatch(cssSrc, /taskSkipReveal[\s\S]{0,160}scaleX/);
});

test('schedule toggles animate the original right-anchored gray overlay and left-anchored colored track', async () => {
  const localDom = setupDOM();
  localDom.Element.prototype.getContext = () => ({
    fillRect() {}, clearRect() {}, beginPath() {}, stroke() {}, fill() {}, moveTo() {}, lineTo() {},
    arc() {}, save() {}, restore() {}, setTransform() {}, resetTransform() {}, scale() {}, translate() {},
    drawImage() {}, measureText() { return {width: 10}; }, fillText() {}, strokeText() {},
    createImageData() { return {data: []}; }, getImageData() { return {data: []}; }, putImageData() {},
    setLineDash() {}, strokeRect() {}
  });
  localDom.Element.prototype.blur = () => {};
  globalThis.window = globalThis;
  globalThis.location = {protocol: 'http:', pathname: '/panel/', port: '7863', origin: 'http://127.0.0.1:7863'};
  globalThis.innerWidth = 1200;
  globalThis.innerHeight = 800;
  globalThis.requestAnimationFrame = () => 1;
  const {bootGeometricRuntime} = await import('./assets/geometric.js');
  bootGeometricRuntime();

  const log = [];
  const makeStyle = label => new Proxy({}, {
    set(target, prop, value) {
      log.push(`${label}.${prop}=${value}`);
      target[prop] = value;
      return true;
    }
  });
  const active = {style: makeStyle('active')};
  const gray = {style: makeStyle('gray')};
  const ok = {style: makeStyle('seg-ok')};
  const skip = {style: makeStyle('seg-skip')};
  const fault = {style: makeStyle('seg-fault')};
  const remaining = {style: makeStyle('seg-remaining')};
  const elements = {
    '.task-active-track': active,
    '.task-gray-track': gray,
    '.task-seg-ok': ok,
    '.task-seg-skip': skip,
    '.task-seg-fault': fault,
    '.task-seg-remaining': remaining
  };
  const stateSpan = {textContent: '', className: ''};
  const shell = {
    getAttribute(name) { return name === 'data-empty-track' ? '0' : null; },
    setAttribute() {},
    querySelector(selector) { return elements[selector] || null; }
  };
  const row = {
    children: [{}, {}, {}, {}, {}, stateSpan],
    querySelector(selector) { return selector === '.task-line-shell' ? shell : null; }
  };
  globalThis.WBState.tasks.steps = [{
    code: '01', backendState: 'done', totalCount: 4, okCount: 2, skippedCount: 1,
    failures: [{uid: 'failed'}], progress: 100
  }];
  globalThis.WBState.tasks.scheduleEnabled = false;
  globalThis.WBState.tasks.pausedAll = false;
  const originalQuerySelectorAll = globalThis.document.querySelectorAll;
  globalThis.document.querySelectorAll = selector =>
    selector === '#editorial-stage-body .editorial-row' ? [row] : originalQuerySelectorAll.call(globalThis.document, selector);

  window.updateTaskScheduleVisual(true, true);

  assert.ok(log.includes('seg-ok.width=50%'));
  assert.ok(log.includes('seg-skip.width=25%'));
  assert.ok(log.includes('seg-fault.width=25%'));
  assert.ok(log.includes('active.width=100%'), 'active track must stay full width while gray slides away');
  assert.ok(log.includes('seg-remaining.width=0%'));
  assert.deepEqual(log.filter(item => item.startsWith('gray.')), [
    'gray.right=0',
    'gray.transition=width 0.55s cubic-bezier(0, 0, 0.2, 1), box-shadow 0.2s ease',
    'gray.width=0%',
    'gray.boxShadow=none'
  ]);
  assert.ok(!log.includes('gray.reflow'), 'schedule toggle must not force a reflow reset');

  log.length = 0;
  window.updateTaskScheduleVisual(false, true);
  globalThis.document.querySelectorAll = originalQuerySelectorAll;
  assert.deepEqual(log.filter(item => item.startsWith('gray.')), [
    'gray.right=0',
    'gray.transition=width 0.55s cubic-bezier(0, 0, 0.2, 1), box-shadow 0.2s ease',
    'gray.width=100%',
    'gray.boxShadow=-2.5px 0 0 0 #050605'
  ]);
  assert.ok(log.includes('active.width=100%'), 'disabling must not squash the active track');
  assert.ok(log.includes('seg-ok.width=50%') && log.includes('seg-skip.width=25%') && log.includes('seg-fault.width=25%'),
    'disabling must keep colored segments at stable coordinates');
  assert.ok(!log.includes('active.width=0%'), 'no active-track collapse is allowed');

  const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8');
  assert.match(source, /syncTaskScheduleData\(schedule\)\)\s*updateTaskScheduleVisual\(schedule\.enabled, true\)/);
});

test('task tracks keep stable geometry and columns across active, partial, empty, dormant and token states', async () => {
  const localDom = setupDOM();
  localDom.Element.prototype.getContext = () => ({
    fillRect() {}, clearRect() {}, beginPath() {}, stroke() {}, fill() {}, moveTo() {}, lineTo() {},
    arc() {}, save() {}, restore() {}, setTransform() {}, resetTransform() {}, scale() {}, translate() {},
    drawImage() {}, measureText() { return {width: 10}; }, fillText() {}, strokeText() {},
    createImageData() { return {data: []}; }, getImageData() { return {data: []}; }, putImageData() {},
    setLineDash() {}, strokeRect() {}
  });
  localDom.Element.prototype.blur = () => {};
  globalThis.window = globalThis;
  globalThis.location = {protocol: 'http:', pathname: '/panel/', port: '7863', origin: 'http://127.0.0.1:7863'};
  globalThis.innerWidth = 1200;
  globalThis.innerHeight = 800;
  globalThis.requestAnimationFrame = () => 1;
  const {bootGeometricRuntime} = await import('./assets/geometric.js');
  bootGeometricRuntime();

  globalThis.WBState.currentChapter = 'tasks';
  globalThis.WBState.accounts = [
    {uid: 'a1'}, {uid: 'a2'}, {uid: 'a3'},
    {uid: 'blocked', blocked: true},
    {uid: 'deleted', deletionPending: true}
  ];
  globalThis.WBState.tasks.steps = [
    {code: '01', key: 'token', name: '访问令牌续期', backendState: 'done', totalCount: 0, okCount: 0, skippedCount: 0, failedCount: 0, failures: [], progress: 100, dur: '—'},
    {code: '02', key: 'checkin', name: '每日定时签到', backendState: 'done', totalCount: 3, okCount: 3, skippedCount: 0, failedCount: 0, failures: [], progress: 100, dur: '1.2s'},
    {code: '03', key: 'activity', name: '每日活跃上报', backendState: 'partial', totalCount: 3, okCount: 1, skippedCount: 1, failedCount: 1, failures: [{uid: 'x'}], progress: 100, dur: '2s'},
    {code: '04', key: 'travel', name: '猫猫旅行状态', backendState: 'pending', totalCount: 3, okCount: 0, skippedCount: 0, failedCount: 0, failures: [], progress: 0, dur: '—'},
    {code: '05', key: 'growth', name: '成长任务', backendState: 'pending', totalCount: 3, okCount: 0, skippedCount: 0, failedCount: 0, failures: [], progress: 0, dur: '—'},
    {code: '06', key: 'blackcat', name: '夜猫子对话', backendState: 'dormant', totalCount: 0, okCount: 0, skippedCount: 0, failedCount: 0, failures: [], progress: 0, dur: '—'}
  ];
  globalThis.WBState.tasks.scheduleEnabled = true;
  globalThis.WBState.tasks.pausedAll = false;

  const log = [];
  const makeStyle = label => new Proxy({}, {
    set(target, prop, value) {
      log.push(`${label}.${prop}=${value}`);
      target[prop] = value;
      return true;
    }
  });
  const makeRow = index => {
    const stateSpan = {textContent: '', className: ''};
    const elements = {
      '.task-active-track': {style: makeStyle(`r${index}.active`)},
      '.task-gray-track': {style: makeStyle(`r${index}.gray`)},
      '.task-seg-ok': {style: makeStyle(`r${index}.ok`)},
      '.task-seg-skip': {style: makeStyle(`r${index}.skip`)},
      '.task-seg-fault': {style: makeStyle(`r${index}.fault`)},
      '.task-seg-remaining': {style: makeStyle(`r${index}.remaining`)}
    };
    const rowShell = {
      setAttribute() {},
      querySelector(selector) { return elements[selector] || null; }
    };
    return {
      children: [{}, {}, {}, {}, {}, stateSpan],
      querySelector(selector) { return selector === '.task-line-shell' ? rowShell : null; }
    };
  };
  const rows = globalThis.WBState.tasks.steps.map((_, index) => makeRow(index));
  const originalQuerySelectorAll = globalThis.document.querySelectorAll;
  globalThis.document.querySelectorAll = selector =>
    selector === '#editorial-stage-body .editorial-row' ? rows : originalQuerySelectorAll.call(globalThis.document, selector);

  window.updateTaskScheduleVisual(false, true);
  const disabledGray = log.filter(item => item.endsWith('.gray.width=100%'));
  assert.equal(disabledGray.length, 6, 'paused/disabled state must fill all six gray overlays');
  assert.ok(!log.includes('r0.active.width=0%') && !log.includes('r1.active.width=0%'), 'paused state must not collapse active tracks');

  log.length = 0;
  window.updateTaskScheduleVisual(true, true);
  for (const index of [0, 5]) {
    assert.ok(log.includes(`r${index}.gray.width=100%`), `token/dormant row ${index} stays empty-gray when enabled`);
    assert.ok(log.includes(`r${index}.active.width=100%`), `token/dormant row ${index} active track stays full width`);
  }
  for (const index of [1, 2, 3, 4]) {
    assert.ok(log.includes(`r${index}.gray.width=0%`), `active/partial/pending row ${index} must reveal active segments`);
    assert.ok(log.includes(`r${index}.active.width=100%`), `active/partial/pending row ${index} must not squash`);
    assert.ok(!log.includes(`r${index}.gray.width=100%`), `active/partial/pending row ${index} must not flash a full overlay`);
  }

  log.length = 0;
  window.updateTaskScheduleVisual(false, true);
  for (const index of [1, 2, 3, 4]) {
    const widths = log.filter(item => item === `r${index}.gray.width=100%`);
    assert.equal(widths.length, 1, `pausing row ${index} must slide directly to 100%`);
    assert.ok(!log.some(item => item === `r${index}.gray.width=0%`), `pausing row ${index} must not reset to 0% first`);
  }
  window.updateTaskScheduleVisual(true, true);
  const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8');
  assert.equal((source.match(/function applyTaskTrackVisual\(/g) || []).length, 1);
  assert.doesNotMatch(source, /grayTrack\.style\.width = isPaused \? '0%' : '100%'/);
  assert.doesNotMatch(source, /activeTrack\.style\.width = \(unifiedGray \|\| isEmptyTrack\) \? '0%'/);
});

test('task step detail uses four clean columns, fail-done-skip order, concise text and four result states', () => {
  setupDOM();
  globalThis.window = globalThis;
  globalThis.WBState.accounts = [
    {uid: 'u1', name: 'Alpha', region: 'CN'},
    {uid: 'u2', name: 'Beta', region: 'CN'},
    {uid: 'u3', name: 'Gamma', region: 'GLOBAL'},
    {uid: 'u4', name: 'Delta', region: 'CN'},
    {uid: 'u5', name: 'Epsilon', region: 'CN'},
    {uid: 'u6', name: 'Zeta', region: 'CN'}
  ];
  const cstNow = new Date(Date.now() + 8 * 3600000);
  const nextAvailableAt = new Date(Date.UTC(
    cstNow.getUTCFullYear(), cstNow.getUTCMonth(), cstNow.getUTCDate() + 1, 23, 0, 0
  ) - 8 * 3600000).toISOString();
  const emptyStep = (name, index) => ({
    name, state: 'done', display_state: 'done', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [], credits_gained: 0,
    __testMarker: `batch-b-detail-${index}`
  });
  const steps = [
    emptyStep('token', 0),
    emptyStep('checkin', 1),
    emptyStep('activity', 2),
    {
      name: 'travel', state: 'partial', display_state: 'error', total: 6, completed: 4, skipped: 1, failed: 1, credits_gained: 25,
      accounts: [
        {uid: 'u1', state: 'done', message: '已领取旅行奖励 (+5)'},
        {uid: 'u2', state: 'done', message: '已领奖 (+10) 并已派出旅行'},
        {uid: 'u3', state: 'done', message: '显式零积分 +99 不得回退', credits_delta: 0},
        {uid: 'u4', state: 'done', message: '完成'},
        {uid: 'u5', state: 'failed', message: 'UNAUTHORIZED: token expired for a very long upstream response body'},
        {uid: 'u6', state: 'skipped', skip_reason: 'cooldown', message: '当日已确认产出（北京时间自然日去重）', next_available_at: nextAvailableAt}
      ]
    }
  ];
  globalThis.syncMaintenanceData({running: false, paused: false, steps});
  const travelStep = globalThis.WBState.tasks.steps.find(step => step.code === '04');
  assert.equal(travelStep.doneAccounts.length, 4);
  assert.deepEqual(travelStep.doneAccounts.map(item => item.creditsDelta), [5, 10, 0, 0]);
  assert.equal(travelStep.creditsGained, 25);
  assert.equal(globalThis.formatNextAvailableCST({next_available_at: nextAvailableAt}), '次日 23:00');
  assert.equal(globalThis.formatNextAvailableCST({next_available_text: '次日 08:15 可用'}), '次日 08:15');

  globalThis.WBState.currentChapter = 'tasks';
  globalThis.WBState.tasks.scheduleEnabled = true;
  globalThis.WBState.tasks.selectedStepCode = '04';
  globalThis.renderEditorialStage(false);
  const detailHtml = domBodyHtml();
  assert.match(detailHtml, /04 猫猫旅行状态/);
  assert.match(detailHtml, /grid-template-columns: minmax\(84px, 100px\) 34px minmax\(0, 1fr\) 62px;/);
  assert.doesNotMatch(detailHtml, /grid-template-columns: 112px 58px 64px minmax\(0, 1fr\) 72px;/);
  assert.doesNotMatch(detailHtml, />已完成<\/span>/);
  assert.doesNotMatch(detailHtml, />失败<\/span>/);
  assert.doesNotMatch(detailHtml, />冷却跳过<\/span>/);

  assert.doesNotMatch(detailHtml, /失败账号及原因|已完成账号明细|跳过账号明细/);
  const failPos = detailHtml.indexOf('令牌失效需重登');
  const donePos = detailHtml.indexOf('已领取旅行奖励');
  const skipPos = detailHtml.indexOf('次日 23:00 可用');
  assert.ok(failPos >= 0 && donePos > failPos && skipPos > donePos, 'details must render fail -> done -> active skip for every step');

  assert.match(detailHtml, /Epsilon[\s\S]*?tone-fault[^>]*>令牌隔离<\/span>/);
  assert.match(detailHtml, /Zeta[\s\S]*?次日 23:00 可用[\s\S]*?tone-guard[^>]*>跳过<\/span>/);
  assert.match(detailHtml, /Alpha[\s\S]*?title="已领取旅行奖励 \(\+5\)">已领奖<\/span>[\s\S]*?\+\s*5/);
  assert.match(detailHtml, /Beta[\s\S]*?title="已领奖 \(\+10\) 并已派出旅行">已领奖 \+10 并派出<\/span>[\s\S]*?\+\s*10/);
  assert.doesNotMatch(detailHtml, />已领取旅行奖励 \(\+5\)<\/span>/);
  assert.doesNotMatch(detailHtml, />已领奖 \(\+10\) 并已派出旅行<\/span>/);
  assert.match(detailHtml, /Gamma[\s\S]*?显式零积分 \+99 不得回退/);
  assert.match(detailHtml, /Delta[\s\S]*?完成/);
  assert.match(detailHtml, /\+25 积分/);
  assert.match(detailHtml, /tone-forced[^>]*>\+5<\/span>/);
  assert.match(detailHtml, /tone-forced[^>]*>\+10<\/span>/);
  assert.match(detailHtml, /text-white\/45[^>]*>收益待校准<\/span>/);
  assert.doesNotMatch(detailHtml, /tone-forced[^>]*>\+99<\/span>/);
  assert.doesNotMatch(detailHtml, /暂无失败记录/);
  const tailwind = readFileSync(new URL('./assets/tailwind.css', import.meta.url), 'utf8');
  assert.match(tailwind, /\.tone-forced\s*\{[^}]*#98dfc2/);
  assert.match(tailwind, /\.tone-fault\s*\{[^}]*#ff5c74/);
  assert.match(tailwind, /\.tone-guard\s*\{[^}]*#f0c987/);
});

function domBodyHtml() {
  return globalThis.document.getElementById('editorial-stage-body').innerHTML;
}

test('schedule_skipped logs render as yellow warnings with summary and detail', () => {
  setupDOM();
  globalThis.window = globalThis;
  globalThis.WBState.currentChapter = 'logs';
  globalThis.WBState.logView = 'LIST';
  globalThis.WBState.logFilterCode = 'ALL';
  globalThis.WBState.logPage = 0;
  globalThis.WBState.selectedLogId = null;
  globalThis.syncLogsData({entries: [{
    id: 'schedule-skip-1',
    time: '2026-11-28T12:00:00+08:00',
    kind: 'schedule_skipped',
    summary: '排程停用，跳过本轮任务',
    detail: '夜间窗口已启用，但每日排程处于停用状态。'
  }]});
  assert.equal(globalThis.WBState.logs[0].logStatus, 'warn');
  assert.equal(globalThis.WBState.logs[0].kindLabel, '排程跳过');

  globalThis.renderEditorialStage(false);
  let html = domBodyHtml();
  assert.match(html, /排程停用，跳过本轮任务/);
  assert.match(html, /style="color:#f0c987;">警告<\/span>/);

  globalThis.WBState.selectedLogId = 'schedule-skip-1';
  globalThis.renderEditorialStage(false);
  html = domBodyHtml();
  assert.match(html, /排程跳过详情/);
  assert.match(html, /排程停用，跳过本轮任务/);
  assert.match(html, /夜间窗口已启用，但每日排程处于停用状态。/);
  assert.match(html, /border-left:2px solid #f0c987/);
});
