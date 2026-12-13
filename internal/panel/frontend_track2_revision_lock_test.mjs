import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const src = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const flush = () => new Promise(resolve => setImmediate(resolve));

function between(startMarker, endMarker) {
    const start = src.indexOf(startMarker);
    assert.notEqual(start, -1, 'missing source marker: ' + startMarker);
    const end = src.indexOf(endMarker, start);
    assert.ok(end > start, 'missing end marker: ' + endMarker);
    return src.slice(start, end);
}

function runSource(source, expression, globals = {}) {
    const context = vm.createContext({ console, ...globals });
    vm.runInContext(source + '\n;globalThis.__result = (' + expression + ');', context);
    return { context, result: context.__result };
}

function element(id = '') {
    const classes = new Set();
    return {
        id,
        value: '',
        disabled: false,
        textContent: '',
        className: '',
        tagName: 'INPUT',
        dataset: {},
        attributes: new Map(),
        listeners: new Map(),
        classList: {
            add: (...values) => values.forEach(value => classes.add(value)),
            remove: (...values) => values.forEach(value => classes.delete(value)),
            contains: value => classes.has(value),
            toggle(value, on) { const yes = on ?? !classes.has(value); yes ? classes.add(value) : classes.delete(value); return yes; }
        },
        style: {
            properties: new Map(),
            setProperty(name, value) { this.properties.set(name, String(value)); },
            getPropertyValue(name) { return this.properties.get(name) || ''; },
            removeProperty(name) { this.properties.delete(name); }
        },
        setAttribute(name, value) { this.attributes.set(name, String(value)); },
        removeAttribute(name) { this.attributes.delete(name); },
        getAttribute(name) { return this.attributes.has(name) ? this.attributes.get(name) : null; },
        addEventListener(name, fn) { if (!this.listeners.has(name)) this.listeners.set(name, []); this.listeners.get(name).push(fn); },
        async fire(name, event = {}) { for (const fn of this.listeners.get(name) || []) await fn(event); },
        querySelector() { return null; },
        closest() { return this; },
        focus() {},
        blur() {}
    };
}

test('login immediately locks the submit button and input events never reset isAuthenticating', async () => {
    const button = element('btn-enter-system');
    button.tagName = 'BUTTON';
    button.textContent = '[ ACCESS WORKSPACE ]';
    const input = element('input-access-key');
    const hint = element('password-hint');
    const container = element('password-container');
    const nodes = {
        'btn-enter-system': button,
        'input-access-key': input,
        'password-hint': hint,
        'password-container': container
    };
    const timers = [];
    let loginCalls = 0;
    let resolveLogin;
    const contextGlobals = {
        window: { csrfToken: '' },
        document: { getElementById: id => nodes[id] || element(id) },
        AbortSignal,
        setTimeout: (fn, ms) => { timers.push({ fn, ms }); return timers.length; },
        clearTimeout: () => {},
        Date,
        Math,
        JSON,
        URL,
        localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
        soundscape: {
            releasePreparedAudio() {},
            triggerErrorSound() {},
            stopLoginAudio() {},
            prepareMediaGesture() {},
            initForLogin() {},
            customAudio: null,
            ctx: null
        },
        startAppropriateLoginSoundtrack() {},
        btnEnterSystem: button,
        loadAuthenticatedMusic: async () => {},
        loadAuthenticatedPanelData: async () => {},
        enterMainExperience() {},
        updateEditorialKeyFigures() {},
        renderEditorialStage() {},
        notifyEditorialStatus() {},
        WBState: { accountSubmode: null, customization: {} },
        pageTransition: { state: 'IN_PAGE' },
        fetch: async () => {
            loginCalls++;
            return new Promise(resolve => { resolveLogin = resolve; });
        }
    };
    const source = between('        let isAuthenticating = false;', '        /* =========================================================================');
    const { result: submit } = runSource(source, 'submitPasswordAndEnter', contextGlobals);

    input.value = 'secret';
    const first = submit(false);
    assert.equal(loginCalls, 1);
    assert.equal(button.disabled, false);
    assert.equal(button.getAttribute('aria-busy'), 'true');
    assert.equal(button.textContent, '[ ACCESS WORKSPACE ]');

    await input.fire('input');
    await submit(false);
    assert.equal(loginCalls, 1, 'repeat submit must be blocked while authenticating');
    assert.equal(button.disabled, false);
    assert.equal(button.getAttribute('aria-busy'), 'true');

    resolveLogin({ status: 401, ok: false, json: async () => ({}) });
    await first;
    await flush();
    assert.equal(loginCalls, 1);
    assert.equal(button.disabled, false);
    assert.equal(button.getAttribute('aria-busy'), null);
    assert.match(src, /opacity 380ms cubic-bezier\(0\.16, 1, 0\.3, 1\), transform 380ms/);
    assert.match(src, /\}, 420\);/);
    assert.match(src, /\}, 640\);/);
});

test('authenticated bootstrap skips session and starts all panel reads concurrently', async () => {
    const calls = [];
    const resolvers = [];
    const source = between('        async function loadAuthenticatedPanelData() {', '        // 核心规范');
    const { result: load } = runSource(source, 'loadAuthenticatedPanelData', {
        IS_PROD_ENV: true,
        authTransitionEpoch: 0,
        csrfToken: 'csrf-from-login',
        WBState: {},
        safeApiFetch: url => new Promise(resolve => {
            calls.push(url);
            resolvers.push(() => resolve({}));
        }),
        syncOverviewData() {}, syncPreferencesData() {}, syncEgressData() {}, syncEgressMatrixData() {},
        syncPackagesData() {}, syncLogsData() {}, syncUsageData() {}, syncMaintenanceData() {},
        syncTaskScheduleData() {}, syncSubscriptionsData() {}, syncModelsData() {},
        rememberApiRevision() {}, applyCustomizationSnapshot() {}, syncMobileData() {}
    });
    const pending = load();
    assert.equal(calls.length, 14, 'all panel reads should be issued before waiting');
    assert.ok(!calls.includes('/auth/session'), 'login CSRF must not trigger a redundant session request');
    for (const path of ['/panel/api/preferences', '/panel/api/maintenance/status', '/panel/api/tasks/schedule', '/panel/api/meta/subscriptions', '/panel/api/mobile/status']) {
        assert.ok(calls.includes(path), 'missing concurrent read: ' + path);
    }
    resolvers.forEach(resolve => resolve());
    await pending;
});

test('refresh, account toggle and bind consume one response without redundant GETs', async () => {
    const refreshCalls = [];
    const refreshSource = between('        async function syncLocalPanelData() {', "        document.getElementById('btn-refresh-all')");
    const finishStates = [];
    const { result: refresh } = runSource(refreshSource, 'syncLocalPanelData', {
        IS_PROD_ENV: true,
        feedbackTarget: null,
        beginActionFeedback: () => { const finish = state => finishStates.push(state); finish.locked = false; return finish; },
        soundscape: { triggerTileNote() {} },
        safeApiFetch: async (url, options) => {
            refreshCalls.push([url, options]);
            return {
                ok: true,
                components: {},
                snapshot: { overview: { accounts: [] }, nodes: { nodes: [] }, packages: { accounts: [] }, logs: {}, usage: {} }
            };
        },
        syncOverviewData() {}, syncEgressData() {}, syncPackagesData() {}, syncLogsData() {}, syncUsageData() {},
        notifyEditorialStatus() {}, renderEditorialStage() {}, pageTransition: { state: 'IN_PAGE' }
    });
    await refresh();
    assert.deepEqual(refreshCalls.map(call => call[0]), ['/panel/api/refresh']);
    assert.equal(refreshCalls[0][1].method, 'POST');
    assert.equal(finishStates.at(-1), 'success');

    const toggleCalls = [];
    const state = { accounts: [{ uid: 'a', name: 'A', manualOn: true, state: 'HEALTHY' }], nodes: [] };
    let applied = 0;
    const toggleSource = between('            window.toggleAccountManual = async (uid, el = feedbackTarget) => {', '            window.bindAccountEgress = async (uid, nodeName) => {');
    const { context: toggleContext } = runSource(toggleSource, 'null', {
        window: {}, WBState: state, feedbackTarget: null, revisionConflictEpoch: 0,
        beginActionFeedback: () => { const finish = () => {}; finish.locked = false; return finish; },
        safeApiFetch: async (url, options) => { toggleCalls.push([url, options]); return {ok:true, account:{uid:'a', manual_disabled:true, revision:2}, overview:{accounts:[]}, nodes:{nodes:[]}}; },
        applyAccountMutationSnapshot: () => { applied++; return true; },
        syncOverviewData() {}, syncEgressData() {}, renderEditorialStage() {},
        notifyEditorialStatus() {}, encodeURIComponent, isRawLowBalance: () => false
    });
    await toggleContext.window.toggleAccountManual('a');
    assert.deepEqual(toggleCalls.map(call => call[0]), ['/panel/api/accounts/a/toggle_disabled']);
    assert.equal(applied, 1);

});

test('account toggle falls back to overview and nodes only when the response snapshot is absent', async () => {
    const calls = [];
    const state = { accounts: [{ uid: 'a', name: 'A', manualOn: true, state: 'HEALTHY' }], nodes: [] };
    const source = between('            window.toggleAccountManual = async (uid, el = feedbackTarget) => {', '            window.bindAccountEgress = async (uid, nodeName) => {');
    const { result: toggle } = runSource(source, 'window.toggleAccountManual', {
        window: {}, WBState: state, feedbackTarget: null, revisionConflictEpoch: 0,
        beginActionFeedback: () => { const finish = () => {}; finish.locked = false; return finish; },
        safeApiFetch: async url => {
            calls.push(url);
            if (url.endsWith('/toggle_disabled')) return { ok: true };
            if (url === '/panel/api/overview') return { accounts: [{ uid: 'a', revision: 4 }] };
            if (url === '/panel/api/meta/nodes') return { nodes: [{ id: 'n1', name: 'N1' }] };
            return null;
        },
        applyAccountMutationSnapshot: () => false,
        syncOverviewData: data => { state.overview = data; },
        syncEgressData: data => { state.nodes = data.nodes; },
        renderEditorialStage() {}, notifyEditorialStatus() {}, encodeURIComponent, isRawLowBalance: () => false
    });
    await toggle('a');
    assert.deepEqual(calls, ['/panel/api/accounts/a/toggle_disabled', '/panel/api/overview', '/panel/api/meta/nodes']);
    assert.equal(state.overview.accounts[0].revision, 4);
    assert.equal(state.nodes[0].id, 'n1');
});

test('bind and active subscription refresh consume their returned inventory without extra reads', async () => {
    const calls = [];
    const state = {
        accounts: [{ uid: 'a', name: 'A', egressNodeId: 'n1' }],
        nodes: [{ id: 'n1', name: 'N1', timeout: false, status: 'ok' }],
        subscriptions: [{ id: 's1' }],
        activeSubId: 's1',
        egressTab: 'SUBS',
        _egressRefreshing: false
    };
    const bindSource = between('            window.bindAccountEgress = async (uid, nodeName) => {', '            window.switchLoginRealm = (realm) => {');
    const { result: bind } = runSource(bindSource, 'window.bindAccountEgress', {
        window: {}, WBState: state, feedbackTarget: null, revisionConflictEpoch: 0,
        beginActionFeedback: () => { const finish = () => {}; finish.locked = false; return finish; },
        isEgressNodeUnavailable: () => false,
        safeApiFetch: async (url, options) => {
            calls.push([url, options]);
            return { ok: true, nodes: { nodes: [{ id: 'n1', name: 'N1', binding_count: 1 }], bindings: [{ uid: 'a', node: 'n1' }] }, egress: { warnings: [] } };
        },
        applyMetaInventory: () => { state.metaApplied = true; },
        syncEgressData() {}, syncEgressMatrixData() {},
        renderEditorialStage() {}, notifyEditorialStatus() {}, formatEgressErrorMessage: value => value,
        encodeURIComponent, Promise, setTimeout
    });
    await bind('a', 'n1');
    assert.deepEqual(calls.map(call => call[0]), ['/panel/api/meta/accounts/a/bind']);
    assert.equal(state.metaApplied, true);

    calls.length = 0;
    const refreshSource = between('        async function refreshEgressView(nodeID = null) {', '        function handleViewportScaleSync() {');
    const { result: refresh } = runSource(refreshSource, 'refreshEgressView', {
        WBState: state, revisionConflictEpoch: 0,
        setPreviewFrameState() {},
        beginActionFeedback: () => { const finish = () => {}; finish.rebind = () => {}; finish.locked = false; return finish; },
        safeApiFetch: async (url, options) => {
            calls.push([url, options]);
            return { ok: true, subscriptions: [{ id: 's1' }], nodes: { nodes: [] }, failed: 0, results: [{ result: { nodes: 2 } }] };
        },
        applyMetaInventory: () => { state.metaApplied = true; },
        notifyEditorialStatus() {}, renderEditorialStage() {}, Promise, setTimeout
    });
    await refresh();
    assert.deepEqual(calls.map(call => call[0]), ['/panel/api/meta/subscriptions']);
    assert.deepEqual(JSON.parse(calls[0][1].body), { action: 'refresh', id: 's1' });
    assert.ok(!calls.some(call => call[0] === '/panel/api/meta/nodes'));
});

test('node probe first poll is 250ms and final nodes come from the status payload', async () => {
    const calls = [];
    const delays = [];
    const state = {
        nodes: [{ id: 'n1', name: 'N1', status: 'untested', timeout: false, bindingCount: 0, activeAccountBindingCount: 0, systemDefaultBound: false }],
        accounts: [],
        egressTab: 'NODES',
        _egressRefreshing: false
    };
    const source = between('        async function refreshEgressView(nodeID = null) {', '        function handleViewportScaleSync() {');
    const { result: refresh } = runSource(source, 'refreshEgressView', {
        WBState: state,
        setPreviewFrameState() {},
        beginActionFeedback: () => { const finish = () => {}; finish.rebind = () => {}; finish.locked = false; return finish; },
        safeApiFetch: async (url, options = {}) => {
            calls.push([url, options.method || 'GET']);
            if (options.method === 'POST') return { id: 'job', running: true };
            return { id: 'job', running: false, completed: 1, failed: 0, total: 1, nodes: [{ id: 'n1', name: 'N1', status: 'ok', delay_ms: 44, binding_count: 0 }] };
        },
        syncEgressData: data => { state.nodes = data.nodes.map(node => ({ ...node, timeout: node.status === 'timeout' })); },
        notifyEditorialStatus() {}, renderEditorialStage() {},
        setTimeout: (fn, ms) => { delays.push(ms); fn(); return delays.length; },
        Promise
    });
    await refresh('n1');
    assert.deepEqual(delays, [250]);
    assert.deepEqual(calls, [['/panel/api/meta/tests', 'POST'], ['/panel/api/meta/tests', 'GET']]);
    assert.ok(!calls.some(call => call[0] === '/panel/api/meta/nodes'));
    assert.equal(state.nodes[0].delay_ms, 44);
});

test('in-flight action keys lock the same entity for 0ms and release after completion', () => {
    const source = between('        let feedbackTarget = null;', '        window.setPreviewFrameState = setPreviewFrameState;');
    const timers = [];
    const { result: begin } = runSource(source, 'beginActionFeedback', {
        document: { addEventListener() {}, querySelectorAll: () => [] },
        setPreviewFrameState() {},
        setTimeout: fn => { timers.push(fn); return timers.length; },
        inFlightActionKeys: new Set(),
        feedbackTarget: null
    });
    const button = element('toggle');
    button.tagName = 'BUTTON';
    button.dataset = { action: 'toggle-account' };
    const first = begin(button, null, 'account:a:toggle');
    assert.equal(first.locked, false);
    assert.equal(button.disabled, true);
    assert.equal(button.getAttribute('aria-busy'), 'true');
    const second = begin(button, null, 'account:a:toggle');
    assert.equal(second.locked, true);
    first('success');
    assert.equal(button.disabled, false);
    assert.equal(button.getAttribute('aria-busy'), null);
    const third = begin(button, null, 'account:a:toggle');
    assert.equal(third.locked, false);
});

test('409 revision_conflict applies server latest, records revisions and never overwrites them', async () => {
    const state = {
        revisions: { config: 0, preferences: 0, schedule: 0, defaultEgress: 0, customization: 0, music: 0, modelPolicy: 0, accounts: {} },
        configThreshold: 5,
        tasks: { scheduleEnabled: true },
        customization: { sloganList: [], activeSloganId: '', randomMotto: false, activeTheme: 'overcast' },
        accounts: [{ uid: 'a', manualOn: true, state: 'HEALTHY', revision: 3 }],
        nodes: []
    };
    const notices = [];
    const requestBodies = [];
    const scheduleVisual = [];
    let renderCount = 0;
    let nextResponse = null;
    const source = between('        const REVISION_CONFLICT_MESSAGE', '        function syncSubscriptionsData(payload) {');
    const { context } = runSource(source, 'null', {
        window: { WBState: state, csrfToken: '' },
        WBState: state,
        localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
        IS_PROD_ENV: true,
        csrfToken: 'csrf',
        AbortController,
        setTimeout,
        clearTimeout,
        fetch: async (_url, options) => {
            requestBodies.push(JSON.parse(options.body || '{}'));
            const response = typeof nextResponse === 'function' ? nextResponse() : nextResponse;
            return { status: response.status, ok: response.ok, json: async () => response.body };
        },
        document: { getElementById: () => null },
        soundscape: null,
        syncOverviewData() {},
        syncEgressData() {},
        applyMusicState() {},
        updateTaskScheduleVisual: enabled => scheduleVisual.push(enabled),
        updateEditorialKeyFigures() {},
        renderEditorialStage: () => { renderCount++; },
        notifyEditorialStatus: message => notices.push(message)
    });
    context.rememberApiRevision('preferences', 7);
    nextResponse = { status: 409, ok: false, body: { code: 'revision_conflict', revision: 8, latest: { credit_guard_low: 42, revision: 8 } } };
    const conflictResult = await context.safeApiFetch('/panel/api/preferences', { method: 'POST', body: JSON.stringify({ credit_guard_low: 5 }) }, 3000, true);
    assert.equal(conflictResult.code, 'revision_conflict');
    assert.equal(requestBodies[0].expected_revision, 7);
    assert.equal(state.configThreshold, 42);
    assert.equal(state.revisions.preferences, 8);
    assert.equal(notices.at(-1), '数据已被另一设备更新，已自动同步最新状态，请确认后重试');
    assert.ok(renderCount >= 1);

    nextResponse = { status: 200, ok: true, body: { ok: true, revision: 9 } };
    await context.safeApiFetch('/panel/api/preferences', { method: 'POST', body: JSON.stringify({ credit_guard_low: 43 }) });
    assert.equal(requestBodies[1].expected_revision, 8, 'next write must use the revision learned from 409');
    assert.equal(state.revisions.preferences, 9);

    state.revisions.accounts.a = 3;
    nextResponse = {
        status: 409,
        ok: false,
        body: {
            code: 'revision_conflict',
            revision: 4,
            latest: {
                account: { uid: 'a', manual_disabled: true, blocked: false, cooling: false, revision: 4 },
                overview: { accounts: [{ uid: 'a', manual_disabled: true, revision: 4 }] },
                nodes: { nodes: [{ id: 'n1', name: 'N1' }], bindings: [] }
            }
        }
    };
    await context.safeApiFetch('/panel/api/accounts/a/toggle_disabled', { method: 'POST', body: JSON.stringify({ disabled: true }) }, 3000, true);
    assert.equal(requestBodies[2].expected_revision, 3);
    assert.equal(state.accounts[0].manualOn, false);
    assert.equal(state.revisions.accounts.a, 4);

    state.revisions.schedule = 2;
    nextResponse = { status: 409, ok: false, body: { code: 'revision_conflict', revision: 3, latest: { schedules: { checkin_enabled: true, travel_enabled: false, activity_enabled: true, keepalive_enabled: true } } } };
    await context.safeApiFetch('/panel/api/tasks/schedule', { method: 'POST', body: JSON.stringify({ enabled: true }) }, 3000, true);
    assert.equal(requestBodies[3].expected_revision, 2);
    assert.equal(scheduleVisual.at(-1), false);
    assert.equal(state.revisions.schedule, 3);

    state.revisions.config = 0;
    nextResponse = { status: 200, ok: true, body: { ok: true } };
    await context.safeApiFetch('/panel/api/config', { method: 'POST', body: JSON.stringify({ panel: { theme: 'auto' } }) });
    assert.equal(requestBodies.at(-1).expected_revision, undefined, 'old backends without revisions must keep working');
});

test('bulk operation 409 responses use clear Chinese messages', async () => {
    const notices = [];
    const state = { revisions: { config: 0, preferences: 0, schedule: 0, defaultEgress: 0, customization: 0, music: 0, modelPolicy: 0, accounts: {} } };
    const source = between('        const REVISION_CONFLICT_MESSAGE', '        function resolveAccountDisplayName(');
    const { result: safeApiFetch } = runSource(source, 'safeApiFetch', {
        window: { WBState: state, csrfToken: '' },
        localStorage: { getItem: () => null },
        IS_PROD_ENV: true,
        csrfToken: '',
        AbortController,
        setTimeout,
        clearTimeout,
        fetch: async () => ({ status: 409, ok: false, json: async () => ({ code: 'operation_in_progress' }) }),
        notifyEditorialStatus: message => notices.push(message),
        renderEditorialStage() {},
        syncOverviewData() {}, syncEgressData() {}, applyMusicState() {}, updateTaskScheduleVisual() {}, updateEditorialKeyFigures() {}
    });
    await safeApiFetch('/panel/api/checkin_all', { method: 'POST' }, 3000, true);
    await safeApiFetch('/panel/api/travel_all', { method: 'POST' }, 3000, true);
    await safeApiFetch('/panel/api/activity_all', { method: 'POST' }, 3000, true);
    assert.match(notices[0], /一键签到正在执行中/);
    assert.match(notices[1], /一键旅行状态刷新正在执行中/);
    assert.match(notices[2], /一键活跃上报正在执行中/);
});

test('memory and slogan write failures restore the previous local snapshot', async () => {
    const memoryState = {
        systemSettingsTab: 'memory',
        configMemory: { maxBodyMb: 16, maxConcurrent: 4, minDiskFreeGb: 1.5, queueTimeoutSec: 60 },
        accounts: []
    };
    const values = { maxMb: element(), maxConc: element(), disk: element(), timeout: element() };
    values.maxMb.value = '32'; values.maxConc.value = '8'; values.disk.value = '2'; values.timeout.value = '90';
    for (const input of Object.values(values)) input.dataset.baseline = input.value;
    const notices = [];
    let reloads = 0;
    const memoryStart = src.indexOf("if (WBState.systemSettingsTab === 'memory') {\n                    const elMb");
    const memoryEnd = src.indexOf("const elOld = document.getElementById('cfg-old-pwd');", memoryStart);
    assert.ok(memoryStart > 0 && memoryEnd > memoryStart, 'missing memory settings branch');
    const memorySource = src.slice(memoryStart, memoryEnd);
    const memoryRun = 'async function __runMemory() {\n' + memorySource + '\n}';
    const { result: runMemory } = runSource(memoryRun, '__runMemory', {
        WBState: memoryState,
        IS_PROD_ENV: true,
        document: {
            getElementById: id => ({
                'cfg-max-body-mb': values.maxMb,
                'cfg-max-concurrent': values.maxConc,
                'cfg-min-disk-free-gb': values.disk,
                'cfg-queue-timeout-sec': values.timeout,
                'btn-page-chord': element()
            })[id] || null
        },
        safeApiFetch: async () => null,
        beginActionFeedback: () => { const finish = () => {}; finish.locked = false; return finish; },
        revisionConflictEpoch: 0,
        setPreviewFrameState() {},
        notifyEditorialStatus: message => notices.push(message),
        loadAuthenticatedPanelData: async () => { reloads++; },
        renderEditorialStage() {},
        updateEditorialKeyFigures() {},
        localStorage: { setItem() {} },
        setTimeout: fn => { fn(); return 1; },
        Promise
    });
    await runMemory();
    await flush();
    await flush();
    await flush();
    assert.equal(memoryState.configMemory.maxBodyMb, 16);
    assert.equal(values.maxMb.value, '16');
    assert.equal(values.maxConc.value, '4');
    assert.equal(reloads, 1);
    assert.match(notices.at(-1), /已恢复原值|重新同步/);

    const sloganState = {
        customization: {
            sloganList: [{ id: 'a', name: 'A', text: 'A' }, { id: 'b', name: 'B', text: 'B' }],
            activeSloganId: 'a',
            randomMotto: false,
            activeTheme: 'overcast',
            randomTheme: false
        }
    };
    const sloganNotices = [];
    const sloganSource = between('        function customizationSnapshot() {', '        function cycleCustomTheme() {');
    const { result: selectSlogan } = runSource(sloganSource, 'selectCustomSlogan', {
        WBState: sloganState,
        IS_PROD_ENV: true,
        feedbackTarget: null,
        safeApiFetch: async () => null,
        beginActionFeedback: () => { const finish = () => {}; finish.locked = false; return finish; },
        revisionConflictEpoch: 0,
        notifyEditorialStatus: message => sloganNotices.push(message),
        renderEditorialStage() {}, syncDynamicBottomButtons() {}, updateEditorialKeyFigures() {},
        applyCurrentMottoToHome() {}, switchWeatherTheme() {},
        soundscape: { triggerTileNote() {} },
        loadAuthenticatedPanelData: async () => {},
        setPreviewFrameState() {},
        localStorage: { setItem() {}, getItem: () => null },
        setTimeout,
        Promise
    });
    selectSlogan('b');
    await flush();
    await flush();
    assert.equal(sloganState.customization.activeSloganId, 'a', 'failed save must restore the prior slogan');
    assert.match(sloganNotices.at(-1), /已恢复原值/);
});
