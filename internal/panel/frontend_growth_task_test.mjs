import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';
import {handleDataAction} from './assets/editorial-events.js';

const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');

test('growth is the fifth task template with a dedicated run action', () => {
  assert.match(source, /growth: '成长任务'/);
  assert.match(source, /const DAILY_TASK_STEPS = \['checkin', 'activity', 'travel', 'growth', 'blackcat'\]/);
  assert.match(source, /code: '05', key: 'growth',\s+name: '成长任务'/);
  assert.match(source, /data-action="run-task-step" data-step-key="\$\{escapeDisplayText\(step\.key\)\}"/);
  assert.match(source, /\[ 单步执行 \]/);
  assert.doesNotMatch(source, /执行成长任务/);
});

test('schedule truth prefers all_enabled and still exposes enabled for callers', () => {
  const start = source.indexOf('function syncTaskScheduleData(schedule)');
  const end = source.indexOf('function updateTaskScheduleVisual', start);
  assert.ok(start >= 0 && end > start);
  const fnSource = source.slice(start, end);
  const state = {tasks: {scheduleEnabled: false}};
  const context = vm.createContext({WBState: state});
  vm.runInContext(fnSource + '\n;syncTaskScheduleData', context);
  const schedule = {enabled: false, all_enabled: true};
  assert.equal(context.syncTaskScheduleData(schedule), true);
  assert.equal(state.tasks.scheduleEnabled, true);
  assert.equal(schedule.enabled, true);
});

test('growth detail run action invokes single-step maintenance for growth only', async () => {
  const calls = [];
  globalThis.startMaintenance = async steps => { calls.push(steps); };
  await handleDataAction({dataset: {action: 'run-task-step', stepKey: 'growth'}}, {});
  await handleDataAction({dataset: {action: 'run-task-step', stepKey: 'token'}}, {});
  assert.deepEqual(calls, [['growth']]);
  delete globalThis.startMaintenance;
});

