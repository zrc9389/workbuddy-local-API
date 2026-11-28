import assert from 'node:assert/strict';
import test from 'node:test';
import {readFileSync} from 'node:fs';
import {setupDOM} from './frontend_helpers_test.mjs';
import {handleDataAction} from './assets/editorial-events.js';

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
globalThis.innerWidth = 1440;
globalThis.innerHeight = 900;
globalThis.requestAnimationFrame = () => 1;
globalThis.fetch = async () => ({status: 200, ok: true, json: async () => ({})});

const {bootGeometricRuntime} = await import('./assets/geometric.js');
bootGeometricRuntime();

const BUCKET_MS = 4 * 60 * 60 * 1000;
const PLOT_LEFT = 26;
const PLOT_RIGHT = 520;
const PLOT_TOP = 8;
const PLOT_BOTTOM = 108;

function beijingFloorHourMs(ms = Date.now()) {
  const d = new Date(ms + 8 * 3600000);
  return Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), d.getUTCHours(), 0, 0, 0) - 8 * 3600000;
}

function seedErrorLogs(rawCounts) {
  const now = Date.now();
  const windowEndMs = beijingFloorHourMs(now) + 3600000;
  const logs = [];
  rawCounts.forEach((count, index) => {
    const bucketEnd = windowEndMs - (6 - index) * BUCKET_MS;
    for (let n = 0; n < count; n++) {
      const ratio = (n + 0.5) / count;
      logs.push({timestamp: bucketEnd - BUCKET_MS + ratio * BUCKET_MS});
    }
  });
  globalThis.WBState.logs = logs;
}

function seedStatusLogs(okCounts, warnCounts, errCounts) {
  const now = Date.now();
  const windowEndMs = beijingFloorHourMs(now) + 3600000;
  const logs = [];
  const pushBucket = (count, index, status) => {
    const bucketEnd = windowEndMs - (6 - index) * BUCKET_MS;
    const timestamp = bucketEnd - BUCKET_MS / 2;
    for (let n = 0; n < count; n++) {
      logs.push({
        timestamp,
        logStatus: status,
        code: status === 'error' ? 500 : 200,
        kind: status === 'error' ? 'http_error' : (status === 'warn' ? 'ops_event' : 'task_round')
      });
    }
  };
  okCounts.forEach((count, index) => pushBucket(count, index, 'ok'));
  warnCounts.forEach((count, index) => pushBucket(count, index, 'warn'));
  errCounts.forEach((count, index) => pushBucket(count, index, 'error'));
  globalThis.WBState.logs = logs;
}

function renderErrorModel(rawCounts = [0, 0, 12, 25, 3, 1, 0], hoverIndex = 2) {
  seedErrorLogs(rawCounts);
  globalThis.WBState.currentChapter = 'logs';
  globalThis.WBState.logView = 'MODEL';
  globalThis.WBState.selectedLogId = null;
  globalThis.WBState.logModelHoverIdx = hoverIndex;
  window.renderEditorialStage(false);
  return dom.$('editorial-stage-body').innerHTML;
}

function renderStatusModel(okCounts, warnCounts, errCounts, mode, hoverIndex = 0) {
  seedStatusLogs(okCounts, warnCounts, errCounts);
  globalThis.WBState.currentChapter = 'logs';
  globalThis.WBState.logView = 'MODEL';
  globalThis.WBState.logModelMode = mode;
  globalThis.WBState.logModelHighlight = null;
  globalThis.WBState.selectedLogId = null;
  globalThis.WBState.logModelHoverIdx = hoverIndex;
  globalThis.localStorage.setItem('wb_log_model_mode', mode);
  window.renderEditorialStage(false);
  return dom.$('editorial-stage-body').innerHTML;
}

function readNumber(value) {
  const parsed = Number(value);
  assert.ok(Number.isFinite(parsed), `expected finite SVG number, got ${value}`);
  return parsed;
}

function assertCurveInsidePlot(markup) {
  const curve = markup.match(/id="err-model-lambda-curve"[^>]*points="([^"]+)"/);
  assert.ok(curve, 'error model lambda curve must be rendered');
  for (const point of curve[1].trim().split(/\s+/)) {
    const [x, y] = point.split(',').map(readNumber);
    assert.ok(x >= PLOT_LEFT && x <= PLOT_RIGHT, `curve x ${x} escaped plot width`);
    assert.ok(y >= PLOT_TOP && y <= PLOT_BOTTOM, `curve y ${y} escaped plot height`);
  }
}

test('error model uses dynamic Y axis (default 0/5/10, ceil on peak > 10), moving warn line 5, matching formula, white vertical bars, and aligned cursor', () => {
  const defaultMarkup = renderErrorModel([0, 1, 2, 4, 8, 3, 1], 4);
  assert.deepEqual(
    [...defaultMarkup.matchAll(/data-axis-value="([^"]+)"/g)].map(m => Number(m[1])),
    [0, 5, 10]
  );
  const warnDefault = defaultMarkup.match(/id="err-model-warn-line" x1="26" y1="([^"]+)"/);
  assert.ok(warnDefault && warnDefault[1] === '58.0');
  assertCurveInsidePlot(defaultMarkup);

  const elevenMarkup = renderErrorModel([0, 2, 11, 4, 1, 0, 0], 2);
  assert.deepEqual(
    [...elevenMarkup.matchAll(/data-axis-value="([^"]+)"/g)].map(m => Number(m[1])),
    [0, 6, 11]
  );
  const warnEleven = elevenMarkup.match(/id="err-model-warn-line" x1="26" y1="([^"]+)"/);
  assert.ok(warnEleven && warnEleven[1] === (108 - (5 / 11) * 100).toFixed(1));

  const markup = renderErrorModel([0, 0, 12, 25, 3, 1, 0], 2);
  assert.deepEqual(globalThis.WBState.errorModelSeries.rawCounts, [0, 0, 12, 25, 3, 1, 0]);
  assert.match(markup, /id="err-model-y-axis"/);
  assert.match(markup, /preserveAspectRatio="none"/);
  assert.deepEqual(
    [...markup.matchAll(/data-axis-value="([^"]+)"/g)].map(m => Number(m[1])),
    [0, 13, 25]
  );
  assert.match(markup, /id="err-model-warn-line"/);
  assert.match(markup, /Ymax=max\(10,&lceil;Nmax&rceil;\)/);

  assert.doesNotMatch(markup, /err-model-warn-label/);
  assert.doesNotMatch(markup, /告警阈值/);
  assert.doesNotMatch(markup, /&mu;\+&Sigma;/);

  const barPattern = /<line class="err-model-impulse-bar" data-count="(\d+)" x1="([^"]+)" y1="([^"]+)" x2="([^"]+)" y2="([^"]+)" stroke="([^"]+)"/g;
  const bars = [...markup.matchAll(barPattern)].map(match => ({
    count: Number(match[1]),
    x1: readNumber(match[2]),
    y1: readNumber(match[3]),
    x2: readNumber(match[4]),
    y2: readNumber(match[5]),
    stroke: match[6]
  }));
  assert.equal(bars.length, 4);
  for (const bar of bars) {
    assert.ok(bar.x1 >= PLOT_LEFT && bar.x1 <= PLOT_RIGHT, `bar x ${bar.x1} escaped plot width`);
    assert.equal(bar.y1, PLOT_BOTTOM);
    const expectedY2 = Number((PLOT_BOTTOM - (bar.count / 25) * 100).toFixed(1));
    assert.equal(bar.y2, expectedY2, 'white bar top must match curve/axis count scale flush');
    assert.equal(bar.stroke, 'rgba(255,255,255,0.34)', 'bars must be white/translucent, never red');
  }

  const plot = markup.match(/viewBox="0 0 520 126" preserveAspectRatio="none" data-plot-left="(\d+)" data-plot-right="(\d+)" data-plot-top="(\d+)" data-plot-bottom="(\d+)"/);
  assert.ok(plot, 'error model SVG must expose its plot bounds');
  assert.deepEqual(plot.slice(1).map(Number), [PLOT_LEFT, PLOT_RIGHT, PLOT_TOP, PLOT_BOTTOM]);

  const cursor = markup.match(/id="err-model-cursor-line" x1="([^"]+)" y1="([^"]+)" x2="([^"]+)" y2="([^"]+)"/);
  assert.ok(cursor, 'initial cursor must be rendered');
  const expectedX2 = (PLOT_LEFT + (2 / 6) * (PLOT_RIGHT - PLOT_LEFT)).toFixed(1);
  assert.equal(cursor[1], expectedX2);
  assert.equal(cursor[3], expectedX2);
  assert.equal(cursor[2], String(PLOT_TOP));
  assert.equal(cursor[4], String(PLOT_BOTTOM));

  assert.equal((markup.match(/data-hover-model="ErrorModel"/g) || []).length, 7);
  assert.doesNotMatch(markup, /警戒/);
  assert.match(markup, /id="err-model-readout"[^>]*>时段 <strong[^>]*>[^<]+<\/strong> &mdash; 观测日志 <strong[^>]*>12<\/strong> 条<\/span>/);
  assertCurveInsidePlot(markup);
});

test('hoverErrorModelPoint keeps cursor aligned inside plot bounds', () => {
  renderErrorModel([0, 0, 12, 25, 3, 1, 0], 0);

  window.hoverErrorModelPoint(6);
  assert.equal(dom.$('err-model-cursor-line').getAttribute('x1'), '520.0');
  assert.equal(dom.$('err-model-cursor-line').getAttribute('x2'), '520.0');
  assert.match(dom.$('err-model-readout').innerHTML, /观测日志 <strong[^>]*>0<\/strong> 条/);

  window.hoverErrorModelPoint(3);
  assert.equal(dom.$('err-model-cursor-line').getAttribute('x1'), '273.0');
  assert.equal(dom.$('err-model-cursor-line').getAttribute('x2'), '273.0');
  assert.match(dom.$('err-model-readout').innerHTML, /观测日志 <strong[^>]*>25<\/strong> 条/);

  globalThis.WBState.errorModelSeries = {
    labels: ['00:00', '04:00', '08:00', '12:00', '16:00', '20:00', '24:00'],
    lambdaVals: [0, 1, 7, 2, 1, 0, 0],
    rawCounts: [0, 1, 7, 2, 1, 0, 0],
    warnLine: 5
  };
  globalThis.WBState.logModelHoverIdx = -1;
  window.hoverErrorModelPoint(2);
  const expectedX2 = (PLOT_LEFT + (2 / 6) * (PLOT_RIGHT - PLOT_LEFT)).toFixed(1);
  assert.equal(dom.$('err-model-cursor-line').getAttribute('x1'), expectedX2);
  assert.equal(dom.$('err-model-cursor-line').getAttribute('x2'), expectedX2);
  assert.match(dom.$('err-model-readout').innerHTML, /08:00/);
  assert.match(dom.$('err-model-readout').innerHTML, /观测日志 <strong[^>]*>7<\/strong> 条$/);
  assert.doesNotMatch(dom.$('err-model-readout').innerHTML, /警戒/);
});

test('COMBINED aggregates all logs while SEPARATE keeps independent series and total-log Y scaling', () => {
  const okCounts = [0, 2, 3, 4, 15, 2, 1];
  const warnCounts = [0, 1, 0, 2, 3, 0, 1];
  const errCounts = [0, 0, 2, 0, 4, 1, 0];
  const totalCounts = [0, 3, 5, 6, 22, 3, 2];

  const combinedMarkup = renderStatusModel(okCounts, warnCounts, errCounts, 'COMBINED', 4);
  assert.deepEqual(globalThis.WBState.errorModelSeries.rawCounts, totalCounts);
  assert.deepEqual(
    [...combinedMarkup.matchAll(/data-axis-value="([^"]+)"/g)].map(match => Number(match[1])),
    [0, 11, 22]
  );
  assert.match(combinedMarkup, /Ymax=max\(10,&lceil;Nmax&rceil;\)/);
  assert.match(combinedMarkup, /id="err-model-readout"[^>]*>时段 <strong[^>]*>[^<]+<\/strong> &mdash; 观测日志 <strong[^>]*>22<\/strong> 条<\/span>/);
  assert.match(combinedMarkup, /class="err-model-impulse-bar" data-count="22"/);
  const combinedWarnLine = combinedMarkup.match(/id="err-model-warn-line" x1="26" y1="([^"]+)"/);
  assert.ok(combinedWarnLine, 'COMBINED mode must retain the warn line');
  assert.equal(combinedWarnLine[1], (PLOT_BOTTOM - (5 / 22) * 100).toFixed(1));

  const separateMarkup = renderStatusModel(okCounts, warnCounts, errCounts, 'SEPARATE', 4);
  assert.deepEqual(globalThis.WBState.errorModelSeries.okCounts, okCounts);
  assert.deepEqual(globalThis.WBState.errorModelSeries.warnCounts, warnCounts);
  assert.deepEqual(globalThis.WBState.errorModelSeries.errCounts, errCounts);
  assert.deepEqual(globalThis.WBState.errorModelSeries.rawCounts, totalCounts);
  assert.deepEqual(
    [...separateMarkup.matchAll(/data-axis-value="([^"]+)"/g)].map(match => Number(match[1])),
    [0, 11, 22]
  );
  assert.match(separateMarkup, /id="err-model-ok-line"/);
  assert.match(separateMarkup, /id="err-model-warn-line-state"/);
  assert.match(separateMarkup, /id="err-model-error-line"/);
  assert.doesNotMatch(separateMarkup, /id="err-model-warn-line"/);

  renderStatusModel([0, 0, 0, 0, 0, 1, 0], [0, 0, 0, 0, 0, 0, 1], [0, 0, 0, 0, 0, 0, 0], 'COMBINED', 6);
  assert.ok(
    globalThis.WBState.errorModelSeries.lambdaVals.some(value => value > 0),
    'COMBINED lambda events must include ok and warn logs, not only errors'
  );
});

test('SEPARATE log model renders static ok/warn/error curves with click spotlight and bucketed readout', () => {
  const okCounts = [0, 2, 3, 4, 5, 2, 1];
  const warnCounts = [0, 1, 0, 2, 1, 0, 1];
  const errCounts = [0, 0, 2, 0, 1, 0, 0];
  seedStatusLogs(okCounts, warnCounts, errCounts);
  globalThis.WBState.currentChapter = 'logs';
  globalThis.WBState.logView = 'MODEL';
  globalThis.WBState.logModelMode = 'SEPARATE';
  globalThis.WBState.logModelHighlight = null;
  globalThis.WBState.logModelHoverIdx = 3;
  globalThis.localStorage.setItem('wb_log_view', 'MODEL');
  globalThis.localStorage.setItem('wb_log_model_mode', 'SEPARATE');
  window.renderEditorialStage(false);

  const markup = dom.$('editorial-stage-body').innerHTML;
  assert.deepEqual(globalThis.WBState.errorModelSeries.okCounts, okCounts);
  assert.deepEqual(globalThis.WBState.errorModelSeries.warnCounts, warnCounts);
  assert.deepEqual(globalThis.WBState.errorModelSeries.errCounts, errCounts);
  assert.deepEqual(globalThis.WBState.errorModelSeries.rawCounts, [0, 3, 5, 6, 7, 2, 2]);
  assert.match(markup, /data-err-model-svg="1"/);
  assert.match(markup, /id="err-model-ok-line"[^>]*stroke="#98dfc2"[^>]*stroke-dasharray="none"/);
  assert.match(markup, /id="err-model-warn-line-state"[^>]*stroke="#f0c987"[^>]*stroke-dasharray="4 3"/);
  assert.match(markup, /id="err-model-error-line"[^>]*stroke="#ff5c74"[^>]*stroke-dasharray="1\.5 3"/);
  assert.match(markup, /id="err-model-y-axis"/);
  assert.match(markup, /data-plot-bottom="108"/);
  assert.doesNotMatch(markup, /id="err-model-warn-line"/);
  assert.doesNotMatch(markup, /err-model-impulse-bar/);
  assert.doesNotMatch(markup, /id="err-model-cursor-line"/);
  assert.match(markup, /id="err-model-separate-cursor-line" x1="[^"]+" y1="8" x2="[^"]+" y2="108" stroke="rgba\(255,255,255,0\.30\)" stroke-width="1" stroke-dasharray="2 3" vector-effect="non-scaling-stroke" pointer-events="none"/);
  assert.equal((markup.match(/transition:opacity 450ms cubic-bezier\(0\.22, 1, 0\.36, 1\), stroke-width 450ms cubic-bezier\(0\.22, 1, 0\.36, 1\), filter 450ms ease;/g) || []).length, 3);
  assert.match(markup, /data-log-readout-series="ok"[\s\S]*?transition:color 350ms ease/);
  assert.doesNotMatch(markup, /stroke-dashoffset|<animate|animateMotion|clip-path="url\(#err-clip/);
  assert.match(markup, /Ns\(t\) = &Sigma; 1\[status=s\] &middot; Ymax=max\(10,&lceil;Nmax&rceil;\)/);
  assert.match(markup, /data-log-readout-series="ok"[^>]*>[\s\S]*?正常[\s\S]*?<strong[^>]*>4<\/strong>/);
  assert.match(markup, /data-log-readout-series="warn"[^>]*>[\s\S]*?警告[\s\S]*?<strong[^>]*>2<\/strong>/);
  assert.match(markup, /data-log-readout-series="error"[^>]*>[\s\S]*?报错[\s\S]*?<strong[^>]*>0<\/strong>/);
  assert.equal((markup.match(/data-hover-model="ErrorModel"/g) || []).length, 7);

  const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8');
  assert.match(source, /visible\.style\.opacity = dimmed \? '0\.16' : '1'/);
  assert.match(source, /visible\.style\.strokeWidth = isFocused \? '2\.1' : '1\.15'/);
  assert.match(source, /visible\.style\.filter = isFocused/);
  assert.doesNotMatch(source.slice(source.indexOf('function applyLogModelSeriesStyles'), source.indexOf('window.toggleLogModelSeries')), /appendChild/);
  assert.equal(globalThis.WBState.logModelHoveredSeries, undefined);
  assert.equal(typeof window.hoverLogModelSeries, 'undefined');

  const hoverSeriesEl = {
    dataset: {logSeries: 'error'},
    closest(selector) { return selector === '[data-log-series]' ? this : null; },
    contains() { return true; }
  };
  for (const handler of dom.events.get('mouseover') || []) handler({target: hoverSeriesEl, relatedTarget: null});
  for (const handler of dom.events.get('mouseout') || []) handler({target: hoverSeriesEl, relatedTarget: null});
  assert.equal(globalThis.WBState.logModelHighlight, null, 'hover must not highlight a log series');

  const lineOk = {style: {}};
  const lineWarn = {style: {}};
  const lineError = {style: {}};
  const makeGroup = (key, line) => ({getAttribute: name => name === 'data-log-series-group' ? key : null, querySelector: sel => sel === '[data-log-series-line]' ? line : null});
  const fakeSvg = {querySelectorAll: () => [makeGroup('ok', lineOk), makeGroup('warn', lineWarn), makeGroup('error', lineError)]};
  const originalDocumentQuerySelector = globalThis.document.querySelector;
  globalThis.document.querySelector = selector => selector === 'svg[data-err-model-svg="1"]' ? fakeSvg : originalDocumentQuerySelector.call(globalThis.document, selector);

  handleDataAction({dataset: {action: 'toggle-log-series', series: 'warn'}}, {});
  assert.equal(globalThis.WBState.logModelHighlight, 'warn');
  assert.equal(lineWarn.style.opacity, '1');
  assert.equal(lineWarn.style.strokeWidth, '2.1');
  assert.match(lineWarn.style.filter, /drop-shadow\(0 0 3px #f0c987\)/);
  assert.equal(lineOk.style.opacity, '0.16');
  assert.equal(lineOk.style.strokeWidth, '1.15');
  let readout = dom.$('err-model-readout').innerHTML;
  assert.match(readout, /data-log-readout-series="warn"[^>]*>[\s\S]*?<strong[^>]*color:#f0c987[^>]*>2<\/strong>/);
  assert.match(readout, /data-log-readout-series="ok"[^>]*>[\s\S]*?<strong[^>]*color:#ffffff[^>]*>4<\/strong>/);

  window.hoverErrorModelPoint(1);
  readout = dom.$('err-model-readout').innerHTML;
  assert.match(readout, /正常[\s\S]*?警告[\s\S]*?报错/);
  assert.match(readout, /data-log-readout-series="warn"[^>]*>[\s\S]*?<strong[^>]*color:#f0c987[^>]*>1<\/strong>/);

  handleDataAction({dataset: {action: 'toggle-log-series', series: 'warn'}}, {});
  assert.equal(globalThis.WBState.logModelHighlight, null);
  assert.equal(lineWarn.style.opacity, '1');
  assert.equal(lineOk.style.opacity, '1');
  handleDataAction({dataset: {action: 'toggle-log-series', series: 'warn'}}, {});
  handleDataAction({dataset: {action: 'toggle-log-series', series: 'error'}}, {});
  assert.equal(globalThis.WBState.logModelHighlight, 'error', 'clicking another line switches highlight directly');
  assert.equal(lineWarn.style.opacity, '0.16');
  assert.equal(lineError.style.strokeWidth, '2.1');
  handleDataAction({dataset: {action: 'toggle-log-series', series: 'warn'}}, {});
  handleDataAction({dataset: {action: 'toggle-log-series', series: 'error'}}, {});
  assert.equal(globalThis.WBState.logModelHighlight, 'error');
  handleDataAction({dataset: {action: 'clear-log-series-highlight'}}, {});
  assert.equal(globalThis.WBState.logModelHighlight, null);
  assert.equal(lineWarn.style.opacity, '1');
  assert.equal(lineError.style.opacity, '1');
  globalThis.document.querySelector = originalDocumentQuerySelector;

  window.hoverErrorModelPoint(2);
  const expectedSeparateX = (PLOT_LEFT + (2 / 6) * (PLOT_RIGHT - PLOT_LEFT)).toFixed(1);
  assert.equal(dom.$('err-model-separate-cursor-line').getAttribute('x1'), expectedSeparateX);
  assert.equal(dom.$('err-model-separate-cursor-line').getAttribute('x2'), expectedSeparateX);
  window.hoverErrorModelPoint(4);
  const expectedSeparateX2 = (PLOT_LEFT + (4 / 6) * (PLOT_RIGHT - PLOT_LEFT)).toFixed(1);
  assert.equal(dom.$('err-model-separate-cursor-line').getAttribute('x1'), expectedSeparateX2);
  assert.equal(dom.$('err-model-separate-cursor-line').getAttribute('x2'), expectedSeparateX2);

  window.syncDynamicBottomButtons();
  assert.equal(dom.$('btn-page-chord').getAttribute('data-scramble'), 'LOG ARCHIVE');
  assert.equal(dom.$('btn-page-ripple').getAttribute('data-scramble'), 'COMBINED');

  globalThis.WBState.logModelMode = 'COMBINED';
  globalThis.localStorage.setItem('wb_log_model_mode', 'COMBINED');
  window.syncDynamicBottomButtons();
  assert.equal(dom.$('btn-page-ripple').getAttribute('data-scramble'), 'SEPARATE');
  return dom.$('btn-page-ripple').fire('click').then(() => {
    assert.equal(globalThis.WBState.logModelMode, 'SEPARATE');
    assert.equal(globalThis.localStorage.getItem('wb_log_model_mode'), 'SEPARATE');
    globalThis.WBState.logView = 'MODEL';
    window.switchChapterInPlace('overview');
    window.switchChapterInPlace('logs');
    assert.equal(globalThis.WBState.logView, 'MODEL', 're-entering logs must preserve the persisted model/list view');
  });
});
