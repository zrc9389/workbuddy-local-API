import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { setupDOM } from './frontend_helpers_test.mjs';

const dom = setupDOM();
dom.Element.prototype.getContext = () => ({
    fillRect() {}, clearRect() {}, beginPath() {}, stroke() {}, fill() {}, moveTo() {}, lineTo() {},
    arc() {}, save() {}, restore() {}, setTransform() {}, resetTransform() {}, scale() {}, translate() {},
    drawImage() {}, measureText() { return { width: 10 }; }, fillText() {}, strokeText() {},
    createImageData() { return { data: [] }; }, getImageData() { return { data: [] }; }, putImageData() {},
    setLineDash() {}, strokeRect() {}
});
dom.Element.prototype.blur = () => {};
globalThis.window = globalThis;
globalThis.location = { protocol: 'http:', pathname: '/panel/', port: '7863', origin: 'http://127.0.0.1:7863' };
globalThis.innerWidth = 1200;
globalThis.innerHeight = 800;
globalThis.requestAnimationFrame = () => 1;
globalThis.fetch = async () => ({ status: 200, ok: true, json: async () => ({}) });

const { bootGeometricRuntime } = await import('./assets/geometric.js');
bootGeometricRuntime();

test('04 top-level pure-skip result renders active skips yellow and disabled skips slate', () => {
    const accounts = Array.from({ length: 5 }, (_, i) => ({
        uid: `u${i + 1}`, name: `Account-${i + 1}`, region: 'CN'
    })).map((account, idx) => idx === 4 ? ({
        uid: account.uid,
        state: 'skipped',
        skip_reason: 'disabled',
        disabled_skipped: true,
        message: '停用跳过 (手动停用)'
    }) : ({
        uid: account.uid,
        state: 'skipped',
        skip_reason: 'cooldown',
        message: '当日已确认产出（北京时间自然日去重）',
        next_available_text: '今日 14:30 可用'
    }));
    globalThis.WBState.accounts = accounts.map((account, idx) => ({
        uid: account.uid, name: `Account-${idx + 1}`, region: 'CN'
    }));
    globalThis.WBState.currentChapter = 'tasks';
    globalThis.WBState.tasks.selectedStepCode = null;
    globalThis.syncMaintenanceData({
        running: false,
        paused: false,
        steps: [
            { name: 'token', state: 'pending', display_state: 'no_permission', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            { name: 'checkin', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            { name: 'activity', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            {
                name: 'travel', state: 'skipped', display_state: 'skipped', total: 5, completed: 0, skipped: 5, failed: 0,
                duration_ms: 240, finished_at: '2026-11-30T08:06:00Z', accounts,
                last_attempt: {
                    state: 'failed', finished_at: '2026-11-30T07:33:00Z', duration_ms: 18000,
                    completed: 4, skipped: 0, failed: 1, total: 5,
                    accounts: [{ uid: 'u5', state: 'failed', message: 'proxy error' }]
                }
            },
            { name: 'blackcat', state: 'dormant', display_state: 'dormant', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] }
        ]
    });
    const step = globalThis.WBState.tasks.steps.find(item => item.code === '04');
    assert.equal(step.okCount, 0);
    assert.equal(step.skippedCount, 5);
    assert.equal(step.failures.length, 0);
    assert.equal(step.doneAccounts.length, 0);
    assert.equal(step.skips.length, 5);
    assert.equal(step.processedCount, 5);
    assert.equal(step.totalCount, 5);
    assert.equal(step.dur, '<1s');

    globalThis.renderEditorialStage(false);
    const listHtml = dom.$('editorial-stage-body').innerHTML;
    const travelRow = listHtml.split('data-step-code="').find(part => part.startsWith('04')) || '';
    assert.match(travelRow, /task-seg-ok[^>]*width:0%/);
    assert.match(travelRow, /task-seg-skip[^>]*left:0%;width:80%;opacity:1/);
    assert.match(travelRow, /task-seg-remaining[^>]*right:0;width:0%/);
    assert.match(travelRow, /task-seg-disabled[^>]*left:80%;width:20%;opacity:1/);
    assert.match(travelRow, /task-gray-track[^>]*right:0;width:0%/);
    assert.match(travelRow, /task-seg-fault[^>]*width:0%[^>]*opacity:0/);
    assert.match(travelRow, /style="color:#f0c987;font-weight:500;">4<\/span><span[^>]*>\/<\/span><span class="text-white\/45">0<\/span>/);
    assert.match(travelRow, /<span style="color:#fff">5<\/span><span[^>]*>\/5<\/span>/);
    assert.match(travelRow, /<1s/);
    assert.match(travelRow, /tone-guard[^>]*>跳过<\/span>/);
    assert.doesNotMatch(travelRow, /tone-fault[^>]*>报错<\/span>/);

    globalThis.WBState.tasks.selectedStepCode = '04';
    globalThis.renderEditorialStage(false);
    const detailHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(detailHtml, /grid-template-columns: minmax\(84px, 100px\) 34px minmax\(0, 1fr\) 62px;/);
    assert.match(detailHtml, /已处理 5\/5，成功 0，失败 0，跳过 5/);
    assert.doesNotMatch(detailHtml, /失败账号及原因|已完成账号明细|跳过账号明细/);
    assert.match(detailHtml, /Account-1[\s\S]*?tone-guard[^>]*>跳过<\/span>/);
    assert.match(detailHtml, /Account-5[\s\S]*?停用跳过[\s\S]*?text-white\/45[^>]*>停用跳过<\/span>/);
    assert.doesNotMatch(detailHtml, /已完成账号明细/);
    assert.doesNotMatch(detailHtml, /data-task-latest-skip/);
    assert.doesNotMatch(detailHtml, /今日已实质完成/);
    assert.doesNotMatch(detailHtml, /proxy error/);
    assert.doesNotMatch(detailHtml, /<span[^>]*>[^<]*北京时间自然日[^<]*<\/span>/);
});

test('syncPackagesData maps real credit snapshot without accepting invalid rows', () => {
    globalThis.syncOverviewData({
        accounts: [{ uid: 'quota-1', nickname: 'Quota User', realm: 'cn', credits: 120, credits_total: 500 }]
    });
    const account = globalThis.WBState.accounts.find(item => item.uid === 'quota-1');
    assert.equal(account.balance, 120);
    assert.equal(account.quota, 500);

    globalThis.syncPackagesData({ accounts: [{ uid: 'quota-1', error: 'upstream timeout', credits: 0, credits_total: 0 }] });
    assert.equal(account.balance, 120);
    assert.equal(account.quota, 500);
    assert.equal(account.packagesError, true);

    globalThis.syncPackagesData({ accounts: [{ uid: 'quota-1', credits: 'NaN', credits_total: 500, packages: [] }] });
    assert.equal(account.balance, 120);
    assert.equal(account.quota, 500);

    globalThis.syncPackagesData({ accounts: [{ uid: 'quota-1', credits: 90, credits_total: 500, credits_estimated: true, packages: [{ size: 500, remain: 90, expires_at: Date.now() + 86400000 }] }] });
    assert.equal(account.balance, 90);
    assert.equal(account.quota, 500);
    assert.equal(account.creditsEstimated, true);
    assert.equal(account.packages.length, 1);

    globalThis.syncPackagesData({ accounts: [{ uid: 'quota-1', credits: null, credits_total: 500, packages: [] }] });
    assert.equal(account.balance, 90);
    assert.equal(account.quota, 500);
});

test('usage charts and rank use window caches with explicit 6H refresh guard', () => {
    const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
    assert.match(source, /usageByModelByRange: \{ '24H': \[\], '6H': \[\] \}/);
    assert.match(source, /function syncUsageData\(data, range\)/);
    assert.match(source, /const requestSeq = \+\+usageRangeRequestSeq/);
    assert.match(source, /requestSeq !== usageRangeRequestSeq/);
    assert.match(source, /safeApiFetch\('\/panel\/api\/usage\?hours=6'/);
    assert.match(source, /const rankModels = WBState\.usageByModelByRange\?\.\[range\] \|\| \[\]/);
    assert.match(source, /按模型真实消耗统计 · \$\{range\}/);
    assert.doesNotMatch(source, /data-usage-model-view/);
    assert.doesNotMatch(source, /MODEL \/\/ \$\{escapeDisplayText\(model\)\}/);
});

test('task failures use compact Chinese labels while logs keep the original error', () => {
    globalThis.WBState.accounts = ['proxy', 'deadline', 'blocked', 'banned', 'disabled'].map(uid => ({
        uid, name: `${uid}-user`, region: 'CN'
    }));
    globalThis.WBState.currentChapter = 'tasks';
    globalThis.WBState.tasks.selectedStepCode = null;
    globalThis.syncMaintenanceData({
        running: false, paused: false,
        steps: [
            { name: 'token', state: 'pending', display_state: 'no_permission', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            {
                name: 'checkin', state: 'failed', display_state: 'error', total: 5, completed: 0, skipped: 0, failed: 5,
                accounts: [
                    { uid: 'proxy', state: 'failed', message: 'account proxy connection failed' },
                    { uid: 'deadline', state: 'failed', message: 'context deadline exceeded' },
                    { uid: 'blocked', state: 'failed', message: 'account blocked' },
                    { uid: 'banned', state: 'failed', message: 'banned' },
                    { uid: 'disabled', state: 'failed', message: 'account disabled' },
                ]
            },
            { name: 'activity', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            { name: 'travel', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            { name: 'blackcat', state: 'dormant', display_state: 'dormant', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
        ]
    });
    const checkin = globalThis.WBState.tasks.steps.find(step => step.name.includes('签到'));
    assert.ok(checkin, 'missing checkin step');
    globalThis.WBState.tasks.selectedStepCode = checkin.code;
    globalThis.renderEditorialStage(false);
    const taskHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(taskHtml, /title="account proxy connection failed">节点超时<\/span>/);
    assert.match(taskHtml, /title="context deadline exceeded">节点超时<\/span>/);
    assert.match(taskHtml, /title="account blocked">账号被封禁<\/span>/);
    assert.match(taskHtml, /title="banned">账号被封禁<\/span>/);
    assert.match(taskHtml, /title="account disabled">账号已禁用<\/span>/);
    assert.equal(globalThis.compactTaskDescription('503 upstream unavailable', 'failed'), '上游服务异常');

    globalThis.syncLogsData({entries: [{
        id: 'ops-raw-error', time: '2026-11-30T08:00:00Z', kind: 'task_round',
        kind_label: '任务轮次', log_status: 'error', summary: '签到任务 · 失败 1',
        failed_accounts: [{name: 'proxy-user', uid8: 'proxy123', step: 'checkin', reason: 'account proxy connection failed'}],
    }]});
    globalThis.WBState.currentChapter = 'logs';
    globalThis.WBState.selectedLogId = 'ops-raw-error';
    globalThis.renderEditorialStage(false);
    const logHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(logHtml, /account proxy connection failed/);
    assert.doesNotMatch(logHtml, /节点超时/);
});

test('step detail uses one flat priority-sorted group without subgroup headings', () => {
    globalThis.WBState.accounts = ['ok', 'fail', 'skip'].map(uid => ({uid, name: uid, region: 'CN'}));
    globalThis.WBState.currentChapter = 'tasks';
    globalThis.syncMaintenanceData({
        running: false, paused: false,
        steps: [
            { name: 'token', state: 'pending', display_state: 'no_permission', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            {
                name: 'checkin', state: 'failed', display_state: 'error', total: 3, completed: 1, skipped: 1, failed: 1,
                accounts: [
                    { uid: 'fail', state: 'failed', message: 'account proxy connection failed' },
                    { uid: 'ok', state: 'done', message: '签到成功' },
                    { uid: 'skip', state: 'skipped', skip_reason: 'cooldown', message: '冷却中' },
                ]
            },
            { name: 'activity', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            { name: 'travel', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            { name: 'blackcat', state: 'dormant', display_state: 'dormant', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
        ]
    });
    const checkin = globalThis.WBState.tasks.steps.find(step => step.name.includes('签到'));
    assert.ok(checkin, 'missing checkin step');
    globalThis.WBState.tasks.selectedStepCode = checkin.code;
    globalThis.renderEditorialStage(false);
    const detailHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(detailHtml, /border-b border-white\/10 pb-2\.5/);
    assert.doesNotMatch(detailHtml, /失败账号及原因|已完成账号明细|跳过账号明细/);
    assert.ok(detailHtml.indexOf('account proxy connection failed') < detailHtml.indexOf('签到成功'));
});

test('node_timeout failure_kind drives the detail state before message regex', () => {
    globalThis.WBState.accounts = ['node-a', 'node-b'].map(uid => ({ uid, name: `${uid}-user`, region: 'CN' }));
    globalThis.WBState.currentChapter = 'tasks';
    globalThis.WBState.tasks.selectedStepCode = null;
    globalThis.syncMaintenanceData({
        running: false, paused: false,
        steps: [
            { name: 'token', state: 'pending', display_state: 'no_permission', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            {
                name: 'checkin', state: 'failed', display_state: 'error', total: 2, completed: 0, skipped: 0, failed: 2, expired: 0,
                accounts: [
                    { uid: 'node-a', state: 'failed', expired: false, failure_kind: 'node_timeout', message: '出口链路异常（重试后仍失败）' },
                    { uid: 'node-b', state: 'failed', expired: false, failure_kind: 'node_timeout', message: '429 too many requests · 任务超时（超出官方有效时间窗口）' },
                ]
            },
            { name: 'activity', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            { name: 'travel', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            { name: 'blackcat', state: 'dormant', display_state: 'dormant', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
        ]
    });
    const checkin = globalThis.WBState.tasks.steps.find(step => step.name.includes('签到'));
    assert.ok(checkin, 'missing checkin step');
    assert.equal(checkin.failures.length, 2);
    assert.equal(checkin.failures[0].failureKind, 'node_timeout');
    assert.equal(checkin.failedCount, 2);
    assert.equal(checkin.expiredCount, 0);
    assert.equal(checkin.processedCount, 2);

    globalThis.WBState.tasks.selectedStepCode = checkin.code;
    globalThis.renderEditorialStage(false);
    const html = dom.$('editorial-stage-body').innerHTML;
    assert.equal((html.match(/tone-fault[^>]*>节点超时<\/span>/g) || []).length, 2);
    assert.match(html, /title="出口链路异常（重试后仍失败）">节点超时<\/span>/);
    assert.match(html, /title="429 too many requests · 任务超时（超出官方有效时间窗口）">节点超时<\/span>/);
    assert.doesNotMatch(html, /tone-fault[^>]*>报错<\/span>/);
    assert.doesNotMatch(html, />触发限流<\/span>/);
    assert.doesNotMatch(html, />令牌隔离<\/span>/);
    assert.doesNotMatch(html, />超时<\/span>/);
});

test('legacy failed kind still uses the proxy message fallback for the detail text', () => {
    globalThis.WBState.accounts = [{ uid: 'node-old', name: 'node-old-user', region: 'CN' }];
    globalThis.WBState.currentChapter = 'tasks';
    globalThis.WBState.tasks.selectedStepCode = null;
    globalThis.syncMaintenanceData({
        running: false, paused: false,
        steps: [
            { name: 'token', state: 'pending', display_state: 'no_permission', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            {
                name: 'checkin', state: 'failed', display_state: 'error', total: 1, completed: 0, skipped: 0, failed: 1, expired: 0,
                accounts: [{ uid: 'node-old', state: 'failed', expired: false, failure_kind: 'failed', message: 'Post "https://upstream.invalid/v2/billing/meter/daily-checkin": account proxy connection failed' }]
            },
            { name: 'activity', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            { name: 'travel', state: 'pending', display_state: 'waiting', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
            { name: 'blackcat', state: 'dormant', display_state: 'dormant', total: 0, completed: 0, skipped: 0, failed: 0, accounts: [] },
        ]
    });
    const checkin = globalThis.WBState.tasks.steps.find(step => step.name.includes('签到'));
    globalThis.WBState.tasks.selectedStepCode = checkin.code;
    globalThis.renderEditorialStage(false);
    const html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /tone-fault[^>]*>报错<\/span>/);
    assert.match(html, /title="Post &quot;https:\/\/upstream\.invalid\/v2\/billing\/meter\/daily-checkin&quot;: account proxy connection failed">节点超时<\/span>/);
    assert.doesNotMatch(html, />触发限流<\/span>/);
    assert.doesNotMatch(html, />令牌隔离<\/span>/);
});
