import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';

const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');

function slice(startMarker, endMarker) {
  const start = source.indexOf(startMarker);
  assert.notEqual(start, -1, 'missing source: ' + startMarker);
  const end = source.indexOf(endMarker, start + startMarker.length);
  assert.ok(end > start, 'missing source boundary: ' + endMarker);
  return source.slice(start, end);
}

const runtime = [
  slice('        function taskEligibleAccountCount() {', '        function buildTaskViewModel('),
  slice('        function buildTaskViewModel(step, index) {', '        function syncMaintenanceData('),
  slice('        function isTaskStepEmptyTrack(step) {', '        function getTaskStepExpiredCount('),
  slice('        function getTaskStepExpiredCount(step) {', '        function computeTaskTrackMetrics('),
  slice('        function computeTaskTrackMetrics(step) {', '        // 任务页进度条'),
  slice('        function resolveTaskStatePresentation(st, idx) {', '        function buildTaskRowRatioHtml('),
  slice('        function getTaskRowAttemptCounts(st, fallbackFailCnt) {', '        function buildTaskRowSkipFailHtml('),
  slice('        function buildTaskRowSkipFailHtml(st, isEmpty, failCnt) {', '        function updateTaskRowElementInPlace('),
].join('\n');

function harness(accounts) {
  const state = {accounts, tasks: {pausedAll: false, scheduleEnabled: true}};
  const context = vm.createContext({
    Math, Number, String, Array, Object, JSON, Set,
    WBState: state,
    mapMaintenanceAccountDetails: list => {
      const failures = [], doneAccounts = [], skips = [];
      let disabledSkippedCount = 0;
      for (const item of list || []) {
        if (item.state === 'failed') failures.push(item);
        if (item.state === 'done') doneAccounts.push(item);
        if (item.state === 'skipped') skips.push(item);
        if (item.disabled_skipped || item.skip_reason === 'disabled') disabledSkippedCount++;
      }
      return {failures, disabledSkippedCount, doneAccounts, skips};
    },
    formatTaskDuration: () => '1s',
    maintenanceCreditsDelta: item => Number(item?.credits_delta || 0),
  });
  vm.runInContext(runtime + '\n;({buildTaskViewModel, computeTaskTrackMetrics, resolveTaskStatePresentation, getTaskRowAttemptCounts, buildTaskRowSkipFailHtml})', context);
  return context;
}

function approx(actual, expected, label) {
  assert.ok(Math.abs(actual - expected) < 0.01, label + ': got ' + actual + ', want ' + expected);
}

test('disabled/isolated/banned accounts pre-render on a zero-progress track', () => {
  const h = harness([]);
  const step = h.buildTaskViewModel({
    name: 'activity', state: 'pending', display_state: 'waiting', total: 10, completed: 0, skipped: 0, failed: 0,
    isolated_accounts: 1, banned_accounts: 1, pool_total: 10,
    accounts: [],
    pre_accounts: [
      {uid: 'm1', state: 'skipped', skip_reason: 'disabled', disabled_skipped: true},
      {uid: 'm2', state: 'skipped', skip_reason: 'disabled', disabled_skipped: true},
    ],
  }, 1);
  const metrics = h.computeTaskTrackMetrics(step);
  approx(metrics.currentWhitePct, 0, 'white progress');
  approx(metrics.disabledPct, 20, 'disabled slate');
  approx(metrics.redPct, 20, 'isolated+banned red');
  approx(metrics.grayTargetPct, 60, 'remaining light gray');
  assert.equal(h.resolveTaskStatePresentation(step, 1).stateLabel, '待执行');
});

test('non-runnable failures do not turn a runnable pending step into 报错', () => {
  const accounts = [
    {uid: 'a'}, {uid: 'b'}, {uid: 'c'}, {uid: 'd'}, {uid: 'e'}, {uid: 'f'},
    {uid: 'iso', blocked: true, state: 'BLOCKED'},
    {uid: 'ban', blocked: true, banned: true, state: 'BANNED'},
    {uid: 'disabled', manualOn: false, disabled: true, state: 'DISABLED'},
  ];
  const h = harness(accounts);
  const step = h.buildTaskViewModel({
    name: 'checkin', state: 'pending', display_state: 'pending_run', total: 9, completed: 1, skipped: 1, failed: 0,
    isolated_accounts: 1, banned_accounts: 1, pool_total: 9,
    accounts: [
      {uid: 'a', state: 'done'},
      {uid: 'disabled', state: 'skipped', skip_reason: 'disabled', disabled_skipped: true},
    ],
  }, 1);
  const metrics = h.computeTaskTrackMetrics(step);
  approx(metrics.redPct, 200 / 9, 'pre-isolated + pre-banned red');
  approx(metrics.disabledPct, 100 / 9, 'disabled-skipped slate');
  const presentation = h.resolveTaskStatePresentation(step, 1);
  assert.equal(presentation.stateLabel, '待完成');
});

test('geometric.js defines the muted disabled segment and no-horizontal scroll contract', () => {
  assert.match(source, /class="task-seg-disabled absolute top-0 bottom-0"/);
  assert.match(source, /background-color:#5b6472/);
  assert.match(source, /task-list-scroll[^>]*max-height:224px;overflow-x:hidden;overflow-y:auto;padding-right:0;overscroll-behavior:contain/);
});

test('single isolated account stays count 1 (never 3) and marks completed steps 报错', () => {
  const accounts = [
    {uid: 'a1'}, {uid: 'a2'}, {uid: 'a3'}, {uid: 'a4'},
    {uid: 'iso', blocked: true, state: 'BLOCKED'},
  ];
  const h = harness(accounts);
  const finishedDone = h.buildTaskViewModel({
    name: 'checkin', state: 'done', display_state: 'error', total: 5, completed: 4, skipped: 0, failed: 0,
    isolated_accounts: 1, banned_accounts: 0, pool_total: 5,
    accounts: [
      {uid: 'a1', state: 'done'}, {uid: 'a2', state: 'done'},
      {uid: 'a3', state: 'done'}, {uid: 'a4', state: 'done'},
    ],
    pre_accounts: [{uid: 'iso', state: 'failed', failure_kind: 'isolated', message: '12153 session dead'}],
  }, 1);
  const presDone = h.resolveTaskStatePresentation(finishedDone, 1);
  assert.equal(presDone.failCnt, 1);
  assert.equal(presDone.stateLabel, '报错');
  const firstCounts = h.getTaskRowAttemptCounts(finishedDone, presDone.failCnt);
  assert.equal(firstCounts.failCnt, 1);
  const skipFailHtml = h.buildTaskRowSkipFailHtml(finishedDone, false, firstCounts.failCnt);
  assert.match(skipFailHtml, />1<\/span>$/);
  assert.doesNotMatch(skipFailHtml, />3<\/span>/);

  const tokenSkippedWithIso = h.buildTaskViewModel({
    name: 'token', state: 'no_permission', display_state: 'error', total: 5, completed: 0, skipped: 4, failed: 0,
    isolated_accounts: 1, banned_accounts: 0, pool_total: 5,
    accounts: [
      {uid: 'a1', state: 'skipped'}, {uid: 'a2', state: 'skipped'},
      {uid: 'a3', state: 'skipped'}, {uid: 'a4', state: 'skipped'},
    ],
  }, 0);
  const presToken = h.resolveTaskStatePresentation(tokenSkippedWithIso, 0);
  assert.equal(presToken.stateLabel, '报错');
});

test('pre-rendered disabled accounts never overlap or overflow the remaining segment', () => {
  const h = harness([]);
  const step = h.buildTaskViewModel({
    name: 'activity', state: 'partial', total: 3, completed: 2, skipped: 0, failed: 0,
    isolated_accounts: 0, banned_accounts: 0, pool_total: 3,
    accounts: [{uid: 'a', state: 'done'}, {uid: 'b', state: 'done'}],
    pre_accounts: [{uid: 'm', state: 'skipped', skip_reason: 'disabled', disabled_skipped: true}],
  }, 1);
  const metrics = h.computeTaskTrackMetrics(step);
  approx(metrics.doneTargetPct, 200 / 3, 'completed white');
  approx(metrics.disabledPct, 100 / 3, 'disabled slate');
  approx(metrics.grayTargetPct, 0, 'no double-counted gray remainder');
  const total = metrics.doneTargetPct + metrics.skipTargetPct + metrics.disabledTargetPct + metrics.redTargetPct + metrics.grayTargetPct;
  approx(total, 100, 'segments must stay exactly proportional');
});
