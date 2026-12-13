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

test('egress warnings distinguish active account bindings from system default egress and sit below nodes', () => {
    globalThis.WBState.currentChapter = 'egress';
    globalThis.WBState.egressTab = 'NODES';
    globalThis.WBState.activeSubId = 'SUB-1';
    globalThis.WBState.subscriptions = [{ id: 'SUB-1', name: 'Sub1', hasURL: true, ageHours: 1, url: 'https://a.invalid', lastError: '' }];
    globalThis.WBState.accounts = [{ uid: 'u-ok', name: 'ActiveUser', manualOn: true, blocked: false, state: 'HEALTHY', egress: 'Node-OK', egressNodeId: 'n1' }];
    globalThis.WBState.nodes = [
        { id: 'n1', subId: 'SUB-1', name: 'Node-OK', ping: 45, status: 'ok', timeout: false, bindingCount: 1, activeAccountBindingCount: 1, systemDefaultBound: false, trend: [45, 45] },
        { id: 'n2', subId: 'SUB-1', name: 'System-Default-Node', ping: 0, status: 'timeout', timeout: true, bindingCount: 1, activeAccountBindingCount: 0, systemDefaultBound: true, trend: [0, 0] }
    ];
    globalThis.renderEditorialStage(false);
    let html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /系统默认出站节点（System-Default-Node）已超时异常/);
    assert.doesNotMatch(html, /活跃账号绑定的节点已超时异常/);
    assert.doesNotMatch(html, /个节点绑定了多个账号/);
    assert.ok(html.indexOf('data-egress-warnings') > html.indexOf('System-Default-Node'), 'warning banner must sit below the node list');
    assert.match(html, /data-egress-warnings="true" style="margin-top:8px;/);
    assert.doesNotMatch(html, /data-egress-warnings="true"[^>]*margin-bottom/);

    globalThis.WBState.nodes[1].name = 'Active-Bound-Timeout';
    globalThis.WBState.nodes[1].systemDefaultBound = false;
    globalThis.WBState.nodes[1].activeAccountBindingCount = 1;
    globalThis.WBState.accounts[0].egress = 'Active-Bound-Timeout';
    globalThis.WBState.accounts[0].egressNodeId = 'n2';
    globalThis.renderEditorialStage(false);
    html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /1 个活跃账号绑定的节点已超时异常/);
    assert.doesNotMatch(html, /系统默认出站节点/);

    globalThis.syncEgressData({ nodes: [{ id: 'n9', name: 'N9', status: 'ok', active_account_binding_count: 2, system_default_bound: true }], bindings: [] });
    const mapped = globalThis.WBState.nodes.find(n => n.id === 'n9');
    assert.equal(mapped.activeAccountBindingCount, 2);
    assert.equal(mapped.systemDefaultBound, true);
});

test('usage model rank drills into a 24H/6H model curve with model KPIs, local memory and exit button', async () => {
    const now = Date.now();
    const modelSeries = Array.from({ length: 24 }, (_, i) => ({
        scope: 'hour',
        ts_ms: now - (23 - i) * 3600000,
        prompt_tokens: 1000 + i * 10,
        completion_tokens: 500 + i * 5,
        cache_hit_tokens: 600 + i * 7,
        cache_miss_tokens: 400 + i * 3
    }));
    const modelIn = modelSeries.reduce((s, p) => s + p.prompt_tokens, 0);
    const modelOut = modelSeries.reduce((s, p) => s + p.completion_tokens, 0);
    const modelCache = 28.8;
    const globalSeries = Array.from({ length: 24 }, (_, i) => ({
        scope: 'hour',
        ts_ms: now - (23 - i) * 3600000,
        prompt_tokens: 50,
        completion_tokens: 60,
        cache_hit_tokens: 50,
        cache_miss_tokens: 50
    }));
    const compact = n => {
        n = Math.max(0, Number(n) || 0);
        if (n >= 1e9) return `${(n / 1e9).toFixed(2)}B`;
        if (n >= 1e6) return `${(n / 1e6).toFixed(2)}M`;
        if (n === 0) return '0K';
        return `${(n / 1000).toFixed(1)}K`;
    };

    globalThis.syncUsageData({
        totals: { prompt_tokens: 1200, completion_tokens: 1440, total_tokens: 2640, cache_hit_rate: 42.5 },
        by_model: [
            { key: 'Model-A', requests: 10, prompt_tokens: modelIn, completion_tokens: modelOut, credits: 12 },
            { key: 'Model-B', requests: 4, prompt_tokens: 20, completion_tokens: 30, credits: 5 }
        ],
        series: globalSeries
    });
    globalThis.WBState.currentChapter = 'usage';
    globalThis.WBState.selectedUsageModel = null;
    globalThis.WBState.usageView = 'RANK';
    globalThis.WBState.usageModelPage = 0;
    globalThis.setUsageRange('24H');
    globalThis.renderEditorialStage(false);
    let rankHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(rankHtml, /cursor-pointer[^>]*data-action="open-usage-model" data-model="Model-A"/);

    const originalFetch = globalThis.fetch;
    globalThis.fetch = async (url) => {
        if (String(url).includes('/panel/api/usage?hours=24&model=')) {
            return { status: 200, ok: true, json: async () => ({
                totals: { prompt_tokens: modelIn, completion_tokens: modelOut, total_tokens: modelIn + modelOut, cache_hit_rate: modelCache },
                by_model: [],
                series: modelSeries
            }) };
        }
        return { status: 200, ok: true, json: async () => ({}) };
    };
    try {
        assert.equal(await globalThis.openUsageModel('Model-A'), true);
    } finally {
        globalThis.fetch = originalFetch;
    }
    assert.equal(globalThis.WBState.selectedUsageModel, 'Model-A');
    assert.equal(globalThis.WBState.usageView, 'CURVE');
    assert.equal(globalThis.localStorage.getItem('wb_usage_view'), 'CURVE');
    assert.equal(dom.$('spec-label-1').textContent, '24H 输出总量');
    assert.equal(dom.$('page-spec-1').textContent, compact(modelOut));
    assert.equal(dom.$('page-spec-2').textContent, compact(modelIn));
    assert.equal(dom.$('page-spec-3').textContent, `${modelCache.toFixed(1)}%`);
    const modelHtml = dom.$('editorial-stage-body').innerHTML;
    assert.doesNotMatch(modelHtml, /data-usage-model-view/);
    assert.doesNotMatch(modelHtml, /MODEL \/\/ Model-A/);
    assert.match(modelHtml, /aria-label="模型 Model-A · 24H Token 曲线"/);
    assert.match(modelHtml, /<polyline/);
    assert.match(modelHtml, /<div class="relative w-full h-\[132px\]">/);
    assert.equal(globalThis.localStorage.getItem('wb_usage_range'), '24H');

    globalThis.syncDynamicBottomButtons();
    flushScrambleIntervals();
    assert.match(dom.$('btn-page-chord').getAttribute('data-scramble') || '', /^<-/);
    assert.equal(dom.$('btn-page-chord').getAttribute('data-scramble'), '<- EXIT');

    const usageCalls = [];
    const fetchBeforeRange = globalThis.fetch;
    globalThis.fetch = async (url) => {
        const path = String(url);
        usageCalls.push(path);
        if (path.includes('/panel/api/usage?hours=6')) {
            const sixSeries = globalSeries.slice(-6);
            return { status: 200, ok: true, json: async () => ({
                totals: {
                    prompt_tokens: sixSeries.reduce((s, p) => s + p.prompt_tokens, 0),
                    completion_tokens: sixSeries.reduce((s, p) => s + p.completion_tokens, 0),
                    cache_hit_rate: 40
                },
                by_model: [{ key: 'Model-6H', requests: 6, prompt_tokens: 600, completion_tokens: 300, credits: 3 }],
                series: sixSeries
            }) };
        }
        return { status: 200, ok: true, json: async () => ({}) };
    };
    try {
        globalThis.setUsageRange('6H');
        await new Promise(resolve => setImmediate(resolve));
    } finally {
        globalThis.fetch = fetchBeforeRange;
    }
    assert.ok(usageCalls.some(path => path.includes('/panel/api/usage?hours=6')), 'switching to 6H must fetch the 6H usage window');
    assert.equal(globalThis.WBState.usageByModelByRange['6H'][0].name, 'Model-6H');
    assert.equal(globalThis.WBState.usageByModel, globalThis.WBState.usageByModelByRange['6H']);
    assert.equal(globalThis.localStorage.getItem('wb_usage_range'), '6H');
    const last6 = modelSeries.slice(-6);
    const hit6 = last6.reduce((s, p) => s + p.cache_hit_tokens, 0);
    const miss6 = last6.reduce((s, p) => s + p.cache_miss_tokens, 0);
    const expected6 = (hit6 / (hit6 + miss6)) * 100;
    assert.equal(dom.$('spec-label-1').textContent, '6H 输出总量');
    assert.equal(dom.$('page-spec-1').textContent, compact(last6.reduce((s, p) => s + p.completion_tokens, 0)));
    assert.equal(dom.$('page-spec-2').textContent, compact(last6.reduce((s, p) => s + p.prompt_tokens, 0)));
    assert.equal(dom.$('page-spec-3').textContent, `${expected6.toFixed(1)}%`);
    assert.notEqual(dom.$('page-spec-3').textContent, '42.5%', '6H cache rate must come from the model 6 buckets, not the 24H global total');

    globalThis.closeUsageModel();
    assert.equal(globalThis.WBState.selectedUsageModel, null);
    assert.equal(globalThis.WBState.usageView, 'RANK');
    assert.equal(globalThis.localStorage.getItem('wb_usage_view'), 'RANK');
    assert.equal(dom.$('spec-label-1').textContent, '6H 输出总量');
    assert.equal(dom.$('page-spec-3').textContent, '50.0%', 'closing the model must restore global KPIs');
    const rank6Html = dom.$('editorial-stage-body').innerHTML;
    assert.match(rank6Html, /data-action="open-usage-model"/);
    assert.match(rank6Html, /按模型真实消耗统计 · 6H/);
    assert.match(rank6Html, /data-model="Model-6H"/);

    const hLabels = count => Array.from({ length: count }, (_, i) => String(i).padStart(2, '0') + 'h');
    globalThis.WBState.usage6h = { labels: hLabels(6), axisTicks: hLabels(6), inVals: Array(6).fill(0), outVals: Array(6).fill(0) };
    globalThis.WBState.usage24h = { labels: hLabels(24), axisTicks: hLabels(24), inVals: Array(24).fill(0), outVals: Array(24).fill(0) };
    globalThis.WBState.usageRange = '24H';
    globalThis.WBState.usageByModel = globalThis.WBState.usageByModelByRange['24H'];
});

function flushScrambleIntervals() {
    for (let i = 0; i < 20; i++) {
        for (const fn of [...dom.intervals.values()]) {
            try { fn(); } catch {}
        }
    }
}

test('Todo #12: tasks KPI slots order and Beijing absolute last-executed timestamp', () => {
    globalThis.WBState.currentChapter = 'tasks';
    globalThis.WBState.tasks.running = false;
    globalThis.WBState.tasks.pausedAll = false;
    globalThis.WBState.tasks.scheduleEnabled = true;
    globalThis.WBState.tasks.lastExecutedAt = '';
    globalThis.WBState.tasks.lastExecutedText = '—';

    globalThis.renderEditorialStage(false);
    assert.equal(dom.$('spec-label-1').textContent, '运行状态');
    assert.equal(dom.$('spec-label-2').textContent, '今日积分');
    assert.equal(dom.$('spec-label-3').textContent, '上次手动执行');
    assert.equal(dom.$('page-spec-3').textContent, '—');

    // UTC timestamp 2026-11-25T10:07:15Z -> Beijing time 11-25 18:07:15
    const changed1 = globalThis.syncMaintenanceData({
        running: false,
        paused: false,
        last_executed_at: '2026-11-25T10:07:15Z',
        today_credits_gained: 240,
        steps: [
            { name: 'token', state: 'done', display_state: 'done', completed: 3, total: 3, accounts: [] },
            { name: 'checkin', state: 'pending', display_state: 'waiting', prev_summary: '昨日 0/2', completed: 0, total: 0, accounts: [] },
            { name: 'blackcat', state: 'dormant', display_state: 'dormant', prev_summary: '昨夜 3/3', completed: 0, total: 0, accounts: [] }
        ]
    });
    assert.equal(changed1, true);
    assert.equal(globalThis.WBState.tasks.lastExecutedText, '11-25 18:07:15');
    assert.equal(dom.$('page-spec-3').textContent, '11-25 18:07:15');
    assert.equal(dom.$('page-spec-2').textContent, '240');
    assert.equal(dom.$('page-spec-2').style.color, '');

    // Verify 5-step rendering: done has active track, pending & dormant have empty track data-empty-track="1"
    globalThis.renderEditorialStage(false);
    const taskBodyHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(taskBodyHtml, /每日定时签到/);
    assert.match(taskBodyHtml, />待执行</);
    assert.doesNotMatch(taskBodyHtml, /待执行\s*·|昨日|昨夜/);
    assert.match(taskBodyHtml, /夜猫子对话/);
    assert.match(taskBodyHtml, />休眠</);
    assert.doesNotMatch(taskBodyHtml, /23:00/);
    assert.match(taskBodyHtml, /data-empty-track="1"/);

    // Midnight crossing UTC 2026-11-25T16:05:09Z -> Beijing time 11-26 00:05:09 (h23, not 24)
    globalThis.WBState.currentChapter = 'scheduler';
    const changed2 = globalThis.syncMaintenanceData({
        running: false,
        paused: false,
        last_auto_run_at: '2026-11-25T16:05:09Z',
        today_credits_gained: 0,
        steps: []
    });
    assert.equal(changed2, true);
    assert.equal(globalThis.WBState.tasks.lastExecutedText, '11-25 18:07:15');
    assert.equal(dom.$('spec-label-1').textContent, '运行状态');
    assert.equal(dom.$('spec-label-2').textContent, '今日积分');
    assert.equal(dom.$('page-spec-2').textContent, '0');
    assert.equal(dom.$('spec-label-3').textContent, '上次手动执行');
    assert.equal(dom.$('page-spec-3').textContent, '11-25 18:07:15');

    // Invalid timestamp gracefully falls back to dash
    globalThis.syncMaintenanceData({
        running: false,
        paused: false,
        last_finished_at: 'not-a-timestamp',
        steps: []
    });
    assert.equal(globalThis.WBState.tasks.lastExecutedText, '—');
    assert.equal(dom.$('page-spec-3').textContent, '—');
});

test('Todo #14: usage hour labels use h suffix, remove cumulative header, and lock fixed-width numeric slots', () => {
    // Check default state labels have no :00 and use h
    for (const lb of globalThis.WBState.usage6h.labels) {
        assert.match(lb, /^\d{2}h$/);
        assert.doesNotMatch(lb, /:00/);
    }
    for (const lb of globalThis.WBState.usage24h.labels) {
        assert.match(lb, /^\d{2}h$/);
        assert.doesNotMatch(lb, /:00/);
    }

    // Check syncUsageData output uses h and drops :00
    globalThis.syncUsageData({
        totals: { prompt_tokens: 1500, completion_tokens: 2500, total_tokens: 4000, cache_hit_rate: 42.5 },
        by_model: [],
        series: []
    });
    assert.equal(globalThis.WBState.usage24h.labels.length, 24);
    assert.equal(globalThis.WBState.usage6h.labels.length, 6);
    for (const lb of globalThis.WBState.usage24h.labels) {
        assert.match(lb, /^\d{2}h–\d{2}h$/);
        assert.doesNotMatch(lb, /:00/);
    }
    for (const tk of globalThis.WBState.usage24h.axisTicks) {
        assert.match(tk, /^\d{2}h$/);
        assert.doesNotMatch(tk, /:00/);
    }
    for (const tk of globalThis.WBState.usage6h.axisTicks) {
        assert.match(tk, /^\d{2}h$/);
        assert.doesNotMatch(tk, /:00/);
    }

    // Render usage chart and verify header has no 区间累计 or | separator, and has fixed-width slots
    globalThis.WBState.currentChapter = 'usage';
    globalThis.WBState.usageView = 'CURVE';
    globalThis.WBState.usageRange = '24H';
    globalThis.WBState.usageHoverIdx = -1;
    globalThis.renderEditorialStage(false);

    const stageHtml = dom.$('editorial-stage-body').innerHTML;
    assert.doesNotMatch(stageHtml, /区间累计/);
    assert.match(stageHtml, /id="usage-cursor-readout"/);

    // Verify single-row horizontal readout, restored h-[132px] + preserveAspectRatio="none", and fixed-width slots
    assert.match(stageHtml, /id="usage-total-readout"/);
    assert.match(stageHtml, /h-\[132px\]/);
    assert.match(stageHtml, /preserveAspectRatio="none"/);
    assert.match(stageHtml, />总输出 <span class="tabular-nums-left whitespace-nowrap" style="display:inline-block;min-width:52px/);
    assert.match(stageHtml, /display:inline-block;min-width:54px/);
    assert.match(stageHtml, /输出 <span class="tabular-nums-left whitespace-nowrap" style="display:inline-block;min-width:48px/);
    assert.match(stageHtml, /输入 <span class="tabular-nums-left whitespace-nowrap" style="display:inline-block;min-width:48px/);

    assert.match(stageHtml, /style="left:0; transform:none;"/);
    assert.match(stageHtml, /style="right:0; transform:none;"/);

    // Verify hoverUsagePoint preserves fixed-width wrappers, interpolates ds.labels verbatim, and clamps out-of-bounds hover index
    globalThis.WBState.usage6h = {
        labels: ['14:00', '15:00', '16:00', '17:00', '18:00', '19:00'],
        outVals: [123400000, 200, 300, 400, 500, 600],
        inVals: [9999000, 20, 30, 40, 50, 60]
    };
    globalThis.WBState.usageRange = '6H';
    globalThis.WBState.usageHoverIdx = 20;
    globalThis.renderEditorialStage(false);
    const stage6h = dom.$('editorial-stage-body').innerHTML;
    assert.match(stage6h, /19:00/);
    assert.match(stage6h, /points="0\.0,[^"]* 520\.0,/);
    globalThis.hoverUsagePoint(0);
    const updatedHtml = dom.$('usage-cursor-readout').innerHTML;
    assert.match(updatedHtml, /14:00/);
    assert.match(updatedHtml, /123\.40M/);
    assert.match(updatedHtml, /10\.00M/);
    assert.match(updatedHtml, /min-width:54px/);
    assert.match(updatedHtml, /min-width:48px/);
});

test('Todo #17: bottom action buttons use concise non-emoji symbol prefixes and zero emojis', () => {
    const checkButtons = (chapter, expected1, expected2) => {
        globalThis.WBState.currentChapter = chapter;
        globalThis.syncDynamicBottomButtons();
        flushScrambleIntervals();
        assert.equal(dom.$('btn-page-chord').getAttribute('data-scramble'), expected1);
        assert.equal(dom.$('btn-page-ripple').getAttribute('data-scramble'), expected2);
    };

    // Accounts list mode
    globalThis.WBState.selectedAccountUid = null;
    globalThis.WBState.selectingSystemDefault = false;
    globalThis.WBState.accountSubmode = null;
    checkButtons('accounts', '+ ADD ACCOUNT', '\u21BB REFRESH POOL');

    // Egress list mode
    globalThis.WBState.importingSub = false;
    checkButtons('egress', '\u21BB REFRESH ALL', '+ IMPORT SUBSCRIPTION');

    // Models
    checkButtons('models', '\u21BB FETCH MODELS', 'FILTER REALM');

    // Sphere (check update & restart & update)
    globalThis.WBState.sphereRestarting = false;
    globalThis.WBState.sphereUpdateApplied = false;
    globalThis.WBState.sphereUpdating = false;
    globalThis.WBState.sphereCheckingUpdate = false;
    globalThis.WBState.sphereUpdateReady = false;
    checkButtons('sphere', '^ CHECK UPDATE', 'MATRIX');

    globalThis.WBState.sphereUpdateReady = true;
    checkButtons('sphere', '^ RESTART & UPDATE', 'MATRIX');
    globalThis.WBState.sphereUpdateReady = false;

    // Locked contracts remain unchanged
    globalThis.WBState.tasks.selectedStepCode = null;
    globalThis.WBState.tasks.scheduleEnabled = true;
    checkButtons('tasks', 'START ALL TASKS', 'DISABLE ALL TASKS');

    globalThis.WBState.systemSettingsTab = 'base';
    checkButtons('encryption', '√ SAVE CONFIG', 'LOG OUT');
    globalThis.WBState.systemSettingsTab = 'memory';
    checkButtons('encryption', '√ SAVE CONFIG', 'RESTORE DEFAULTS');
    globalThis.WBState.systemSettingsTab = 'mobile';
    globalThis.WBState.mobileView = 'pairing';
    checkButtons('encryption', 'GENERATE CODE', 'UNBIND DEVICES');
    globalThis.WBState.mobileView = 'devices';
    checkButtons('encryption', '\u21BB REFRESH', '<- PAIRING');

    // Zero emoji check across all bottom buttons, tasks KPI, usage stage, CHAPTER_META, and this test file
    const geoSrc = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
    const selfSrc = readFileSync(new URL('./frontend_todo_batch2_test.mjs', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
    const emojiRe = /\p{Extended_Pictographic}/u;
    assert.equal(emojiRe.test(selfSrc), false, 'frontend_todo_batch2_test.mjs must contain zero emojis');
    const chapterMetaMatch = geoSrc.match(/const CHAPTER_META = \{[\s\S]*?\n\s*\};/);
    assert.ok(chapterMetaMatch, 'CHAPTER_META block must exist');
    assert.equal(emojiRe.test(chapterMetaMatch[0]), false, 'CHAPTER_META must contain zero emojis');
    const syncBtnMatch = geoSrc.match(/function syncDynamicBottomButtons\(\) \{[\s\S]*?\n\s*\}\n/);
    assert.ok(syncBtnMatch, 'syncDynamicBottomButtons block must exist');
    assert.equal(emojiRe.test(syncBtnMatch[0]), false, 'syncDynamicBottomButtons must contain zero emojis');
    for (const ch of ['overview', 'accounts', 'egress', 'models', 'tasks', 'usage', 'packages', 'logs', 'encryption', 'customization', 'sphere', 'scheduler']) {
        globalThis.WBState.currentChapter = ch;
        globalThis.syncDynamicBottomButtons();
        flushScrambleIntervals();
        assert.equal(emojiRe.test(dom.$('btn-page-chord').getAttribute('data-scramble') || ''), false, `${ch} chord button must have zero emojis`);
        assert.equal(emojiRe.test(dom.$('btn-page-ripple').getAttribute('data-scramble') || ''), false, `${ch} ripple button must have zero emojis`);
    }
});

test('Todo #17: pairing right bottom action toggles pairing and devices in place', async () => {
    globalThis.WBState.currentChapter = 'encryption';
    globalThis.WBState.systemSettingsTab = 'mobile';
    globalThis.WBState.mobileView = 'pairing';
    globalThis.WBState.mobile = {
        ...(globalThis.WBState.mobile || {}),
        devices: [],
        devicePage: 0,
        endpointEditing: false,
        tlsConfirm: false
    };
    const right = dom.$('btn-page-ripple');
    await right.fire('click', { target: right, preventDefault() {} });
    assert.equal(globalThis.WBState.mobileView, 'devices');
    const devicesHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(devicesHtml, /尚未配对任何安卓设备/);
    assert.doesNotMatch(devicesHtml, /已配对设备|仅活动设备|设备名称|最近 IP|最近活跃|>操作</);
    await right.fire('click', { target: right, preventDefault() {} });
    assert.equal(globalThis.WBState.mobileView, 'pairing');
});

test('Todo #19: health tier colors follow >=93% green HEALTHY, 85-92.9% yellow WARNING, <85% red CRITICAL and 0-request 100%', () => {
    globalThis.WBState.currentChapter = 'sphere';

    globalThis.syncOverviewData({ request_total_24h: 0, request_success_rate: 0 });
    globalThis.renderEditorialStage(false);
    let html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /style="color:#98dfc2">100% HEALTHY \/\/ 0 REQ<\/div>/);
    assert.doesNotMatch(html, /sphere-health-legend/);

    globalThis.syncOverviewData({ request_total_24h: 100, request_success_rate: 93 });
    globalThis.renderEditorialStage(false);
    html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /style="color:#98dfc2">93\.0% HEALTHY \/\/ 100 REQ<\/div>/);

    globalThis.syncOverviewData({ request_total_24h: 50, request_success_rate: 92.9 });
    globalThis.renderEditorialStage(false);
    html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /style="color:#f0c987">92\.9% WARNING \/\/ 50 REQ<\/div>/);

    globalThis.syncOverviewData({ request_total_24h: 40, request_success_rate: 84.9 });
    globalThis.renderEditorialStage(false);
    html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /style="color:#ff5c74">84\.9% CRITICAL \/\/ 40 REQ<\/div>/);

    globalThis.syncOverviewData({ request_total_24h: 1420, request_success_rate: 99.1 });
    globalThis.renderEditorialStage(false);
    assert.match(dom.$('editorial-stage-body').innerHTML, /1\.4K REQ<\/div>/);

    globalThis.syncOverviewData({ request_total_24h: 1200000, request_success_rate: 99.5 });
    globalThis.renderEditorialStage(false);
    assert.match(dom.$('editorial-stage-body').innerHTML, /1\.2M REQ<\/div>/);
});

test('Todo #18, B2/B5 logs & 05 disabled skip: 24H error rate, 3-state ALL/OK/WARN/ERROR tabs, right-col credits, hidden done details, and 05 skip/fail slash bar', () => {
    const cstNow = new Date(Date.now() + 8 * 3600000);
    const nextCstDay = new Date(Date.UTC(
        cstNow.getUTCFullYear(), cstNow.getUTCMonth(), cstNow.getUTCDate() + 1, 0, 0, 0
    ) - 8 * 3600000).toISOString();
    globalThis.syncOverviewData({ request_total_24h: 200, request_success_rate: 96.5 });
    globalThis.syncLogsData({
        entries: [
            {
                id: 'ops-b2-ok',
                time: new Date().toISOString(),
                kind: 'task_round',
                kind_label: '任务执行',
                log_status: 'ok',
                source: 'auto',
                summary: '签到维护（自动）· 成 2 / 跳 0 / 败 0',
                credits_gained: 40,
                succeeded: 2,
                skipped: 0,
                failed: 0,
                account_returns: [
                    { name: 'PureOk-01', step: 'checkin', status: 'done', message: '余额已回读' }
                ]
            },
            {
                id: 'ops-b2-skip-ok',
                time: new Date().toISOString(),
                kind: 'task_round',
                kind_label: '任务执行',
                log_status: 'ok',
                source: 'auto',
                summary: '签到维护（自动）· 成 1 / 跳 2 / 败 0',
                credits_gained: 30,
                succeeded: 1,
                skipped: 2,
                failed: 0,
                account_returns: [
                    { name: 'DoneHiddenUser', step: 'checkin', status: 'done', message: '余额已回读' },
                    { name: 'StoppedSkipUser', step: 'checkin', status: 'skipped', disabled_skipped: true, message: '停用跳过 (手动停用)' },
                    { name: 'DormantUser', step: 'blackcat', status: 'skipped', disabled_skipped: false, message: '非夜间窗口（北京时间 23:00–08:00），待开窗后执行' },
                    { name: 'CooldownUser', step: 'travel', status: 'skipped', disabled_skipped: false, message: '当日已确认产出（北京时间自然日去重）', next_available_at: nextCstDay }
                ]
            },
            {
                id: 'ops-b5-err',
                time: new Date().toISOString(),
                kind: 'egress_refresh',
                kind_label: '订阅刷新',
                log_status: 'error',
                source: 'auto',
                summary: '自动刷新 · 节点 5/1 · 订阅 0/1',
                nodes_succeeded: 5,
                nodes_failed: 1,
                subs_succeeded: 0,
                subs_failed: 1,
                failed_subscriptions: [
                    { name: 'Sub-Bad', url: 'https://sub.example.com/...', reason: 'timeout' }
                ]
            },
            {
                id: 'ops-b5-bound-warn',
                time: new Date().toISOString(),
                kind: 'egress_refresh',
                kind_label: '订阅刷新',
                log_status: 'warn',
                source: 'auto',
                summary: '节点测速 · 节点 4/1 · 订阅 1/0',
                nodes_succeeded: 4,
                nodes_failed: 1,
                bound_nodes_failed: 1,
                subs_succeeded: 1,
                subs_failed: 0,
                detail: '账号绑定节点超时: ActiveUser'
            },
            {
                id: 'ops-b5-ok-warn',
                time: new Date().toISOString(),
                kind: 'egress_refresh',
                kind_label: '订阅刷新',
                log_status: 'ok',
                source: 'auto',
                summary: '节点测速 · 节点 5/2 · 订阅 1/0',
                nodes_succeeded: 5,
                nodes_failed: 2,
                subs_succeeded: 1,
                subs_failed: 0
            }
        ]
    });

    globalThis.WBState.currentChapter = 'logs';
    globalThis.WBState.logView = 'LIST';
    globalThis.WBState.selectedLogId = null;
    globalThis.WBState.logFilterCode = 'ALL';
    globalThis.renderEditorialStage(false);
    flushScrambleIntervals();

    assert.equal(dom.$('spec-label-2').textContent, '24H 报错率');
    assert.equal(dom.$('page-spec-2').textContent, '3.5%');
    let listHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(listHtml, /data-filter="ALL"[^>]*>全部</);
    assert.match(listHtml, /data-filter="OK"[^>]*>正常</);
    assert.match(listHtml, /data-filter="WARN"[^>]*>警告</);
    assert.match(listHtml, /data-filter="ERROR"[^>]*>报错</);
    assert.match(listHtml, /color:#98dfc2;[^>]*>[^<]*\+30分<\/span>/);
    assert.match(listHtml, /color:#98dfc2;[^>]*>[^<]*\+40分<\/span>/);
    assert.match(listHtml, /订阅失败 1/);
    assert.match(listHtml, /绑定超时 1/);

    // OK filter shows ok rows (including skipped-without-error B2 and usable-links B5)
    globalThis.WBState.logFilterCode = 'OK';
    globalThis.renderEditorialStage(false);
    let okHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(okHtml, /ops-b2-ok/);
    assert.match(okHtml, /ops-b2-skip-ok/);
    assert.match(okHtml, /ops-b5-ok-warn/);
    assert.doesNotMatch(okHtml, /ops-b5-bound-warn/);
    assert.doesNotMatch(okHtml, /ops-b5-err/);

    // WARN filter shows ONLY bound node timeout warning row
    globalThis.WBState.logFilterCode = 'WARN';
    globalThis.renderEditorialStage(false);
    let warnHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(warnHtml, /ops-b5-bound-warn/);
    assert.doesNotMatch(warnHtml, /ops-b2-skip-ok/);
    assert.doesNotMatch(warnHtml, /ops-b5-err/);
    assert.doesNotMatch(warnHtml, /ops-b2-ok/);

    // ERROR filter shows subscription refresh failure row (excludes ok & bound-warn)
    globalThis.WBState.logFilterCode = 'ERROR';
    globalThis.renderEditorialStage(false);
    let errHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(errHtml, /ops-b5-err/);
    assert.doesNotMatch(errHtml, /ops-b5-bound-warn/);
    assert.doesNotMatch(errHtml, /ops-b2-ok/);
    assert.doesNotMatch(errHtml, /ops-b2-skip-ok/);

    // [ ERROR MODEL ] aggregates all log events (ok + warn + error)
    const errSeriesSum = globalThis.WBState.errorModelSeries.rawCounts.reduce((a, b) => a + b, 0);
    assert.equal(errSeriesSum, 5, 'errorModelSeries must aggregate ok, warn, and error log events');

    // Detail card B2 hides done rows while keeping top counts, Fig 1 left-border card style & inline scrollable container
    globalThis.WBState.selectedLogId = 'ops-b2-skip-ok';
    globalThis.renderEditorialStage(false);
    let detB2 = dom.$('editorial-stage-body').innerHTML;
    assert.match(detB2, /停用跳过 \(手动停用\)/);
    assert.match(detB2, /窗口休眠/);
    assert.match(detB2, /CooldownUser[\s\S]*?次日 00:00 可用/);
    assert.doesNotMatch(detB2, /<span[^>]*>[^<]*北京时间自然日[^<]*<\/span>/);
    assert.match(detB2, /StoppedSkipUser/);
    assert.doesNotMatch(detB2, /DoneHiddenUser/);
    assert.match(detB2, /border-left:2px solid #f0c987/);
    assert.match(detB2, /overflow-y:auto/);
    assert.match(detB2, /\+30/);

    // Detail card egress_refresh includes 绑定节点超时 column and avoids false warning when links work
    globalThis.WBState.selectedLogId = 'ops-b5-ok-warn';
    globalThis.renderEditorialStage(false);
    const detOkSub = dom.$('editorial-stage-body').innerHTML;
    assert.match(detOkSub, /绑定节点超时/);
    assert.match(detOkSub, /订阅与节点刷新正常/);

    globalThis.WBState.selectedLogId = 'ops-b5-bound-warn';
    globalThis.renderEditorialStage(false);
    const detBoundWarn = dom.$('editorial-stage-body').innerHTML;
    assert.match(detBoundWarn, /绑定节点超时/);
    assert.match(detBoundWarn, /账号绑定节点超时: ActiveUser/);

    globalThis.WBState.selectedLogId = 'ops-b5-err';
    globalThis.renderEditorialStage(false);
    const detSubErr = dom.$('editorial-stage-body').innerHTML;
    assert.match(detSubErr, /Sub-Bad/);
    assert.doesNotMatch(detSubErr, /https:\/\/sub\.example\.com/);
    assert.match(detSubErr, /border-left:2px solid #ff5c74/);

    // Detail header omits model and accountName (only time, kind, status, source)
    globalThis.WBState.logs.push({
        id: 'req-fig3-hdr',
        time: '20:20:45',
        kind: 'http_error',
        kindLabel: '模型调用',
        logStatus: 'error',
        source: 'api',
        code: 403,
        model: 'deepseek-v4.1-flash',
        uid: 'u-secret-fig3',
        summary: 'deepseek-v4.1-flash · HTTP 403',
        detail: '{"error":"waf_block"}'
    });
    globalThis.WBState.selectedLogId = 'req-fig3-hdr';
    globalThis.renderEditorialStage(false);
    const detHdrHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(detHdrHtml, /20:20:45 &bull; 模型调用 &bull; <span style="color:#ff5c74">报错<\/span> &bull; 模型接口/);
    assert.doesNotMatch(detHdrHtml, /模型接口 &bull; deepseek-v4\.1-flash/);
    assert.match(detHdrHtml, /border-left:2px solid #ff5c74/);

    // 05 tasks: list shows skip/fail slash format & 3-segment progress bar (#ffffff + #f0c987 + #ff5c74)
    globalThis.WBState.currentChapter = 'tasks';
    globalThis.WBState.tasks.selectedStepCode = null;
    globalThis.syncMaintenanceData({
        running: false,
        paused: false,
        steps: [
            {
                name: 'checkin',
                state: 'partial',
                display_state: 'error',
                total: 4,
                completed: 2,
                skipped: 1,
                failed: 1,
                accounts: [
                    { uid: 'u1', state: 'done', message: '余额已回读' },
                    { uid: 'u2', state: 'skipped', skip_reason: 'disabled', message: '停用跳过 (已停用)' },
                    { uid: 'u3', state: 'failed', message: 'upstream 429' }
                ]
            }
        ]
    });
    globalThis.renderEditorialStage(false);
    const taskListHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(taskListHtml, /<span style="color:#fff">4<\/span><span[^>]*>\/4<\/span>/);
    assert.doesNotMatch(taskListHtml, /跳1/);
    assert.match(taskListHtml, /<span class="text-white\/45">0<\/span><span[^>]*>\/<\/span><span class="tone-fault font-medium">1<\/span>/);
    assert.match(taskListHtml, /data-task-list="1"/);
    assert.match(taskListHtml, /task-skip-pop"[^>]*background-color:#f0c987/);
    assert.match(taskListHtml, /bg-\[#ff5c74\] task-fault-pop/);
    // Verify in-place updater preserves existing persistent row nodes when querySelector finds [data-task-list="1"]
    const bodyEl = dom.$('editorial-stage-body');
    const mkSpan = () => ({ style: {}, className: '', textContent: '', innerHTML: '', title: '', attrs: {}, setAttribute(k, v) { this.attrs[k] = v; }, getAttribute(k) { return this.attrs[k]; } });
    const fakeShell = Object.assign(mkSpan(), {
        _ok: mkSpan(), _skip: mkSpan(), _fault: mkSpan(), _active: mkSpan(), _gray: mkSpan(),
        querySelector(sel) {
            return ({ '.task-active-track': this._active, '.task-gray-track': this._gray, '.task-seg-ok': this._ok, '.task-seg-skip': this._skip, '.task-seg-fault': this._fault })[sel] || null;
        }
    });
    const fakeState = mkSpan();
    const fakeAttempts = mkSpan();
    const fakeRatio = mkSpan();
    const fakeDuration = mkSpan();
    const fakeRow = {
        dataset: {},
        children: [mkSpan(), mkSpan(), mkSpan(), mkSpan(), mkSpan(), mkSpan()],
        querySelector(sel) {
            return ({
                '.task-line-shell': fakeShell,
                '[data-task-state]': fakeState,
                '[data-task-attempts]': fakeAttempts,
                '[data-task-ratio]': fakeRatio,
                '[data-task-duration]': fakeDuration
            })[sel] || null;
        }
    };
    const origQS = bodyEl.querySelector;
    bodyEl.querySelector = (sel) => sel === '[data-task-list="1"]' ? { querySelectorAll: () => [fakeRow] } : origQS.call(bodyEl, sel);
    bodyEl.innerHTML = 'SENTINEL_PRESERVED';
    globalThis.syncMaintenanceData({
        running: false,
        paused: false,
        steps: [
            { name: 'checkin', state: 'partial', display_state: 'error', total: 5, completed: 1, skipped: 2, failed: 1, accounts: [
                { uid: 'u1', state: 'done', message: '已领取旅行奖励 (+5)' },
                { uid: 'u2', state: 'skipped', skip_reason: 'disabled', message: '停用跳过 (手动停用)' },
                { uid: 'u3', state: 'failed', message: 'upstream 429 too many requests' },
                { uid: 'u4', state: 'skipped', skip_reason: 'cooldown', message: '当日已确认产出（北京时间自然日去重）', next_available_at: nextCstDay }
            ] }
        ]
    });
    globalThis.renderEditorialStage(false);
    assert.equal(bodyEl.innerHTML, 'SENTINEL_PRESERVED', 'tasks update must preserve DOM instead of overwriting innerHTML');
    assert.equal(fakeState.textContent, '报错');
    assert.match(fakeAttempts.innerHTML, /<span style="color:#f0c987;font-weight:500;">1<\/span><span[^>]*>\/<\/span><span class="tone-fault font-medium">1<\/span>/);
    assert.equal(fakeShell._skip.style.opacity, '1');
    bodyEl.querySelector = origQS;

    // 05 step detail: fail -> done -> skip, four clean columns and unified result column
    globalThis.WBState.tasks.selectedStepCode = '01';
    globalThis.renderEditorialStage(false);
    const taskDetHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(taskDetHtml, /grid-template-columns: minmax\(84px, 100px\) 34px minmax\(0, 1fr\) 62px;/);
    assert.doesNotMatch(taskDetHtml, /grid-template-columns: 112px 58px 64px minmax\(0, 1fr\) 72px;/);
    assert.doesNotMatch(taskDetHtml, /失败账号及原因|已完成账号明细|跳过账号明细/);
    const u3Idx = taskDetHtml.indexOf('u3');
    const u1Idx = taskDetHtml.indexOf('u1');
    const u4Idx = taskDetHtml.indexOf('u4');
    const u2Idx = taskDetHtml.indexOf('u2');
    assert.ok(u3Idx >= 0 && u3Idx < u1Idx && u1Idx < u4Idx && u4Idx < u2Idx, 'detail rows must be flat sorted: failure > done > active skip > disabled');
    assert.match(taskDetHtml, /u3[\s\S]*?触发限流[\s\S]*?tone-fault[^>]*>报错<\/span>/);
    assert.match(taskDetHtml, /u1[\s\S]*?title="已领取旅行奖励 \(\+5\)">已领奖<\/span>[\s\S]*?tone-forced[^>]*>\+5<\/span>/);
    assert.match(taskDetHtml, /u2[\s\S]*?停用跳过[\s\S]*?text-white\/45[^>]*>停用跳过<\/span>/);
    assert.match(taskDetHtml, /u4[\s\S]*?次日 00:00 可用[\s\S]*?tone-guard[^>]*>跳过<\/span>/);
    assert.doesNotMatch(taskDetHtml, />已完成<\/span>/);
    assert.doesNotMatch(taskDetHtml, /<span[^>]*>[^<]*北京时间自然日[^<]*<\/span>/);
    assert.match(readFileSync(new URL('./assets/tailwind.css', import.meta.url), 'utf8'), /\.tone-guard\s*\{[^}]*#f0c987/);
    assert.match(taskDetHtml, /overflow-y:auto/);

    // Placeholder nickname fallback on frontend ("未命名用户" -> uid prefix)
    globalThis.syncOverviewData({
        accounts: [
            { uid: 'acct0001-0001-4000-8000', nickname: '未命名用户', realm: 'cn' },
            { uid: 'acct0002-0002', nickname: '138****8000', realm: 'cn' }
        ]
    });
    assert.equal(globalThis.WBState.accounts[0].name, 'User-acct0001');
    assert.equal(globalThis.WBState.accounts[1].name, '138****8000');

    // 03 egress nodes: no idle node timeout banner when usable > 0; red fault banner only when active bound node timed out
    globalThis.WBState.currentChapter = 'egress';
    globalThis.WBState.egressTab = 'NODES';
    globalThis.WBState.activeSubId = 'SUB-1';
    globalThis.WBState.subscriptions = [{ id: 'SUB-1', name: 'Sub1', hasURL: true, ageHours: 1, url: 'https://a.invalid', lastError: '' }];
    globalThis.WBState.accounts = [{ uid: 'u-ok', name: 'ActiveUser', manualOn: true, blocked: false, state: 'HEALTHY', egress: 'Node-OK', egressNodeId: 'n1' }];
    globalThis.WBState.nodes = [
        { id: 'n1', subId: 'SUB-1', name: 'Node-OK', ping: 45, status: 'ok', timeout: false, bindingCount: 1, trend: [45, 45] },
        { id: 'n2', subId: 'SUB-1', name: 'Node-Idle-Timeout', ping: 0, status: 'timeout', timeout: true, bindingCount: 0, trend: [0, 0] }
    ];
    globalThis.renderEditorialStage(false);
    let egHtml = dom.$('editorial-stage-body').innerHTML;
    assert.doesNotMatch(egHtml, /备用节点测速超时/);
    assert.doesNotMatch(egHtml, /data-egress-warnings/);

    // Bound active account node timeout triggers red fault banner without emoji
    globalThis.WBState.accounts[0].egress = 'Node-Idle-Timeout';
    globalThis.WBState.accounts[0].egressNodeId = 'n2';
    globalThis.WBState.nodes[1].bindingCount = 1;
    globalThis.renderEditorialStage(false);
    assert.match(dom.$('editorial-stage-body').innerHTML, /1 个活跃账号绑定的节点已超时异常/);

    // 09 Base settings allow -1 (never protect / never refresh) and render -1 cleanly
    globalThis.WBState.currentChapter = 'encryption';
    globalThis.WBState.systemSettingsTab = 'base';
    globalThis.WBState.configThreshold = -1;
    globalThis.WBState.configCacheHours = -1;
    globalThis.renderEditorialStage(false);
    assert.equal(dom.$('page-spec-2').textContent, '不保护');
    assert.equal(dom.$('page-spec-3').textContent, '永不刷新');
    assert.match(dom.$('editorial-stage-body').innerHTML, /id="cfg-threshold"[^>]*value="-1"/);
    assert.match(dom.$('editorial-stage-body').innerHTML, /id="cfg-sub-refresh"[^>]*value="-1"/);

    // 08 Logs 3D twin cubes must NOT contain stray cross edges [2, 8] or [3, 9]
    const geoSrcLogs = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8');
    const logsGeoMatch = geoSrcLogs.match(/else if \(geoId === 'logs'\) \{[\s\S]*?\n\s*\} else if \(geoId === 'encryption'\)/);
    assert.ok(logsGeoMatch, 'logs geometry block must exist');
    assert.doesNotMatch(logsGeoMatch[0], /edges\.push\(\[2,\s*8\],\s*\[3,\s*9\]\)/);

    // 08 egress_refresh failed subscriptions render single-line name + reason without raw URL line
    globalThis.WBState.currentChapter = 'logs';
    globalThis.syncLogsData({
        entries: [{
            id: 'ops-egress-sub-1',
            time: new Date().toISOString(),
            kind: 'egress_refresh',
            kind_label: '订阅刷新',
            log_status: 'error',
            source: 'auto',
            summary: '自动刷新 · 节点 18/4 · 订阅 1/2',
            nodes_succeeded: 18,
            nodes_failed: 4,
            subs_succeeded: 1,
            subs_failed: 2,
            failed_subscriptions: [
                { name: '备用专线 B', url: 'https://sub-b.example.net/clash/subscribe', reason: 'subscription connection failed' },
            ],
        }],
    });
    globalThis.WBState.selectedLogId = 'ops-egress-sub-1';
    globalThis.renderEditorialStage(false);
    const subDetailHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(subDetailHtml, /备用专线 B/);
    assert.match(subDetailHtml, /subscription connection failed/);
    assert.doesNotMatch(subDetailHtml, /https:\/\/sub-b\.example\.net\/clash\/subscribe/);

    // 08 account_state renders isolated error & ok list badges + detail callout
    globalThis.WBState.selectedLogId = null;
    globalThis.syncLogsData({
        entries: [
            {
                id: 'ops-state-err',
                time: new Date().toISOString(),
                kind: 'account_state',
                kind_label: '账号状态',
                log_status: 'error',
                source: 'system',
                summary: '账号自动隔离停用: AlphaUser',
                failed: 1,
                failed_accounts: [{ name: 'AlphaUser', uid8: 'alpha001', reason: '12153 session dead' }],
            },
            {
                id: 'ops-state-ok',
                time: new Date().toISOString(),
                kind: 'account_state',
                kind_label: '账号状态',
                log_status: 'ok',
                source: 'manual',
                summary: '复活账号: AlphaUser',
                detail: '人工清除禁用、冷却与熔断状态',
                succeeded: 1,
            },
        ],
    });
    globalThis.renderEditorialStage(false);
    const stateListHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(stateListHtml, /账号状态/);
    assert.match(stateListHtml, /已隔离/);
    assert.match(stateListHtml, /正常/);

    globalThis.WBState.selectedLogId = 'ops-state-err';
    globalThis.renderEditorialStage(false);
    const stateDetHtml = dom.$('editorial-stage-body').innerHTML;
    assert.match(stateDetHtml, /12153 session dead/);
    assert.match(stateDetHtml, /AlphaUser/);
});

test('03 activity detail shows streak bonus +N credits and keeps four columns', () => {
    globalThis.WBState.currentChapter = 'tasks';
    globalThis.WBState.tasks.selectedStepCode = null;
    globalThis.syncMaintenanceData({
        running: false,
        paused: false,
        today_credits_gained: 250,
        steps: [
            { name: 'token', state: 'done', total: 1, completed: 1, skipped: 0, failed: 0, accounts: [] },
            { name: 'checkin', state: 'done', total: 1, completed: 1, skipped: 0, failed: 0, accounts: [] },
            {
                name: 'activity',
                state: 'done',
                display_state: 'done',
                total: 1,
                completed: 1,
                skipped: 0,
                failed: 0,
                credits_gained: 250,
                accounts: [{
                    uid: 'u-activity-detail',
                    state: 'done',
                    message: '活跃已上报 · 连登 7 天 · 礼包+100 · 兑换 7d (+250)',
                    credits_delta: 250
                }]
            },
            { name: 'travel', state: 'done', total: 1, completed: 1, skipped: 0, failed: 0, accounts: [] },
            { name: 'blackcat', state: 'done', total: 1, completed: 1, skipped: 0, failed: 0, accounts: [] }
        ]
    });
    assert.equal(globalThis.WBState.tasks.todayCreditsGained, 250);

    globalThis.WBState.tasks.selectedStepCode = '03';
    globalThis.renderEditorialStage(false);
    const html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /03 每日活跃上报/);
    assert.match(html, /grid-template-columns: minmax\(84px, 100px\) 34px minmax\(0, 1fr\) 62px;/);
    assert.match(html, /title="活跃已上报 · 连登 7 天 · 礼包\+100 · 兑换 7d \(\+250\)">已上报 · 连登 7 天 · 礼包\+100 · 兑换 7d<\/span>/);
    assert.match(html, /tone-forced[^>]*>\+250<\/span>/);
});
