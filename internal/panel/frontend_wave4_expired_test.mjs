import test from 'node:test';
import assert from 'node:assert/strict';
import { setupDOM } from './frontend_helpers_test.mjs';

let dom;
const environmentKeys = [
    'window', 'document', 'CustomEvent', 'MutationObserver', 'addEventListener', 'localStorage', 'matchMedia',
    'location', 'history', 'confirm', 'open', 'setInterval', 'clearInterval', 'setTimeout',
    'innerWidth', 'innerHeight', 'requestAnimationFrame', 'cancelAnimationFrame', 'fetch', '__geometricBooted',
];
function installCanvasStubs() {
dom.Element.prototype.getContext = () => ({
    fillRect() {}, clearRect() {}, beginPath() {}, stroke() {}, fill() {}, moveTo() {}, lineTo() {},
    arc() {}, save() {}, restore() {}, setTransform() {}, resetTransform() {}, scale() {}, translate() {},
    drawImage() {}, measureText() { return { width: 10 }; }, fillText() {}, strokeText() {},
    createImageData() { return { data: [] }; }, getImageData() { return { data: [] }; }, putImageData() {},
    setLineDash() {}, strokeRect() {}
});
dom.Element.prototype.blur = () => {};
}

async function withWave4Environment(fn) {
    await new Promise(resolve => setImmediate(resolve));
    const previousGlobals = {};
    for (const key of environmentKeys) previousGlobals[key] = globalThis[key];
    dom = setupDOM();
    installCanvasStubs();
    globalThis.window = globalThis;
    globalThis.location = { protocol: 'http:', pathname: '/panel/', port: '7863', origin: 'http://127.0.0.1:7863' };
    const mod = await import('./assets/geometric.js');
    globalThis.innerWidth = 1200;
    globalThis.innerHeight = 800;
    globalThis.requestAnimationFrame = () => 1;
    globalThis.cancelAnimationFrame = () => {};
    globalThis.fetch = async () => ({ status: 200, ok: true, json: async () => ({}) });
    globalThis.__geometricBooted = false;
    mod.bootGeometricRuntime();
    try {
        await fn();
    } finally {
        for (const key of environmentKeys) {
            if (previousGlobals[key] === undefined) delete globalThis[key];
            else globalThis[key] = previousGlobals[key];
        }
    }
}

function isolatedTest(name, fn) {
    test(name, () => withWave4Environment(fn));
}

function resetTaskState() {
    globalThis.WBState.currentChapter = 'tasks';
    globalThis.WBState.tasks.running = false;
    globalThis.WBState.tasks.pausedAll = false;
    globalThis.WBState.tasks.scheduleEnabled = true;
    globalThis.WBState.tasks.selectedStepCode = null;
    globalThis.WBState.tasks.logPage = 0;
}

function stageHtml() {
    return dom.$('editorial-stage-body').innerHTML;
}

function rowFor(html, markerLine) {
    const start = html.indexOf(markerLine);
    assert.ok(start >= 0, `row marker not found: ${markerLine}`);
    const next = html.indexOf('class="editorial-row', start + markerLine.length);
    return next > start ? html.slice(start, next) : html.slice(start);
}

function mixedExpiredStep(marker) {
    return {
        name: 'checkin', state: 'partial', total: 4, completed: 1, skipped: 1, failed: 2, expired: 1,
        accounts: [
            { uid: 'u-ok', state: 'done', message: `${marker} 完成` },
            { uid: 'u-skip', state: 'skipped', skip_reason: 'cooldown', message: '冷却跳过' },
            { uid: 'u-expired', state: 'failed', expired: true, failure_kind: 'expired', message: `${marker} 任务超时（超出官方有效时间窗口，未执行）计划 00:01:12 超出 00:00:00 截止线` },
            { uid: 'u-fail', state: 'failed', message: `${marker} 500 upstream unavailable` }
        ]
    };
}

isolatedTest('Wave 4: mixed expired step keeps failCnt=2, paints 2/4 red, and shows 超时 with 含超时 hover', () => {
    resetTaskState();
    globalThis.WBState.accounts = [
        { uid: 'u-ok', name: 'DoneUser', region: 'CN' },
        { uid: 'u-skip', name: 'SkipUser', region: 'CN' },
        { uid: 'u-expired', name: 'TimeoutUser', region: 'CN' },
        { uid: 'u-fail', name: 'FailUser', region: 'CN' }
    ];
    assert.equal(globalThis.syncMaintenanceData({ running: false, paused: false, steps: [mixedExpiredStep('wave4-mixed')] }), true);

    const step = globalThis.WBState.tasks.steps[0];
    assert.equal(step.expiredCount, 1);
    assert.equal(step.failedCount, 2);
    assert.equal(step.failures.find(item => item.uid === 'u-expired').expired, true);
    assert.equal(step.failures.find(item => item.uid === 'u-expired').failureKind, 'expired');

    const metrics = globalThis.computeTaskTrackMetrics(step);
    assert.equal(metrics.redTargetPct, 50);
    assert.equal(metrics.redPct, 50);

    globalThis.renderEditorialStage(false);
    const row = rowFor(stageHtml(), 'data-step-code="01"');
    assert.match(row, /task-seg-fault[^>]*style="[^"]*width:50%/);
    assert.match(row, /<span style="color:#f0c987;font-weight:500;">1<\/span><span[^>]*>\/<\/span><span class="tone-fault font-medium" title="跳过 1 \/ 报错 2（含超时 1）">2<\/span>/);
    assert.doesNotMatch(row, /1<\/span><span[^>]*>\/<\/span><span class="tone-fault font-medium"[^>]*>3<\/span>/);
    assert.match(row, /tone-fault[^>]*>超时<\/span>/);
    assert.match(row, /含超时 1/);
    assert.match(globalThis.buildTaskRowSkipFailHtml(step, false, 2), /含超时 1/);
});

isolatedTest('Wave 4: non-expired mixed step shows 报错, never 超时', () => {
    resetTaskState();
    globalThis.WBState.accounts = [
        { uid: 'n-ok', name: 'DoneUser2', region: 'CN' },
        { uid: 'n-skip', name: 'SkipUser2', region: 'CN' },
        { uid: 'n-fail', name: 'FailUser2', region: 'CN' }
    ];
    globalThis.syncMaintenanceData({
        running: false,
        paused: false,
        steps: [{
            name: 'activity', state: 'partial', total: 3, completed: 1, skipped: 1, failed: 1,
            accounts: [
                { uid: 'n-ok', state: 'done', message: 'wave4-noexpire 完成' },
                { uid: 'n-skip', state: 'skipped', skip_reason: 'cooldown', message: '冷却跳过' },
                { uid: 'n-fail', state: 'failed', message: 'wave4-noexpire 500 upstream unavailable' }
            ]
        }]
    });

    const step = globalThis.WBState.tasks.steps[0];
    assert.equal(globalThis.getTaskStepExpiredCount(step), 0);
    assert.equal(globalThis.resolveTaskStatePresentation(step, 0).stateLabel, '报错');
    assert.equal(globalThis.resolveTaskStatePresentation(step, 0).stateCls, 'tone-fault');

    globalThis.renderEditorialStage(false);
    const row = rowFor(stageHtml(), 'data-step-code="01"');
    assert.match(row, /tone-fault[^>]*>报错<\/span>/);
    assert.doesNotMatch(row, /超时/);
    assert.doesNotMatch(row, /含超时/);
});

isolatedTest('Wave 4: paused/schedule-disabled wins over expired, then running, expired, failed, skipped order holds', () => {
    const step = {
        backendState: 'failed', totalCount: 3, processedCount: 3, progress: 100,
        okCount: 1, skippedCount: 1, failedCount: 1, expiredCount: 1,
        failures: [{ uid: 'x', expired: true }]
    };
    globalThis.WBState.tasks.pausedAll = true;
    globalThis.WBState.tasks.scheduleEnabled = true;
    assert.deepEqual(globalThis.resolveTaskStatePresentation(step, 0).stateLabel, '已暂停');
    assert.equal(globalThis.resolveTaskStatePresentation(step, 0).stateCls, 'tone-paused');

    globalThis.WBState.tasks.pausedAll = false;
    globalThis.WBState.tasks.scheduleEnabled = false;
    assert.equal(globalThis.resolveTaskStatePresentation(step, 0).stateLabel, '排程停用');
    assert.equal(globalThis.resolveTaskStatePresentation(step, 0).stateCls, 'tone-paused');

    globalThis.WBState.tasks.scheduleEnabled = true;
    assert.equal(globalThis.resolveTaskStatePresentation({ ...step, backendState: 'running' }, 0).stateLabel, '执行中');
    assert.equal(globalThis.resolveTaskStatePresentation({ ...step, backendState: 'expired' }, 0).stateLabel, '超时');
    assert.equal(globalThis.resolveTaskStatePresentation({ ...step, backendState: 'failed' }, 0).stateLabel, '超时');
    assert.equal(globalThis.resolveTaskStatePresentation({ ...step, expiredCount: 0, failures: [], failedCount: 1 }, 0).stateLabel, '报错');
    assert.equal(globalThis.resolveTaskStatePresentation({
        backendState: 'skipped', totalCount: 2, processedCount: 2, progress: 100,
        okCount: 0, skippedCount: 2, failedCount: 0, expiredCount: 0, failures: []
    }, 0).stateLabel, '已跳过');
});

isolatedTest('Wave 4: task detail badges and compact description render expired as red 超时', () => {
    resetTaskState();
    globalThis.WBState.accounts = [
        { uid: 'u-ok', name: 'DoneUser', region: 'CN' },
        { uid: 'u-skip', name: 'SkipUser', region: 'CN' },
        { uid: 'u-expired', name: 'TimeoutUser', region: 'CN' },
        { uid: 'u-fail', name: 'FailUser', region: 'CN' }
    ];
    globalThis.syncMaintenanceData({ running: false, paused: false, steps: [mixedExpiredStep('wave4-detail')] });
    globalThis.WBState.tasks.selectedStepCode = '01';
    globalThis.renderEditorialStage(false);

    const html = stageHtml();
    assert.match(html, /TimeoutUser[\s\S]*?title="wave4-detail 任务超时（超出官方有效时间窗口，未执行）计划 00:01:12 超出 00:00:00 截止线"[\s\S]*?tone-fault[^>]*>超时<\/span>/);
    assert.match(html, /FailUser[\s\S]*?tone-fault[^>]*>报错<\/span>/);
    assert.equal(globalThis.compactTaskDescription('任务超时（超出官方有效时间窗口，未执行）计划 00:01:12 超出 00:00:00 截止线', 'failed'), '任务超时');
});

isolatedTest('Wave 4: opslog task_round list and detail card render 超时 in red and keep 失败数 inclusive', () => {
    const now = new Date().toISOString();
    globalThis.syncLogsData({ entries: [
        {
            id: 'wave4-log-expired', time: now, kind: 'task_round', kind_label: '任务执行', log_status: 'error',
            result_type: 'expired', expired: 1, succeeded: 1, skipped: 1, failed: 1, credits_gained: 12,
            summary: '签到维护 · 成 1 / 跳 1 / 败 1（含超时 1）',
            failed_accounts: [
                { name: 'TimeoutLogUser', uid8: 'u1', step: 'checkin', reason: '任务超时（超出官方有效时间窗口，未执行）', expired: true, failure_kind: 'expired' },
                { name: 'NormalLogFail', uid8: 'u2', step: 'checkin', reason: 'HTTP 500 upstream unavailable' }
            ]
        },
        {
            id: 'wave4-log-failed', time: now, kind: 'task_round', kind_label: '任务执行', log_status: 'error',
            result_type: 'failed', expired: 0, succeeded: 0, skipped: 0, failed: 1,
            summary: '签到维护 · 成 0 / 跳 0 / 败 1'
        },
        {
            id: 'wave4-log-skipped', time: now, kind: 'task_round', kind_label: '任务执行', log_status: 'ok',
            result_type: 'skipped', expired: 0, succeeded: 1, skipped: 1, failed: 0,
            summary: '签到维护 · 成 1 / 跳 1 / 败 0'
        },
        {
            id: 'wave4-log-done', time: now, kind: 'task_round', kind_label: '任务执行', log_status: 'ok',
            result_type: 'done', expired: 0, succeeded: 1, skipped: 0, failed: 0,
            summary: '签到维护 · 成 1 / 跳 0 / 败 0'
        }
    ] });

    globalThis.WBState.currentChapter = 'logs';
    globalThis.WBState.logView = 'LIST';
    globalThis.WBState.selectedLogId = null;
    globalThis.WBState.logFilterCode = 'ALL';
    globalThis.renderEditorialStage(false);

    const listHtml = stageHtml();
    assert.match(rowFor(listHtml, 'data-id="wave4-log-expired"'), /color:#ff5c74;[^>]*>超时 1/);
    assert.match(rowFor(listHtml, 'data-id="wave4-log-failed"'), /color:#ff5c74;[^>]*>报错 1/);
    assert.match(rowFor(listHtml, 'data-id="wave4-log-skipped"'), /color:#f0c987;[^>]*>跳过 1/);
    assert.match(rowFor(listHtml, 'data-id="wave4-log-done"'), /color:#98dfc2;[^>]*>正常/);
    assert.equal(globalThis.resolveLogStatusKey({ kind: 'task_round', resultType: 'expired', expired: 0, logStatus: 'ok' }), 'error');

    globalThis.WBState.selectedLogId = 'wave4-log-expired';
    globalThis.renderEditorialStage(false);
    const detailHtml = stageHtml();
    assert.match(detailHtml, /<span style="color:#ff5c74">超时<\/span>/);
    assert.match(detailHtml, /TimeoutLogUser[\s\S]*?tone-fault font-medium shrink-0">超时<\/span>/);
    assert.match(detailHtml, /失败数<\/span><div style="color:#ff5c74;margin-top:2px;">1<\/div>/);
});

isolatedTest('Wave 4: opslog account_returns fallback preserves expired failure_kind for red 超时 badge', () => {
    const now = new Date().toISOString();
    globalThis.syncLogsData({ entries: [{
        id: 'wave4-log-returns', time: now, kind: 'task_round', kind_label: '任务执行', log_status: 'error',
        result_type: 'expired', expired: 1, succeeded: 0, skipped: 0, failed: 1,
        summary: '签到维护 · 成 0 / 跳 0 / 败 1（含超时 1）',
        account_returns: [{ name: 'ReturnExpiredUser', uid8: 'u9', step: 'checkin', status: 'failed', expired: true, failure_kind: 'expired', message: '任务超时（超出官方有效时间窗口，未执行）' }]
    }] });
    globalThis.WBState.currentChapter = 'logs';
    globalThis.WBState.logView = 'LIST';
    globalThis.WBState.logFilterCode = 'ALL';
    globalThis.WBState.selectedLogId = 'wave4-log-returns';
    globalThis.renderEditorialStage(false);
    assert.match(stageHtml(), /ReturnExpiredUser[\s\S]*?tone-fault font-medium shrink-0">超时<\/span>/);
});

isolatedTest('Wave 4: all six task detail descriptions keep complete status and next-available time', () => {
    resetTaskState();
    const exp = Date.UTC(2026, 11, 13, 4, 0, 0) / 1000;
    globalThis.WBState.accounts = [
        { uid: 'token-live', name: 'TokenUser', region: 'CN' },
        { uid: 'checkin-done', name: 'CheckinDone', region: 'CN' },
        { uid: 'checkin-skip', name: 'CheckinSkip', region: 'CN' },
        { uid: 'activity-done', name: 'ActivityDone', region: 'CN' },
        { uid: 'activity-skip', name: 'ActivitySkip', region: 'CN' },
        { uid: 'travel-skip', name: 'TravelSkip', region: 'CN' },
        { uid: 'travel-done', name: 'TravelDone', region: 'CN' },
        { uid: 'travel-quota', name: 'TravelQuota', region: 'CN' },
        { uid: 'growth-skip', name: 'GrowthSkip', region: 'CN' },
        { uid: 'growth-done', name: 'GrowthDone', region: 'CN' },
        { uid: 'blackcat-skip', name: 'BlackcatSkip', region: 'CN' },
        { uid: 'blackcat-done', name: 'BlackcatDone', region: 'CN' }
    ];
    globalThis.syncMaintenanceData({
        running: false, paused: false,
        steps: [
            { name: 'token', state: 'no_permission', total: 1, completed: 1, skipped: 0, failed: 0, accounts: [
                { uid: 'token-live', state: 'done', message: '有效期充足，剩余 6 天', token_expires_at: exp, token_remaining_sec: 25 * 86400 + 11 * 3600 }
            ] },
            { name: 'checkin', state: 'done', total: 2, completed: 1, skipped: 1, failed: 0, accounts: [
                { uid: 'checkin-done', state: 'done', message: '签到完成' },
                { uid: 'checkin-skip', state: 'skipped', skip_reason: 'daily', message: '今日已完成', next_available_text: '次日 00:00' }
            ] },
            { name: 'activity', state: 'done', total: 2, completed: 1, skipped: 1, failed: 0, accounts: [
                { uid: 'activity-done', state: 'done', message: '活跃已上报 · 连登 7 天' },
                { uid: 'activity-skip', state: 'skipped', skip_reason: 'daily', message: '当日已确认', next_available_text: '次日 00:00' }
            ] },
            { name: 'travel', state: 'done', total: 3, completed: 1, skipped: 2, failed: 0, accounts: [
                { uid: 'travel-skip', state: 'skipped', skip_reason: 'adopt_gate', message: '领养门槛未达，待后续重试', next_available_text: '今日 08:00' },
                { uid: 'travel-done', state: 'done', message: '已领奖 (+12) 并已派出旅行' },
                { uid: 'travel-quota', state: 'skipped', skip_reason: 'daily_exhausted', message: '今日旅行次数已用完', next_available_text: '次日 00:00' }
            ] },
            { name: 'growth', state: 'done', total: 2, completed: 1, skipped: 1, failed: 0, accounts: [
                { uid: 'growth-skip', state: 'skipped', skip_reason: 'growth_empty', message: '当前无待办成长任务（今日已全部领奖或暂未解锁）', next_available_text: '次日 00:00' },
                { uid: 'growth-done', state: 'done', message: '成长任务完成: 成功 3 项，领奖 +45 分' }
            ] },
            { name: 'blackcat', state: 'done', total: 2, completed: 1, skipped: 1, failed: 0, accounts: [
                { uid: 'blackcat-skip', state: 'skipped', skip_reason: 'outside_window', message: '非夜间窗口', next_available_text: '今日 23:00' },
                { uid: 'blackcat-done', state: 'done', message: '完成 3 次夜间对话' }
            ] }
        ]
    });
    const expected = {
        '01': ['Token已刷新 · 剩 25天11小时 · 12-13到期'],
        '02': ['签到完成', '已签到 · 次日 00:00 可用'],
        '03': ['已上报 · 连登 7 天', '今日已上报 · 次日 00:00 可用'],
        '04': ['领养未达 · 今日 08:00 可用', '已领奖 +12 并派出', '今日已用完 · 次日 00:00 可用'],
        '05': ['暂无待办 · 次日 00:00 可用', '完成 3 项 · +45 分'],
        '06': ['夜间窗口未开 · 今日 23:00 可用', '完成 3 次对话']
    };
    for (const [code, phrases] of Object.entries(expected)) {
        globalThis.WBState.tasks.selectedStepCode = code;
        globalThis.renderEditorialStage(false);
        const html = stageHtml();
        for (const phrase of phrases) {
            assert.ok(html.includes(phrase), code + ' detail missing ' + phrase + ': ' + html);
        }
        assert.doesNotMatch(html, /08:0…|…/, code + ' detail must not hard-truncate status text');
    }
});
