import test from 'node:test';
import assert from 'node:assert/strict';
import { setupDOM } from './frontend_helpers_test.mjs';

let dom, handleDataAction, rafCalls = [];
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

async function withCooldownEnvironment(fn) {
    await new Promise(resolve => setImmediate(resolve));
    const previousGlobals = {};
    for (const key of environmentKeys) previousGlobals[key] = globalThis[key];
    dom = setupDOM();
    installCanvasStubs();
    globalThis.window = globalThis;
    globalThis.location = { protocol: 'http:', pathname: '/panel/', port: '7863', origin: 'http://127.0.0.1:7863' };
    const mod = await import('./assets/geometric.js');
    globalThis.innerWidth = 390;
    globalThis.innerHeight = 844;
    globalThis.requestAnimationFrame = (cb) => {
        rafCalls.push(cb);
        return rafCalls.length;
    };
    globalThis.cancelAnimationFrame = () => {};
    globalThis.fetch = async () => ({ status: 200, ok: true, json: async () => ({}) });
    globalThis.__geometricBooted = false;
    mod.bootGeometricRuntime();
    handleDataAction = mod.handleDataAction;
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
    test(name, () => withCooldownEnvironment(fn));
}

const iso = ms => new Date(ms).toISOString();
const stamp = (ms, forceDate = true) => {
    const date = new Date(ms);
    const pad = n => String(n).padStart(2, '0');
    const time = `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
    return forceDate ? `${pad(date.getMonth() + 1)}.${pad(date.getDate())} ${time}` : time;
};

function resetAccountsStage() {
    const state = globalThis.WBState;
    state.currentChapter = 'accounts';
    state.selectedAccountUid = null;
    state.selectingSystemDefault = false;
    state.cooldownInspectUid = null;
    state.accountFilter = 'ALL';
    state.accountPage = 0;
    state.accountNodePage = 0;
    state.accountNodeSortMode = 'LATENCY';
    state.frozenAccountNodeIds = null;
    state.frozenAccountNodesUid = null;
    state.egressProbed = false;
}

isolatedTest('overview account sync persists breaker, cooldown and model rate-limit fields', () => {
    resetAccountsStage();
    const now = Date.now();
    const breakerUntil = iso(now + 2 * 86400000);
    const until = iso(now + 3600000);
    const modelUntil = iso(now + 45 * 60000);
    globalThis.syncOverviewData({
        accounts: [{
            uid: 'u-cool', nickname: 'Alpha', realm: 'cn', state: 'HEALTHY', cooling: true,
            breaker_until: breakerUntil, until, cool_kind: 'soft_rate', cool_remaining_sec: 3600,
            reason: '测试全号冷却', rate_limited_models: [
                { model: 'glm-5.3', kind: 'rate_limit', until: modelUntil, reset_at: iso(now + 50 * 60000), reason: '6004' }
            ]
        }]
    });
    const account = globalThis.WBState.accounts.find(item => item.uid === 'u-cool');
    assert.equal(account.breakerUntil, breakerUntil);
    assert.equal(account.coolUntil, until);
    assert.equal(account.coolKind, 'soft_rate');
    assert.equal(account.coolReason, '测试全号冷却');
    assert.equal(account.coolSec, 3600);
    assert.equal(account.rateLimitedModels.length, 1);
    assert.notEqual(account.breakerAt, '—');
    assert.match(account.breakerAt, /^\d{2}\.\d{2} \d{2}:\d{2}:\d{2}$/);
});

isolatedTest('account pool marks healthy accounts with active model limits and opens cooldown detail without opening egress selection', async () => {
    resetAccountsStage();
    const now = Date.now();
    const breakerUntil = iso(now + 2 * 86400000);
    const until = iso(now + 3600000);
    globalThis.syncOverviewData({
        accounts: [
            {
                uid: 'u-model', nickname: 'ModelOnly', realm: 'cn', state: 'HEALTHY', cooling: false,
                credits: 5000, balance_guard_low: 100, balance_known: true,
                rate_limited_models: [
                    { model: 'deepseek-v4-pro', kind: 'rate_limit', until: iso(now + 14 * 60000), reset_at: iso(now + 16 * 60000), reason: '6004 限流' },
                    { model: 'glm-5.3', kind: 'model_unavailable', until: iso(now + 18 * 60000), reason: '模型不可用' }
                ]
            },
            {
                uid: 'u-cool', nickname: 'Alpha', realm: 'cn', state: 'HEALTHY', cooling: true,
                credits: 5000, balance_guard_low: 100, balance_known: true,
                breaker_until: breakerUntil, until, cool_kind: 'soft_rate', cool_remaining_sec: 3600,
                reason: '测试全号冷却', rate_limited_models: [
                    { model: 'claude-sonnet-4-5', kind: 'rate_limit', until: iso(now + 29 * 60000), reason: '6004 限流' }
                ]
            },
            {
                uid: 'u-disabled', nickname: 'Disabled', realm: 'cn', state: 'HEALTHY', manual_disabled: true,
                credits: 5000, balance_guard_low: 100, balance_known: true,
                rate_limited_models: [{ model: 'glm-5.3', kind: 'rate_limit', until: iso(now + 10 * 60000), reason: '6004 限流' }]
            }
        ]
    });
    globalThis.renderEditorialStage(false);
    let html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /data-action="view-account-cooldowns" data-uid="u-model"/);
    assert.match(html, /data-action="view-account-cooldowns" data-uid="u-cool"/);
    assert.doesNotMatch(html, /data-action="view-account-cooldowns" data-uid="u-disabled"/);

    assert.equal(handleDataAction({ dataset: { action: 'view-account-cooldowns', uid: 'u-model' } }, {}), true);
    assert.equal(globalThis.WBState.cooldownInspectUid, 'u-model');
    assert.equal(globalThis.WBState.selectedAccountUid, null);
    globalThis.renderEditorialStage(false);
    html = dom.$('editorial-stage-body').innerHTML;
    assert.doesNotMatch(html, /editorial-text-btn wb-cooldown-trigger/);
    assert.doesNotMatch(html, /\[ 返回账号池 \]/);
    assert.doesNotMatch(html, /HEALTHY \/ 部分模型限流/);
    assert.doesNotMatch(html, /LOCK KIND/);
    assert.doesNotMatch(html, /REASON/);
    assert.doesNotMatch(html, /模型名称/);
    assert.doesNotMatch(html, /border-b border-white/);
    assert.match(html, /editorial-row py-2\.5 grid items-center/);
    assert.match(html, /text-left truncate/);
    assert.match(html, /deepseek-v4-pro/);
    assert.match(html, /glm-5\.3/);
    assert.match(html, new RegExp(stamp(now + 16 * 60000).replace('.', '\\.')));
    assert.match(html, /data-cooldown-remaining="\d+"/);
    assert.match(html, /\d{2}:\d{2}:\d{2}/);

    assert.equal(dom.$('btn-page-chord')?.getAttribute('data-scramble'), '↻ REFRESH ACCOUNT');
    assert.equal(dom.$('btn-page-ripple')?.getAttribute('data-scramble'), '<- RETURN');
    // Shared-isolation mode keeps the first module's direct button bindings;
    // exercise the same return-to-pool state transition without relying on them.
    globalThis.WBState.cooldownInspectUid = null;
    globalThis.renderEditorialStage(true);
    assert.equal(globalThis.WBState.cooldownInspectUid, null);
    globalThis.renderEditorialStage(false);
    html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /data-action="select-account-egress"/);
    assert.match(html, /class="wb-cooldown-trigger text-\[11px\] tone-guard text-left tracking-tight"/);

    globalThis.WBState.cooldownInspectUid = 'u-cool';
    globalThis.renderEditorialStage(false);
    html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /claude-sonnet-4-5/);
    assert.match(html, new RegExp(stamp(now + 29 * 60000).replace('.', '\\.')));
    assert.match(html, /\d{2}:\d{2}:\d{2}/);

    globalThis.syncOverviewData({
        accounts: [{
            uid: 'u-paged', nickname: 'PagedModels', realm: 'cn', state: 'HEALTHY', cooling: false,
            rate_limited_models: [
                { model: 'm-1', kind: 'rate_limit', until: iso(now + 10 * 60000) },
                { model: 'm-2', kind: 'rate_limit', until: iso(now + 11 * 60000) },
                { model: 'm-3', kind: 'rate_limit', until: iso(now + 12 * 60000) },
                { model: 'm-4', kind: 'rate_limit', until: iso(now + 13 * 60000) },
                { model: 'm-5', kind: 'rate_limit', until: iso(now + 14 * 60000) }
            ]
        }]
    });
    assert.equal(handleDataAction({ dataset: { action: 'view-account-cooldowns', uid: 'u-paged' } }, {}), true);
    globalThis.renderEditorialStage(false);
    html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /m-1/);
    assert.match(html, /m-4/);
    assert.doesNotMatch(html, /m-5/);
    globalThis.changeCooldownInspectPage(1);
    html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /m-5/);
    assert.doesNotMatch(html, /m-1/);
});

isolatedTest('node selection hides the normal-mode shortcut and shows real breaker expiry', () => {
    resetAccountsStage();
    const now = Date.now();
    globalThis.syncOverviewData({
        accounts: [{
            uid: 'u-node', nickname: 'NodeAccount', realm: 'cn', state: 'HEALTHY', cooling: true,
            breaker_until: iso(now + 2 * 86400000), until: iso(now + 3600000), cool_remaining_sec: 3600,
            reason: '熔断测试'
        }]
    });
    globalThis.WBState.nodes = [{ id: 'n1', name: 'N1', ping: 22, status: 'ok', timeout: false, trend: [22] }];
    globalThis.WBState.selectedAccountUid = 'u-node';
    globalThis.renderEditorialStage(false);
    let html = dom.$('editorial-stage-body').innerHTML;
    assert.doesNotMatch(html, /\[正常选号\]/);
    assert.doesNotMatch(html, /\[恢复本机直连\]/);
    assert.match(html, /熔断 \d{2}\.\d{2} \d{2}:\d{2}:\d{2}/);

    globalThis.WBState.selectedAccountUid = null;
    globalThis.WBState.selectingSystemDefault = true;
    globalThis.WBState.systemDefaultNode = 'n1';
    globalThis.renderEditorialStage(false);
    html = dom.$('editorial-stage-body').innerHTML;
    assert.match(html, /\[恢复本机直连\]/);
    assert.doesNotMatch(html, /\[正常选号\]/);
});

isolatedTest('cooldown refresh keeps button neutral while the math model shows busy', async () => {
    resetAccountsStage();
    globalThis.WBState.accounts = [{ uid: 'u-refresh', name: 'RefreshTarget', state: 'HEALTHY' }];
    globalThis.WBState.cooldownInspectUid = 'u-refresh';
    globalThis.WBState.ringState = 'idle';
    globalThis.fetch = () => new Promise(() => {});

    const button = dom.$('btn-page-chord');
    button.classes.clear();
    globalThis.document.dispatchEvent({ type: 'click', target: button });
    await button.fire('click', { target: button, preventDefault() {} });

    assert.equal(button.classList.contains('action-feedback-busy'), false);
    assert.equal(button.classList.contains('action-feedback-success'), false);
    assert.equal(button.classList.contains('action-feedback-error'), false);
    assert.notEqual(button.getAttribute('aria-busy'), 'true');
    assert.equal(globalThis.WBState.ringState, 'busy');
});

