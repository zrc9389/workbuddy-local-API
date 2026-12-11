import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';

const source = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8');
const events = readFileSync(new URL('./assets/editorial-events.js', import.meta.url), 'utf8');
const css = readFileSync(new URL('./assets/tailwind.css', import.meta.url), 'utf8');
const html = readFileSync(new URL('./index.html', import.meta.url), 'utf8');

const slice = (from, to) => {
    const start = source.indexOf(from);
    const end = source.indexOf(to, start + from.length);
    assert.ok(start >= 0 && end > start, `missing source slice: ${from}`);
    return source.slice(start, end);
};

test('panel has no automatic background refresh or per-second telemetry request', () => {
    assert.doesNotMatch(source, /statusPollRunning/);
    assert.doesNotMatch(source, /\/panel\/api\/overview[\s\S]{0,1200}\/panel\/api\/meta\/stats/);
    const heartbeat = slice('        // 秒级 UPTIME 心跳：只做本地时间跳动，不发起任何网络请求。', '        }, 1000);');
    assert.match(heartbeat, /WBState\.uptimeSec\+\+/);
    assert.match(heartbeat, /updateBottomRightUptime\(\)/);
    assert.doesNotMatch(heartbeat, /safeApiFetch|fetch\(|sampleTelemetryNow/);
    assert.match(source, /loadAuthenticatedPanelData[\s\S]*?void sampleTelemetryNow\(\);/);
    assert.match(source, /WBState\.modelsStale = result\.stale === true/);
    assert.match(source, /modelCacheLabel[\s\S]*?'未同步'[\s\S]*?'已过期'[\s\S]*?'已同步'/);
});

test('overview telemetry polls every second immediately across page entry and stops on leave', () => {
    const pollSource = slice('        let telemetryPollRunning = false;', '        async function sampleTelemetryNow(');
    const code = `
        let csrfToken = 'csrf';
        let serverSession = {authenticated: false};
        const WBState = {currentChapter: 'overview'};
        const pageTransition = {state: 'IN_PAGE'};
        const document = {hidden: false};
        let intervals = [];
        let cleared = 0;
        let samples = 0;
        function sampleTelemetryNow() { samples++; }
        function setInterval(fn, ms) { intervals.push({fn, ms}); return 7; }
        function clearInterval() { cleared++; }
        ${pollSource}
        ;({
            canPollTelemetry, startTelemetryPolling, stopTelemetryPolling,
            configure(next) {
                if ('chapter' in next) WBState.currentChapter = next.chapter;
                if ('state' in next) pageTransition.state = next.state;
                if ('hidden' in next) document.hidden = next.hidden;
                if ('csrf' in next) csrfToken = next.csrf;
                if ('auth' in next) serverSession = next.auth ? {authenticated: true} : null;
            },
            state() { return {samples, cleared, intervals, timer: telemetryPollTimer}; },
            fireInterval(index = intervals.length - 1) { intervals[index].fn(); }
        })
    `;
    const telemetry = vm.runInContext(code, vm.createContext({}));
    assert.equal(telemetry.canPollTelemetry(), true, 'IN_PAGE + authenticated + visible must poll');
    telemetry.configure({state: 'EXPANDING_TO_PAGE'});
    assert.equal(telemetry.canPollTelemetry(), true, 'EXPANDING_TO_PAGE must poll before the 600ms page settle');
    telemetry.configure({state: 'IDLE'});
    assert.equal(telemetry.canPollTelemetry(), false);
    telemetry.configure({state: 'IN_PAGE', hidden: true});
    assert.equal(telemetry.canPollTelemetry(), false);
    telemetry.configure({hidden: false, csrf: '', auth: false});
    assert.equal(telemetry.canPollTelemetry(), false);
    telemetry.configure({csrf: 'csrf', auth: false, chapter: 'gateway'});
    assert.equal(telemetry.canPollTelemetry(), true);
    telemetry.configure({chapter: 'tasks'});
    assert.equal(telemetry.canPollTelemetry(), false);

    telemetry.configure({chapter: 'overview', state: 'EXPANDING_TO_PAGE'});
    telemetry.startTelemetryPolling();
    let state = telemetry.state();
    assert.equal(state.samples, 1, 'startTelemetryPolling must sample immediately');
    assert.equal(state.intervals.at(-1).ms, 1000);
    assert.equal(state.timer, 7);
    telemetry.configure({chapter: 'tasks'});
    telemetry.fireInterval();
    state = telemetry.state();
    assert.equal(state.cleared, 1, 'leaving overview must stop the active interval immediately');
    assert.equal(state.timer, null);
    assert.equal(state.samples, 1, 'outside telemetry chapters must not sample again');

    const populate = slice('        function populateProjectPageContent(', '        function switchCustomizationTab(');
    assert.match(populate, /syncTelemetryPolling\(\)[\s\S]*?sampleTelemetryNow\(\)/);
    const modeToggle = slice("            if (ch === 'overview' || ch === 'gateway') {", "            } else if (ch === 'accounts') {");
    assert.match(modeToggle, /syncTelemetryPolling\(\)[\s\S]*?sampleTelemetryNow\(\)/);
    assert.match(slice('        function triggerReturnToMatrix(', '        function updateOverviewStageInPlace('), /stopTelemetryPolling\(\)/);
});

class FakeNode {
    constructor(tag, doc) {
        this.tagName = tag.toUpperCase();
        this.ownerDocument = doc;
        this.parentNode = null;
        this.children = [];
        this.attributes = Object.create(null);
        this.listeners = Object.create(null);
        this.className = '';
        this._innerHTML = '';
        this.style = {
            setProperty: (key, value) => { this.style[key] = value; }
        };
        this.classList = {
            add: (...names) => { this.className = Array.from(new Set([...this.className.split(/\s+/).filter(Boolean), ...names])).join(' '); },
            remove: (...names) => { this.className = this.className.split(/\s+/).filter(name => name && !names.includes(name)).join(' '); },
            contains: name => this.className.split(/\s+/).includes(name)
        };
    }

    get childNodes() { return this.children; }
    get firstChild() { return this.children[0] || null; }
    get nextElementSibling() {
        if (!this.parentNode) return null;
        const idx = this.parentNode.children.indexOf(this);
        return idx >= 0 ? (this.parentNode.children[idx + 1] || null) : null;
    }
    get offsetWidth() { return 100; }

    appendChild(node) {
        if (node.parentNode) node.parentNode.removeChild(node);
        node.parentNode = this;
        this.children.push(node);
        return node;
    }

    removeChild(node) {
        const idx = this.children.indexOf(node);
        if (idx >= 0) this.children.splice(idx, 1);
        node.parentNode = null;
        return node;
    }

    setAttribute(name, value) { this.attributes[name] = String(value); }
    getAttribute(name) { return Object.prototype.hasOwnProperty.call(this.attributes, name) ? this.attributes[name] : null; }
    removeAttribute(name) { delete this.attributes[name]; }

    addEventListener(type, handler) {
        if (!this.listeners[type]) this.listeners[type] = [];
        this.listeners[type].push(handler);
    }

    removeEventListener(type, handler) {
        if (!this.listeners[type]) return;
        this.listeners[type] = this.listeners[type].filter(item => item !== handler);
    }

    querySelectorAll(selector) {
        const out = [];
        const visit = node => {
            for (const child of node.children) {
                if (selector === '[id]' && child.getAttribute('id') !== null) out.push(child);
                if (selector === '[for]' && child.getAttribute('for') !== null) out.push(child);
                visit(child);
            }
        };
        visit(this);
        return out;
    }

    set innerHTML(value) {
        this._innerHTML = String(value);
        this.children.forEach(child => { child.parentNode = null; });
        this.children = [];
    }

    get innerHTML() { return this._innerHTML; }
}

function fakeDocument() {
    const doc = {
        createElement(tag) { return new FakeNode(tag, doc); },
        getElementById() { return null; }
    };
    return doc;
}

function loadCommitEngine() {
    let nowMs = 1000;
    let timerId = 0;
    const timers = [];
    const code = `
        const STAGE_TRANSITION_MODES = new Set(['chapter-next', 'chapter-prev', 'drill-in', 'drill-out', 'tab-swap', 'silent']);
        const STAGE_CHAPTER_ENTER_MS = 220;
        const STAGE_SECONDARY_ENTER_MS = 180;
        const STAGE_REFRESH_ENTER_MS = 160;
        const STAGE_TRANSITION_SETTLE_MS = 24;
        let activeStageTransitionMode = 'silent';
        let stageTransitionSeq = 0;
        let stageSwitchQuietUntil = 0;
        let stageTransitionBusyUntil = 0;
        let lastCommittedStageMarkup = '';
        let pendingStageCommit = null;
        let pendingStageCommitTimer = null;
        let reducedMotion = false;
        function prefersReducedMotion() { return reducedMotion; }
        ${slice('        function stageCommitRouteKey(', '        function buildUsageCursorReadoutMarkup(')}
        ;({
            commitStageMarkup,
            setReduced: value => { reducedMotion = value; },
            getSeq: () => stageTransitionSeq,
            getQuietUntil: () => stageSwitchQuietUntil
        })
    `;
    const context = vm.createContext({
        document: fakeDocument(),
        performance: { now: () => nowMs },
        WBState: {chapterEpoch: 1, currentChapter: 'overview'},
        setTimeout: (fn, ms) => {
            const timer = {id: ++timerId, fn, at: nowMs + ms, canceled: false};
            timers.push(timer);
            return timer.id;
        },
        clearTimeout: id => {
            const timer = timers.find(item => item.id === id);
            if (timer) timer.canceled = true;
        },
        Array,
        Object,
        Set,
        console
    });
    const engine = vm.runInContext(code, context);
    return {
        engine,
        timers,
        advance: ms => { nowMs += ms; },
        flushTimers: () => {
            const pending = timers.splice(0);
            pending.forEach(timer => { if (!timer.canceled) timer.fn(); });
        }
    };
}

test('page transition classifier covers chapter, drill, tab and silent modes', () => {
    const order = source.match(/const STAGE_CHAPTER_ORDER = [^;]+;/)?.[0];
    assert.ok(order);
    const code = [
        order,
        slice('        function chapterOrderIndex(', '        function classifyStageTransition('),
        slice('        function classifyStageTransition(', '        function resolveStageTransitionMode('),
        '; classifyStageTransition'
    ].join('\n');
    const classify = vm.runInContext(code, vm.createContext({}));
    const base = {chapter: 'accounts', accountDrill: null, taskDrill: null, usageDrill: null, packageDrill: null, logDrill: null};
    assert.equal(classify(base, {...base, chapter: 'logs'}), 'chapter-next');
    assert.equal(classify(base, {...base, chapter: 'overview'}), 'chapter-prev');
    assert.equal(classify(base, {...base, accountDrill: '#7890ab'}), 'drill-in');
    assert.equal(classify({...base, accountDrill: '#7890ab'}, base), 'drill-out');
    assert.equal(classify(base, {...base, logDrill: 'INC-912'}), 'drill-in');
    assert.equal(classify({...base, logDrill: 'INC-912'}, base), 'drill-out');
    assert.equal(classify(base, {...base}), 'tab-swap');
    assert.equal(classify(base, {...base}, false), 'silent');
});

test('stage replacement renders a single zero-overlap layer and triggers canvas quiet window', () => {
    const {engine} = loadCommitEngine();
    const doc = fakeDocument();
    const container = doc.createElement('div');
    const old = doc.createElement('div');
    old.setAttribute('id', 'stale-node');
    container.appendChild(old);

    engine.commitStageMarkup(container, '<div>new</div>', true, 'chapter-next');
    assert.equal(container.children.length, 1);
    const enter = container.children[0];
    assert.equal(enter.getAttribute('data-page-enter'), 'chapter-next');
    assert.equal(enter.className.includes('page-stage-enter'), true);
    assert.equal(enter.style['--page-enter-duration'], '220ms');
    assert.equal(enter.style['--page-enter-x'], undefined);
    assert.equal(container.children.filter(node => node.getAttribute('data-page-exit-layer')).length, 0);
    assert.equal(engine.getQuietUntil(), 1260);
});

test('rapid page switches keep a single crisp layer with zero overlap', () => {
    const {engine} = loadCommitEngine();
    const doc = fakeDocument();
    const container = doc.createElement('div');
    container.appendChild(doc.createElement('div'));

    engine.commitStageMarkup(container, '<div>one</div>', true, 'chapter-next');
    const seq1 = engine.getSeq();
    engine.commitStageMarkup(container, '<div>two</div>', true, 'drill-in');
    const seq2 = engine.getSeq();
    engine.commitStageMarkup(container, '<div>three</div>', true, 'tab-swap');
    const seq3 = engine.getSeq();
    assert.equal(seq2, seq1 + 1);
    assert.equal(seq3, seq2 + 1);
    assert.equal(container.children.length, 1);
    assert.equal(container.children[0].getAttribute('data-page-enter'), 'tab-swap');
    assert.equal(container.children[0].style['--page-enter-duration'], '180ms');
});

test('identical stage signatures do not rebuild and async refreshes wait for transition settle', () => {
    const {engine, timers, advance, flushTimers} = loadCommitEngine();
    const doc = fakeDocument();
    const container = doc.createElement('div');
    container.appendChild(doc.createElement('div'));

    engine.commitStageMarkup(container, '<div>one</div>', true, 'chapter-next');
    const firstLayer = container.children[0];
    const seq = engine.getSeq();
    engine.commitStageMarkup(container, '<div>one</div>', false, 'silent');
    assert.equal(container.children[0], firstLayer);
    assert.equal(engine.getSeq(), seq);

    container.__deferStageRefresh = true;
    engine.commitStageMarkup(container, '<div>polled</div>', false, 'silent');
    assert.equal(container.children.length, 1);
    assert.equal(container.children[0].innerHTML, '<div>one</div>');
    assert.equal(timers.length, 1);

    advance(300);
    flushTimers();
    assert.equal(container.children.length, 1);
    assert.equal(container.children[0].innerHTML, '<div>polled</div>');
    assert.equal(container.children[0].getAttribute('data-page-enter'), 'refresh');
    assert.equal(container.children[0].className.includes('editorial-soft-swap'), true);
    assert.equal(container.children[0].style['--page-enter-duration'], '160ms');
    assert.match(source, /function renderEditorialStage\(animate = false, deferDuringTransition = false\)/);
    assert.match(source, /container\.__deferStageRefresh = Boolean\(deferDuringTransition\)/);
    assert.match(source, /loadAuthenticatedPanelData\(\)\.then\(\(\) => renderEditorialStage\(false, true\)\)/);
    assert.match(source, /ensureMaintenanceFastPolling[\s\S]*?renderEditorialStage\(false, true\)/);
});

test('prefers-reduced-motion skips stage animation and renders sharp content immediately', () => {
    const {engine} = loadCommitEngine();
    const doc = fakeDocument();
    const container = doc.createElement('div');
    container.appendChild(doc.createElement('div'));
    engine.setReduced(true);
    engine.commitStageMarkup(container, '<div>instant</div>', true, 'chapter-next');
    assert.equal(container.children.length, 1);
    assert.equal(container.children[0].getAttribute('data-page-enter'), 'instant');
    assert.equal(container.children[0].className.includes('page-stage-enter'), false);
});

test('explicit refresh supersedes a queued background stage update', () => {
    const {engine, timers, advance, flushTimers} = loadCommitEngine();
    const doc = fakeDocument();
    const container = doc.createElement('div');
    container.appendChild(doc.createElement('div'));

    engine.commitStageMarkup(container, '<div>one</div>', true, 'chapter-next');
    container.__deferStageRefresh = true;
    engine.commitStageMarkup(container, '<div>background</div>', false, 'silent');
    assert.equal(container.children[0].innerHTML, '<div>one</div>');

    container.__deferStageRefresh = false;
    engine.commitStageMarkup(container, '<div>explicit</div>', false, 'silent');
    assert.equal(container.children[0].innerHTML, '<div>explicit</div>');
    assert.equal(timers.some(timer => timer.canceled), true);

    advance(300);
    flushTimers();
    assert.equal(container.children[0].innerHTML, '<div>explicit</div>');
});

test('chapter epoch rejects stale async callbacks after leaving the chapter', () => {
    const fn = slice('        function isChapterEpochCurrent(', '        window.requestStageTransition');
    const code = `
        let chapterEpoch = 4;
        const WBState = {chapterEpoch: 4, currentChapter: 'egress'};
        ${fn}
        ; isChapterEpochCurrent
    `;
    const isCurrent = vm.runInContext(code, vm.createContext({}));
    assert.equal(isCurrent(4, 'egress'), true);
    assert.equal(isCurrent(4, 'logs'), false);
    assert.equal(isCurrent(3, 'egress'), false);
    assert.match(slice('        function populateProjectPageContent(', '        function switchCustomizationTab('), /previousChapter !== resolvedId\) advanceChapterEpoch\(\)/);
    const refresh = slice('        async function refreshEgressView(', '        function handleViewportScaleSync(');
    assert.match(refresh, /const refreshChapterEpoch = WBState\.chapterEpoch/);
    assert.match(refresh, /refreshChapterEpoch === WBState\.chapterEpoch[\s\S]*?refreshChapter === WBState\.currentChapter/);
    assert.ok((refresh.match(/if \(!refreshChapterCurrent\(\)\)/g) || []).length >= 4);
    const telemetry = slice('        async function sampleTelemetryNow(', '        // 用户登录/进入面板后由 loadAuthenticatedPanelData 首拍采样；秒级心跳不再联网。');
    assert.match(telemetry, /isChapterEpochCurrent\(telemetryChapterEpoch, telemetryChapter\)/);
    assert.match(slice('        function ensureMaintenanceFastPolling(', '        function stopMaintenanceFastPolling('), /isChapterEpochCurrent\(pollChapterEpoch, pollChapter\)/);
});

test('chart reveal signatures prevent silent refresh replay and reset per chapter epoch', () => {
    const fn = slice('        function shouldRevealStageChart(', '        function commitStageMarkup(');
    const code = `
        let chartRevealEpoch = 0;
        let chartRevealSignatures = Object.create(null);
        let reduced = false;
        const WBState = {lastChartRevealAt: 0};
        function prefersReducedMotion() { return reduced; }
        ${fn}
        ;({
            shouldRevealStageChart,
            resetEpoch: () => { chartRevealEpoch += 1; chartRevealSignatures = Object.create(null); },
            setReduced: value => { reduced = value; }
        })
    `;
    const chart = vm.runInContext(code, vm.createContext({performance: {now: () => 42}}));
    assert.equal(chart.shouldRevealStageChart('overview', 'TRAFFIC', true), true);
    assert.equal(chart.shouldRevealStageChart('overview', 'TRAFFIC', true), false);
    assert.equal(chart.shouldRevealStageChart('overview', 'RESOURCE', true), true);
    assert.equal(chart.shouldRevealStageChart('overview', 'RESOURCE', false), false);
    chart.resetEpoch();
    assert.equal(chart.shouldRevealStageChart('overview', 'RESOURCE', true), true);
    chart.setReduced(true);
    assert.equal(chart.shouldRevealStageChart('overview', 'RESOURCE', true), false);
    assert.match(source, /shouldRevealStageChart\('overview'/);
    assert.match(source, /shouldRevealStageChart\('package-account'/);
    assert.match(source, /shouldRevealStageChart\('package-expiry'/);
    assert.match(source, /shouldRevealStageChart\('logs'/);
    assert.doesNotMatch(source, /const clipDef = animate \? `<defs><clipPath id="\$\{clipId\}"><rect x="0" y="0" width="540" height="140"/);
    const enterPage = slice('        function triggerEnterNewPage(', '        function triggerReturnToMatrix(');
    assert.equal((enterPage.match(/populateProjectPageContent\(projectId, true\)/g) || []).length, 1);
    assert.doesNotMatch(enterPage, /populateProjectPageContent\(projectId, false\)/);
    assert.doesNotMatch(enterPage, /renderEditorialStage\(true\)/);
    assert.doesNotMatch(enterPage, /scrambleText\(titleEl, titleEl\.textContent/);
    assert.match(enterPage, /requestStageTransition\(enterStageTransitionMode\);[\s\S]*?populateProjectPageContent\(projectId, true\);[\s\S]*?startProjectArtifactPreview\(\);/);
});

test('page header only scrambles changed text and locks title width while decoding', () => {
    const populate = slice('        function populateProjectPageContent(', '        function switchCustomizationTab(');
    assert.match(populate, /scrambleTextIfChanged\(document\.getElementById\('page-title'\), meta\.title, 320, \{ lockWidth: true \}\)/);
    assert.match(populate, /scrambleTextIfChanged\(document\.getElementById\('page-role'\), meta\.role, 340\)/);
    assert.match(source, /function scrambleTextIfChanged\(element, targetText, duration = 280, options = \{\}\)/);
    assert.match(source, /element\._scrambleTarget === target && element\._scrambleTimer/);
    assert.match(source, /getBoundingClientRect\(\)\.width/);
    assert.match(html, /id="page-title"[^>]*style="display:inline-block;min-width:1px;"/);
});

test('customization chapter label keeps the top bar width and active font weight stable', () => {
    assert.match(source, /scrambleTextIfChanged\(document\.getElementById\('page-archive-tag'\), `\$\{meta\.num\} \/\/ \$\{meta\.navKey\.toUpperCase\(\)\}`, 320\);/);
    assert.doesNotMatch(source, /getElementById\('page-archive-tag'\)[\s\S]{0,180}?lockWidth:\s*true/);
    assert.match(html, /id="page-archive-tag"[^>]*whitespace-nowrap[^>]*w-\[176px\][^>]*overflow-hidden/);
    assert.match(html, /id="chapter-nav"[^>]*flex-1[^>]*min-w-0[^>]*justify-end/);

    for (const sheet of [css, html]) {
        const normal = sheet.match(/(?:^|\n)\s*\.chapter-link\s*\{([\s\S]*?)\}/);
        const active = sheet.match(/(?:^|\n)\s*\.chapter-link\.active\s*\{([\s\S]*?)\}/);
        assert.ok(normal && active, 'missing chapter-link style blocks');
        assert.match(normal[1], /font-weight:\s*500/);
        assert.doesNotMatch(active[1], /font-weight\s*:/);
        assert.match(sheet, /#project-page-view\s*\{[\s\S]*?scrollbar-gutter:\s*stable/);
    }
});

test('opening shell timings keep 420ms main reveal, 700ms intro fade and 850ms controls reveal', () => {
    const enter = slice('        function enterMainExperience(', "        document.getElementById('btn-mute')");
    assert.match(enter, /introLayer\.addEventListener\('transitionend', finishIntroFade\)/);
    assert.match(enter, /setTimeout\(finishIntroFade, 720\)/);
    assert.match(enter, /introLayer\.style\.opacity = '0';/);
    assert.match(enter, /}, 420\);/);
    assert.match(enter, /}, 850\);/);
    assert.match(enter, /opacity 300ms var\(--ease-page-enter\), transform 300ms var\(--ease-page-enter\)/);
    assert.match(enter, /topControls\.style\.transition = 'none';/);
    assert.match(enter, /topControls\.style\.opacity = reduced \? '1' : '0';/);
    assert.match(enter, /topControls\.style\.transform = reduced \? 'translateY\(0\)' : 'translateY\(-4px\)';/);
    const mainRevealBlock = enter.slice(enter.indexOf('introActive = false;') - 120, enter.indexOf('}, 420);'));
    assert.doesNotMatch(mainRevealBlock, /introLayer\.classList\.add\('hidden'\)/);

    const wheelStart = source.indexOf("counterBox.style.opacity = '0';");
    const wheelEnd = source.indexOf('}, 300);', wheelStart);
    assert.ok(wheelEnd > wheelStart);
    const wheelBlock = source.slice(wheelStart, wheelEnd + 9);
    assert.match(wheelBlock, /counterBox\.classList\.add\('hidden'\);[\s\S]*?\}, 300\);/);
    assert.doesNotMatch(wheelBlock, /\}, 240\);/);

    assert.match(events, /hintStageTransition\('drill-in'\)/);
    assert.match(events, /hintStageTransition\('drill-out'\)/);
    assert.match(events, /hintStageTransition\('tab-swap'\)/);
});

test('page transition CSS is synchronized, single-layer soft lift and non-black-flash', () => {
    for (const sheet of [css, html]) {
        assert.match(sheet, /--ease-page-enter: cubic-bezier\(0\.22, 1, 0\.36, 1\);/);
        assert.match(sheet, /@keyframes pageStageEnter[\s\S]*?opacity: 0\.88;[\s\S]*?translate3d\(0, 4px, 0\)[\s\S]*?opacity: 1;/);
        assert.match(sheet, /\.page-stage-enter \{[\s\S]*?180ms[\s\S]*?var\(--ease-page-enter\)/);
        assert.doesNotMatch(sheet, /opacity: 0\.42/);
        assert.doesNotMatch(sheet, /pageStageExit|page-stage-exit|pageChapterSoften|page-chapter-soften/);
        assert.doesNotMatch(sheet, /--page-enter-x|--page-exit-x/);
        assert.match(sheet, /prefers-reduced-motion: reduce[\s\S]*?\.page-stage-enter/);
    }
    assert.doesNotMatch(css, /transition\s*:\s*all\b/i);
    assert.doesNotMatch(html, /transition\s*:\s*all\b/i);
    assert.doesNotMatch(source, /transition\s*:\s*all\b/i);
});

test('IN_PAGE canvas throttling yields during stage switch and recovers outside the page stage', () => {
    const throttle = slice('        function shouldThrottleMainWorldFrame(', '        function renderMainWorld(');
    assert.match(throttle, /pageTransition\.state !== 'IN_PAGE'/);
    assert.match(throttle, /lastMainWorldPaintAt = 0;/);
    assert.match(throttle, /stageSwitchQuietUntil && now < stageSwitchQuietUntil/);
    assert.match(throttle, /MAIN_WORLD_SWITCH_FRAME_MS/);
    assert.match(throttle, /now - lastMainWorldPaintAt >= frameMs/);
    assert.doesNotMatch(throttle, /if \(stageSwitchQuietUntil && now < stageSwitchQuietUntil\) \{\s*return true;/);
    assert.match(source, /const MAIN_WORLD_PAGE_FRAME_MS = 64;/);
    assert.match(source, /const MAIN_WORLD_SWITCH_FRAME_MS = 32;/);
    assert.match(source, /if \(shouldThrottleMainWorldFrame\(now\)\) \{[\s\S]*?requestAnimationFrame\(renderMainWorld\)/);
    const preview = slice('        function previewCanvasShouldRun(', '        // ==================== 章节填充');
    assert.match(preview, /if \(previewRafId != null\) return;/);
    assert.match(preview, /if \(!previewCanvasShouldRun\(\)\) return;/);
    assert.match(preview, /previewRafId = requestAnimationFrame\(renderProjectArtifactPreview\)/);
    assert.match(preview, /else \{\s*previewLastNow = 0;\s*\}/);
});

test('existing signature animation durations remain intact', () => {
    assert.match(source, /durationOut: 1320/);
    assert.match(source, /durationIn: 1050/);
    assert.match(source, /mainScene\.style\.transition = 'opacity 900ms ease-in-out'/);
    assert.match(source, /const fadeMs = 1500;/);
    assert.match(source, /fadeAudio\(audio, startVol, targetVol, durationMs = 1500/);
    assert.match(source, /0\.55s/);
    assert.match(source, /0\.45s/);
    assert.match(source, /filter 450ms/);
    assert.match(css, /svgClipSpread 720ms cubic-bezier\(0\.12, 0\.96, 0\.24, 1\)/);
    assert.match(css, /taskOkGrow 460ms cubic-bezier\(0\.16, 1, 0\.3, 1\)/);
});
