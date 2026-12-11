import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import { setupDOM } from './frontend_helpers_test.mjs';
import { handleDataAction } from './assets/editorial-events.js';

test('login progress bar stays strictly monotonic across backend failure and retry', () => {
    const src = fs.readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
    const start = src.indexOf('        function startStrictLoadingSequence() {');
    const end = src.indexOf("\n        const btnEnterSystem = document.getElementById('btn-enter-system');", start);
    assert.ok(start >= 0 && end > start, 'startStrictLoadingSequence slice must be found');

    let nowMs = 0;
    const rafQueue = [];
    const timerQueue = [];
    const renderedBeforeRewind = [];
    const renderedDuringRewind = [];
    const statusHistory = [];
    let preloadCalls = 0;
    let soundtrackStarted = 0;
    let passwordStateChecked = 0;

    const progressBarEl = { style: { width: '0%' } };
    const statusEl = { textContent: '[ LOADING ASSETS ]' };
    const counterBox = { style: { opacity: '1' }, classList: { add() {}, remove() {} } };
    const promptBox = { style: { opacity: '0' }, classList: { add() {}, remove() {} } };
    const accessKeyInput = { focus() {} };

    const context = {
        performance: { now: () => nowMs },
        requestAnimationFrame: (fn) => { rafQueue.push(fn); return rafQueue.length; },
        setTimeout: (fn, ms) => { timerQueue.push({ fn, ms, runAt: nowMs + ms }); return timerQueue.length; },
        document: {
            getElementById: (id) => ({
                'loading-status': statusEl,
                'mini-progress-bar': progressBarEl,
                'counter-box': counterBox,
                'prompt-box': promptBox,
                'input-access-key': accessKeyInput,
                'btn-enter-system': {}
            })[id] || null
        },
        WBState: { customization: { musicList: [], sloganList: [] } },
        MAX_LOADING_WAIT_MS: 6000,
        currentProgressValue: 0,
        backendPreloadFinished: false,
        backendPreloadSuccess: false,
        soundscape: { initForLogin() {}, customAudio: null, ctx: null, _loginTrackStarted: false },
        safeApiFetch: async () => null,
        triggerBackendPreload: () => { preloadCalls++; },
        renderCounterValue: (val) => {
            if (soundtrackStarted > 0) renderedDuringRewind.push(val);
            else renderedBeforeRewind.push(val);
        },
        scrambleText: (el, text) => {
            if (el) el.textContent = text;
            statusHistory.push(text);
        },
        startAppropriateLoginSoundtrack: () => { soundtrackStarted++; },
        checkPasswordSessionInitialState: () => { passwordStateChecked++; },
        Promise,
        Math
    };

    vm.runInNewContext(src.slice(start, end) + '\nstartStrictLoadingSequence();', context);
    assert.equal(preloadCalls, 1);

    const observedProgress = [];
    const observedWidths = [];
    const stepFrame = (nextMs) => {
        nowMs = nextMs;
        for (let i = 0; i < timerQueue.length; i++) {
            const t = timerQueue[i];
            if (!t.done && t.runAt <= nowMs) {
                t.done = true;
                t.fn();
            }
        }
        const cb = rafQueue.shift();
        if (cb) cb(nowMs);
        if (soundtrackStarted === 0) {
            observedProgress.push(context.currentProgressValue);
            observedWidths.push(parseInt(progressBarEl.style.width, 10));
        }
    };

    // 1. Fast rise to 69%
    stepFrame(225);
    stepFrame(450);
    // 2. Enter SYNC_WAIT_BACKEND, then backend preload fails
    stepFrame(500);
    context.backendPreloadFinished = true;
    context.backendPreloadSuccess = false;
    stepFrame(550); // transitions SYNC_WAIT_BACKEND -> BACKEND_RETRY_WAIT
    stepFrame(600); // BACKEND_RETRY_WAIT frame holds at 98%
    assert.equal(context.currentProgressValue, 98);
    assert.equal(progressBarEl.style.width, '98%');

    // 3. After 1200ms backoff -> BACKEND_RETRY_WAIT transitions back to SYNC_WAIT_BACKEND and resets awaitStartTime
    stepFrame(1850);
    assert.equal(preloadCalls, 2);
    // 4. Subsequent frames in SYNC_WAIT_BACKEND MUST NOT drop from 98% back to 69%
    stepFrame(1866);
    stepFrame(2200);
    stepFrame(3500);
    assert.equal(context.currentProgressValue, 98);
    assert.equal(progressBarEl.style.width, '98%');

    // 5. Simulate wait timeout (>= MAX_LOADING_WAIT_MS = 6000ms after retry at 1850ms -> 7900ms) triggering another retry
    stepFrame(7900);
    assert.equal(statusEl.textContent, '[ RETRYING BACKEND ]');
    stepFrame(7950); // BACKEND_RETRY_WAIT frame
    stepFrame(9200); // 1300ms elapsed (< 2400ms exponential backoff), no premature retry
    assert.equal(preloadCalls, 2);
    stepFrame(10350); // 2450ms elapsed (>= 2400ms backoff) -> retry #2 fires
    assert.equal(preloadCalls, 3);
    stepFrame(10366);
    assert.equal(context.currentProgressValue, 98);

    // 6. Verify strict monotonicity across every pre-rewind sample and counter render
    for (let i = 1; i < observedProgress.length; i++) {
        assert.ok(observedProgress[i] >= observedProgress[i - 1],
            `progress regressed: ${observedProgress[i - 1]} -> ${observedProgress[i]}`);
        assert.ok(observedWidths[i] >= observedWidths[i - 1],
            `width regressed: ${observedWidths[i - 1]} -> ${observedWidths[i]}`);
    }
    for (let i = 1; i < renderedBeforeRewind.length; i++) {
        assert.ok(renderedBeforeRewind[i] >= renderedBeforeRewind[i - 1],
            `counter display regressed: ${renderedBeforeRewind[i - 1]} -> ${renderedBeforeRewind[i]}`);
    }
    assert.ok(!renderedBeforeRewind.slice(renderedBeforeRewind.indexOf(98)).some(v => v < 98));

    // 7. Backend succeeds -> BURST_TO_100 -> REWIND_TO_0 works untouched
    context.backendPreloadFinished = true;
    context.backendPreloadSuccess = true;
    stepFrame(10450); // triggers BURST_TO_100
    stepFrame(10750); // completes 100% and schedules REWIND_TO_0
    assert.equal(context.currentProgressValue, 100);
    assert.equal(progressBarEl.style.width, '100%');

    stepFrame(10950); // fires 180ms rewind timer and starts REWIND_TO_0
    stepFrame(11200);
    stepFrame(11550); // finishes rewind
    assert.ok(soundtrackStarted > 0);
    assert.ok(renderedDuringRewind.includes(0));
    stepFrame(11850); // fires 240ms DONE timer -> focuses input
    assert.equal(passwordStateChecked, 1);
});

test('account node picker provides timeout click feedback, quick refresh buttons, and 409 busy/timeout handling', async () => {
    const dom = setupDOM();
    dom.Element.prototype.getContext = () => ({
        fillRect() {}, clearRect() {}, beginPath() {}, stroke() {}, fill() {},
        moveTo() {}, lineTo() {}, arc() {}, save() {}, restore() {},
        setTransform() {}, resetTransform() {}, scale() {}, translate() {},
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
    globalThis.csrfToken = 'fixture-csrf';

    const calls = [];
    let bindMode = 'ok';
    let confirmPrompts = 0;
    globalThis.confirm = () => {
        confirmPrompts++;
        return true;
    };

    globalThis.fetch = async (url, options = {}) => {
        calls.push({ url, options });
        if (url.endsWith('/meta/accounts/acct-1/bind')) {
            const payload = JSON.parse(options.body || '{}');
            if (bindMode === 'busy') {
                return { status: 409, ok: false, json: async () => ({ ok: false, error: 'meta core is busy' }) };
            }
            if (bindMode === 'speedtest') {
                return { status: 409, ok: false, json: async () => ({ ok: false, error: 'node speedtest running: meta operation already running' }) };
            }
            if (bindMode === 'timeout') {
                return { status: 409, ok: false, json: async () => ({ error: 'node timed out; test it again before binding' }) };
            }
            if (bindMode === 'conflict' && !payload.force) {
                return {
                    status: 409,
                    ok: false,
                    json: async () => ({
                        error: 'node already bound to another account',
                        code: 'node_already_bound',
                        node: 'ok-1',
                        conflict_uids: ['acct-2']
                    })
                };
            }
            return { status: 200, ok: true, json: async () => ({ ok: true }) };
        }
        if (url.endsWith('/meta/nodes')) {
            return {
                status: 200,
                ok: true,
                json: async () => ({
                    nodes: [
                        { id: 'ok-1', name: 'HK-OK', provider: 'sub-1', status: 'ok', delay_ms: 42 },
                        { id: 'dead-1', name: 'JP-TIMEOUT', provider: 'sub-1', status: 'timeout', delay_ms: 0 },
                        { id: 'err-1', name: 'SG-ERR', provider: 'sub-1', status: 'error', delay_ms: 0 }
                    ],
                    bindings: []
                })
            };
        }
        if (url.endsWith('/meta/subscriptions') && !options.method) {
            return { status: 200, ok: true, json: async () => ({ subscriptions: [{ id: 'sub-1', name: 'SubA', enabled: true, has_url: true }] }) };
        }
        if (url.endsWith('/meta/subscriptions') && options.method === 'POST') {
            return { status: 200, ok: true, json: async () => ({ ok: true }) };
        }
        if (url.endsWith('/meta/tests')) {
            return { status: 200, ok: true, json: async () => ({ id: 'job-1', running: false, total: 3, completed: 3, failed: 2 }) };
        }
        if (url.endsWith('/panel/api/egress')) {
            return { status: 200, ok: true, json: async () => ({ accounts: [], groups: [], warnings: [] }) };
        }
        if (url.endsWith('/customization')) return { status: 200, ok: true, json: async () => null };
        return { status: 200, ok: true, json: async () => ({ ok: true }) };
    };

    const mod = await import('./assets/geometric.js');
    mod.bootGeometricRuntime();

    const state = globalThis.WBState;
    state.currentChapter = 'accounts';
    state.selectedAccountUid = 'acct-1';
    state.selectingSystemDefault = false;
    state.accountNodePage = 0;
    state.frozenAccountNodeIds = null;
    state.accounts = [
        { uid: 'acct-1', name: 'AccOne', region: 'CN', state: 'HEALTHY', manualOn: true, balance: 100, quota: 100, egress: '—', egressNodeId: '' },
        { uid: 'acct-2', name: 'AccTwo', region: 'GLOBAL', state: 'HEALTHY', manualOn: true, balance: 100, quota: 100, egress: 'HK-OK', egressNodeId: 'ok-1' }
    ];
    state.nodes = [
        { id: 'ok-1', name: 'HK-OK', subId: 'sub-1', ping: 42, status: 'ok', timeout: false },
        { id: 'dead-1', name: 'JP-TIMEOUT', subId: 'sub-1', ping: 0, status: 'timeout', timeout: true },
        { id: 'err-1', name: 'SG-ERR', subId: 'sub-1', ping: 0, status: 'error', timeout: false }
    ];
    state.subscriptions = [{ id: 'sub-1', name: 'SubA', ageHours: 1 }];

    const flushStatusText = () => {
        for (let i = 0; i < 20; i++) {
            for (const fn of [...dom.intervals.values()]) fn();
        }
        return dom.$('editorial-status-line').textContent;
    };

    globalThis.renderEditorialStage(false);
    const markup = dom.$('editorial-stage-body').innerHTML;

    // Header legend & quick actions (<800ms, >=800ms, 超时不可选择, [刷新订阅], [刷新测速]) are removed cleanly
    assert.doesNotMatch(markup, /data-action="refresh-account-subs"/);
    assert.doesNotMatch(markup, /data-action="probe-account-nodes"/);
    assert.doesNotMatch(markup, /\[刷新订阅\]/);
    assert.doesNotMatch(markup, /\[刷新测速\]/);
    assert.doesNotMatch(markup, /超时不可选择/);

    // Timeout & error nodes are clickable via bind-egress-timeout (no silent dead rows)
    assert.match(markup, /data-action="bind-egress-timeout"[^>]*data-node="dead-1"/);
    assert.match(markup, /data-action="bind-egress-timeout"[^>]*data-node="err-1"/);
    assert.match(markup, /data-action="bind-egress"[^>]*data-node="ok-1"/);

    // Clicking a timed-out node triggers feedback + status prompt without calling /bind
    const beforeBindCount = calls.filter(c => c.url.includes('/bind')).length;
    const handledTimeout = handleDataAction({ dataset: { action: 'bind-egress-timeout', uid: 'acct-1', node: 'dead-1' } }, {});
    assert.equal(handledTimeout, true);
    assert.equal(flushStatusText(), '节点超时或不可用，请前往账号出口刷新测速');
    assert.equal(state.ringState, 'error');
    assert.equal(calls.filter(c => c.url.includes('/bind')).length, beforeBindCount);

    // Calling bindAccountEgress directly on an error node also blocks /bind and notifies
    await globalThis.bindAccountEgress('acct-1', 'err-1');
    assert.equal(flushStatusText(), '节点超时或不可用，请前往账号出口刷新测速');
    assert.equal(calls.filter(c => c.url.includes('/bind')).length, beforeBindCount);

    // 409 meta core is busy shows friendly Chinese message without confirm or stall
    bindMode = 'busy';
    await globalThis.bindAccountEgress('acct-1', 'ok-1');
    assert.equal(confirmPrompts, 0);
    assert.equal(flushStatusText(), '测速或代理切换进行中，请稍候数秒再试');
    assert.equal(state.ringState, 'error');

    // 409 node speedtest running shows specific speedtest guidance
    bindMode = 'speedtest';
    await globalThis.bindAccountEgress('acct-1', 'ok-1');
    assert.equal(confirmPrompts, 0);
    assert.equal(flushStatusText(), '节点测速进行中，请等待测速完成后再试');

    // 409 timed out maps to friendly Chinese message
    bindMode = 'timeout';
    await globalThis.bindAccountEgress('acct-1', 'ok-1');
    assert.equal(confirmPrompts, 0);
    assert.equal(flushStatusText(), '所选节点超时不可用，请先刷新测速');

    // 409 node_already_bound preserves confirm + force retry contract
    bindMode = 'conflict';
    await globalThis.bindAccountEgress('acct-1', 'ok-1');
    assert.equal(confirmPrompts, 1);
    const bindBodies = calls
        .filter(c => c.url.endsWith('/meta/accounts/acct-1/bind'))
        .map(c => JSON.parse(c.options.body));
    assert.deepEqual(bindBodies.slice(-2), [{ node: 'ok-1' }, { node: 'ok-1', force: true }]);
});
