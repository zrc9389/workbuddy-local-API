import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';

const html = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');

function slice(startMarker, endMarker) {
  const start = html.indexOf(startMarker);
  assert.notEqual(start, -1, 'missing source: ' + startMarker);
  const end = html.indexOf(endMarker, start + startMarker.length);
  assert.ok(end > start, 'missing source boundary: ' + endMarker);
  return html.slice(start, end);
}

const sources = [
  slice('        function taskEligibleAccountCount() {', '        function buildTaskViewModel('),
  slice('        function buildTaskViewModel(step, index) {', '        function syncMaintenanceData('),
  slice('        function isTaskStepEmptyTrack(step) {', '        function getTaskStepExpiredCount('),
  slice('        function getTaskStepExpiredCount(step) {', '        function computeTaskTrackMetrics('),
  slice('        function computeTaskTrackMetrics(step) {', '        // 任务页进度条'),
  slice('        function resolveTaskStatePresentation(st, idx) {', '        function buildTaskRowRatioHtml('),
].join('\n');

function harness(accounts) {
  const state = {accounts, tasks: {pausedAll: false, scheduleEnabled: true}};
  const mapDetails = list => {
    const failures = [];
    let disabledSkippedCount = 0;
    const doneAccounts = [];
    const skips = [];
    for (const item of list || []) {
      if (item.state === 'failed') failures.push(item);
      if (item.state === 'done') doneAccounts.push(item);
      if (item.state === 'skipped') skips.push(item);
      if (item.disabled_skipped || item.skip_reason === 'disabled') disabledSkippedCount++;
    }
    return {failures, disabledSkippedCount, doneAccounts, skips};
  };
  const context = vm.createContext({
    Math, Number, String, Array, Object, JSON,
    WBState: state,
    mapMaintenanceAccountDetails: mapDetails,
    formatTaskDuration: () => '1s',
    maintenanceCreditsDelta: item => Number(item?.credits_delta || 0),
  });
  vm.runInContext(sources + '\n;({buildTaskViewModel, computeTaskTrackMetrics, resolveTaskStatePresentation, taskEligibleAccountCount})', context);
  return context;
}

function approx(actual, expected, label) {
  assert.ok(Math.abs(actual - expected) < 0.01, label + ': got ' + actual + ', want ' + expected);
}

test('partial auto execution 1/3 keeps total 3 and a 67% gray remaining bar', () => {
  const h = harness([{uid: 'a'}, {uid: 'b'}, {uid: 'c'}]);
  const step = h.buildTaskViewModel({
    name: 'activity', state: 'done', display_state: 'pending_run', total: 3, completed: 1, skipped: 0, failed: 0,
    accounts: [{uid: 'a', state: 'done'}],
  }, 0);
  assert.equal(step.totalCount, 3);
  assert.equal(step.processedCount, 1);
  assert.ok(step.progress < 100);
  const metrics = h.computeTaskTrackMetrics(step);
  approx(metrics.grayTargetPct, 200 / 3, 'remaining gray');
  approx(metrics.currentWhitePct, 100 / 3, 'completed white');
  assert.equal(h.resolveTaskStatePresentation(step, 0).stateLabel, '待完成');
});

test('mid-day add turns 2/2 into 2/3 and keeps one third gray', () => {
  const h = harness([{uid: 'a'}, {uid: 'b'}, {uid: 'c'}]);
  const step = h.buildTaskViewModel({
    name: 'checkin', state: 'done', display_state: 'pending_run', total: 3, completed: 2, skipped: 0, failed: 0,
    accounts: [{uid: 'a', state: 'done'}, {uid: 'b', state: 'done'}],
  }, 0);
  assert.equal(step.totalCount, 3);
  assert.equal(step.processedCount, 2);
  approx(step.progress, 200 / 3, 'progress');
  approx(h.computeTaskTrackMetrics(step).grayTargetPct, 100 / 3, 'remaining gray');
  assert.equal(h.resolveTaskStatePresentation(step, 0).stateLabel, '待完成');
});

test('finished step never leaves a 1% gray sliver', () => {
  const h = harness([{uid: 'a'}, {uid: 'b'}, {uid: 'c'}]);
  const step = h.buildTaskViewModel({
    name: 'travel', state: 'done', display_state: 'done', total: 3, completed: 3, skipped: 0, failed: 0,
    accounts: [{uid: 'a', state: 'done'}, {uid: 'b', state: 'done'}, {uid: 'c', state: 'done'}],
  }, 0);
  const metrics = h.computeTaskTrackMetrics(step);
  assert.equal(metrics.grayTargetPct, 0);
  approx(metrics.currentWhitePct, 100, 'completed white');
  assert.equal(h.resolveTaskStatePresentation(step, 0).stateLabel, '正常');
});

test('pending partial progress stays proportional and excludes system-disabled accounts', () => {
  const h = harness([
    {uid: 'a'},
    {uid: 'b'},
    {uid: 'manual', state: 'DISABLED', manualOn: false},
    {uid: 'system', state: 'DISABLED', manualOn: true},
  ]);
  assert.equal(h.taskEligibleAccountCount(), 3);
  const step = h.buildTaskViewModel({
    name: 'growth', state: 'pending', display_state: 'pending_run', total: 3, completed: 1, skipped: 0, failed: 0,
    accounts: [{uid: 'a', state: 'done'}],
  }, 5);
  assert.equal(step.name, '成长任务');
  assert.equal(step.totalCount, 3);
  assert.equal(step.processedCount, 1);
  approx(step.progress, 100 / 3, 'pending partial progress');
});
