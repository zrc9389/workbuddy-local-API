import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';

const js = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const page = readFileSync(new URL('./index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');

test('daily task order is 05 growth then 06 blackcat', () => {
  assert.match(js, /const DAILY_TASK_STEPS = \['checkin', 'activity', 'travel', 'growth', 'blackcat'\]/);
  const growth = js.indexOf("{ code: '05', key: 'growth'");
  const blackcat = js.indexOf("{ code: '06', key: 'blackcat'");
  assert.ok(growth >= 0 && blackcat > growth, 'static task fixture must place 05 growth before 06 blackcat');
});

test('task list scrolls six rows vertically without clipping or horizontal scrollbars', () => {
  assert.match(js, /data-task-list="1" class="task-list-scroll space-y-1\.5"/);
  assert.match(js, /max-height:224px;overflow-x:hidden;overflow-y:auto;padding-right:0;overscroll-behavior:contain/);
  assert.match(js, /class="editorial-row py-2\.5 grid items-center gap-x-3/);
  assert.match(page, /#editorial-stage-body \.task-list-scroll \{[\s\S]*max-height: 224px;[\s\S]*overflow-x: hidden !important;[\s\S]*overflow-y: auto;/);
  assert.doesNotMatch(page, /#editorial-stage-body \.task-list-scroll::-webkit-scrollbar\s*\{[^}]*display:\s*block/);
});
