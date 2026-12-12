import test from 'node:test';
import assert from 'node:assert/strict';
import {setupDOM} from './frontend_helpers_test.mjs';

test('task detail always renders today above prev_execution and pinned logs lead', async () => {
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
  const {bootGeometricRuntime} = await import('./assets/geometric.js');
  bootGeometricRuntime();
  globalThis.WBState.currentChapter = 'tasks';
  globalThis.WBState.tasks.selectedStepCode = null;
  globalThis.WBState.tasks.scheduleEnabled = true;
  globalThis.WBState.tasks.pausedAll = false;

  globalThis.syncMaintenanceData({
    running: false,
    paused: false,
    last_manual_run_at: '2026-12-09T09:00:00+08:00',
    steps: [
      {name:'token', state:'no_permission', display_state:'no_permission', total:2, completed:1, skipped:0, failed:0,
        isolated_accounts:1, pool_total:2,
        accounts:[{uid:'tok-today', state:'done', message:'今日自动刷新'}],
        pre_accounts:[{uid:'tok-iso', state:'failed', failure_kind:'isolated', message:'12153 session dead'}],
        prev_execution:{state:'done', finished_at:'2026-12-08T09:00:00+08:00', duration_ms:1200, completed:1, skipped:0, failed:0, expired:0, total:1, credits_gained:0,
          accounts:[{uid:'tok-prev', state:'done', message:'上次手动刷新'}]}},
      {name:'checkin', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
      {name:'activity', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
      {name:'travel', state:'pending', display_state:'waiting', total:0, completed:0, skipped:0, failed:0, accounts:[]},
      {name:'blackcat', state:'dormant', display_state:'dormant', total:0, completed:0, skipped:0, failed:0, accounts:[],
        prev_execution:{state:'done', finished_at:'2026-12-08T23:10:00+08:00', duration_ms:3000, completed:1, skipped:0, failed:0, expired:0, total:1, credits_gained:6,
          accounts:[{uid:'night-prev', state:'done', message:'昨夜完成 3 次对话'}]}}
    ]
  });
  globalThis.renderEditorialStage(false);
  const listHtml = dom.$('editorial-stage-body').innerHTML;
  assert.match(listHtml, /data-step-code="01"[\s\S]*?data-empty-track="0"[\s\S]*?无手动执行权限/);
  assert.match(listHtml, /data-step-code="05"[\s\S]*?data-empty-track="1"[\s\S]*?休眠/);

  globalThis.WBState.tasks.selectedStepCode = '01';
  globalThis.renderEditorialStage(false);
  let html = dom.$('editorial-stage-body').innerHTML;
  assert.match(html, /class="step-detail-scroll"/);
  assert.match(html, /class="step-detail-group"/);
  assert.match(html, /今日执行/);
  assert.match(html, /上一次执行/);
  assert.match(html, /今日自动刷新/);
  assert.match(html, /刷新令牌已失效，需要重新授权/);
  assert.match(html, /令牌隔离/);
  assert.match(html, /上次手动刷新/);
  assert.ok(html.indexOf('今日执行') < html.indexOf('上一次执行'));

  globalThis.WBState.tasks.selectedStepCode = '02';
  globalThis.renderEditorialStage(false);
  const emptyPrevHtml = dom.$('editorial-stage-body').innerHTML;
  assert.equal((emptyPrevHtml.match(/暂无上一次执行记录/g) || []).length, 1);

  globalThis.WBState.tasks.selectedStepCode = '05';
  globalThis.renderEditorialStage(false);
  html = dom.$('editorial-stage-body').innerHTML;
  assert.match(html, /今日执行/);
  assert.match(html, /当前非夜间窗口（23:00-08:00），休眠中/);
  assert.match(html, /上一次执行/);
  assert.match(html, /昨夜完成 3 次对话/);

  globalThis.WBState.currentChapter = 'logs';
  globalThis.WBState.logView = 'LIST';
  globalThis.WBState.logFilterCode = 'ALL';
  globalThis.WBState.logPage = 0;
  globalThis.WBState.selectedLogId = null;
  globalThis.syncLogsData({entries: [
    {id:'normal-1', time:'2026-12-09T10:00:00+08:00', kind:'task_round', summary:'普通任务'},
    {id:'auto-daily-2026-12-09', time:'2026-12-09T09:00:00+08:00', kind:'task_round', summary:'每日自动执行', pinned:true}
  ]});
  assert.equal(globalThis.WBState.logs[0].id, 'auto-daily-2026-12-09');
  globalThis.renderEditorialStage(false);
  const logHtml = dom.$('editorial-stage-body').innerHTML;
  assert.match(logHtml, /置顶/);
  assert.ok(logHtml.indexOf('每日自动执行') < logHtml.indexOf('普通任务'));
});
