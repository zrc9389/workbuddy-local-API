import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');

function sliceBetween(startMarker, endMarker) {
  const start = source.indexOf(startMarker);
  assert.notEqual(start, -1, `missing ${startMarker}`);
  const end = source.indexOf(endMarker, start);
  assert.ok(end > start, `missing boundary ${endMarker}`);
  return source.slice(start, end);
}

const helperSource = sliceBetween('        let accountDeletionEpoch = 0;', '        function normalizeRevision(value)');

function taskStepFixture() {
  return {
    backendState: 'failed',
    okCount: 2,
    skippedCount: 0,
    failedCount: 1,
    expiredCount: 0,
    processedCount: 3,
    totalCount: 3,
    progress: 100,
    doneAccounts: [{uid: 'u1', state: 'done'}, {uid: 'u2', state: 'done'}],
    skips: [],
    failures: [{uid: 'u3', state: 'failed'}],
    preFailures: [{uid: 'u1', state: 'failed'}],
    preSkips: [{uid: 'u1', state: 'skipped'}],
    prevExecution: {
      completed: 2,
      skipped: 0,
      failed: 0,
      expired: 0,
      total: 2,
      doneAccounts: [{uid: 'u1'}, {uid: 'u2'}],
      skips: [],
      failures: [],
    },
  };
}

test('deletion tombstone purges every task view slice and sanitizes stale payloads', () => {
  const state = {
    accounts: [{uid: 'u1'}, {uid: 'u2'}],
    tasks: {steps: [taskStepFixture()]},
    deletedUIDs: new Set(),
  };
  const context = vm.createContext({WBState: state, Set, Object, Array, String, Boolean, Math, Number});
  vm.runInContext(helperSource, context);
  context.rememberDeletedAccountUID('u1');
  context.purgeDeletedUIDFromWBState('u1');

  assert.deepEqual(Array.from(state.accounts, account => account.uid), ['u2']);
  assert.ok(state.deletedUIDs.has('u1'));
  const step = state.tasks.steps[0];
  for (const key of ['doneAccounts', 'skips', 'failures', 'preFailures', 'preSkips']) {
    assert.equal(step[key].some(item => item.uid === 'u1'), false, `${key} retained deleted uid`);
  }
  for (const key of ['doneAccounts', 'skips', 'failures']) {
    assert.equal(step.prevExecution[key].some(item => item.uid === 'u1'), false, `prevExecution.${key} retained deleted uid`);
  }
  assert.equal(step.okCount, 1);
  assert.equal(step.totalCount, 2);
  assert.equal(step.prevExecution.total, 1);

  const overview = context.sanitizeOverviewPayloadForDeletion({accounts: [{uid: 'u1'}, {uid: 'u2'}]});
  assert.deepEqual(overview.accounts.map(account => account.uid), ['u2']);
  const maintenance = context.sanitizeMaintenancePayloadForDeletion({
    steps: [{
      accounts: [{uid: 'u1', state: 'done'}, {uid: 'u2', state: 'done'}],
      pre_accounts: [{uid: 'u1', state: 'skipped'}],
      last_attempt: {accounts: [{uid: 'u1', state: 'done'}, {uid: 'u2', state: 'done'}], total: 2, completed: 2},
      prev_execution: {accounts: [{uid: 'u1', state: 'done'}], total: 1, completed: 1},
    }],
  });
  assert.deepEqual(maintenance.steps[0].accounts.map(account => account.uid), ['u2']);
  assert.equal(maintenance.steps[0].pre_accounts.length, 0);
  assert.equal(maintenance.steps[0].last_attempt.accounts.some(account => account.uid === 'u1'), false);
  assert.equal(maintenance.steps[0].prev_execution.accounts.length, 0);
  assert.match(source, /function mapMaintenanceAccountDetails\([\s\S]*?filterDeletedAccountResults\(rawAccounts\)/);
});

test('successful deleteAccount immediately purges tasks before refreshing maintenance', async () => {
  const state = {
    accounts: [{uid: 'u1', name: 'Primary'}, {uid: 'u2', name: 'Other'}],
    accountPage: 0,
    currentChapter: 'tasks',
    tasks: {steps: [taskStepFixture()]},
    deletedUIDs: new Set(),
    revisions: {accounts: {}},
  };
  const maintenanceCalls = [];
  const deletionSource = sliceBetween('        window.deleteAccountItem = async function(uid) {', "        document.getElementById('btn-about')");
  let removeCalls = 0;
  const context = vm.createContext({
    WBState: state,
    window: {confirm: () => true},
    Set, Object, Array, String, Boolean, Math, Number, Promise, encodeURIComponent,
    IS_PROD_ENV: true,
    feedbackTarget: null,
    revisionConflictEpoch: 0,
    csrfToken: '',
    soundscape: {triggerTileNote() {}},
    beginActionFeedback: () => { const finish = () => {}; finish.locked = false; return finish; },
    notifyEditorialStatus() {},
    updateEditorialKeyFigures() {},
    renderEditorialStage() {},
    clearAccountNodeOrderCache() {},
    syncEgressData() {},
    syncMaintenanceData(payload) { maintenanceCalls.push(payload); },
    safeApiFetch: async url => {
      if (String(url).endsWith('/remove')) {
        removeCalls++;
        return {ok: true};
      }
      if (String(url).includes('/maintenance/status')) {
        return {running: false, steps: [{name: 'checkin', accounts: [{uid: 'u1'}, {uid: 'u2'}]}]};
      }
      return {nodes: []};
    },
  });
  vm.runInContext(`${helperSource}\n${deletionSource}; window.deleteAccountItem`, context);
  await context.window.deleteAccountItem('u1');

  assert.equal(removeCalls, 1);
  assert.equal(maintenanceCalls.length, 1, 'delete must refresh maintenance status');
  assert.deepEqual(Array.from(state.accounts, account => account.uid), ['u2']);
  assert.ok(state.deletedUIDs.has('u1'));
  const step = state.tasks.steps[0];
  assert.equal(step.doneAccounts.some(item => item.uid === 'u1'), false);
  assert.equal(step.preFailures.some(item => item.uid === 'u1'), false);
  assert.equal(step.preSkips.some(item => item.uid === 'u1'), false);
  assert.equal(step.prevExecution.doneAccounts.some(item => item.uid === 'u1'), false);
});

test('overview and maintenance responses started before deletion cannot resurrect a UID', async () => {
  for (const path of ['/panel/api/overview', '/panel/api/maintenance/status']) {
    let resolveFetch;
    const context = vm.createContext({
      WBState: {deletedUIDs: new Set()},
      window: {csrfToken: '', WBState: null},
      localStorage: {getItem: () => null},
      IS_PROD_ENV: true,
      csrfToken: '',
      AbortController,
      setTimeout,
      clearTimeout,
      requestPath: url => String(url || '').split('?')[0],
      attachExpectedRevision: (_url, options) => options,
      handleRevisionConflictPayload: () => false,
      rememberRevisionFromResponse() {},
      fetch: () => new Promise(resolve => { resolveFetch = resolve; }),
      Set, Object, Array, String, Boolean, Math, Number,
    });
    const safeSource = sliceBetween('        async function safeApiFetch(url, options = {}, timeoutMs = 3000, acceptErrorJSON = false) {', '        function resolveAccountDisplayName');
    vm.runInContext(`${helperSource}\n${safeSource}; safeApiFetch`, context);
    const pending = context.safeApiFetch(path, {}, 5000);
    vm.runInContext('accountDeletionEpoch++', context);
    resolveFetch({
      ok: true,
      json: async () => path.endsWith('/overview')
        ? {accounts: [{uid: 'u1'}, {uid: 'u2'}]}
        : {steps: [{accounts: [{uid: 'u1'}, {uid: 'u2'}]}]},
    });
    assert.equal(await pending, null, `${path} stale response must be dropped`);
  }
});
