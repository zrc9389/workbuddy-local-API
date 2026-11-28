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
    const code = `
        const STAGE_TRANSITION_MODES = new Set(['chapter-next', 'chapter-prev', 'drill-in', 'drill-out', 'tab-swap', 'silent']);
        let activeStageTransitionMode = 'silent';
        let stageTransitionSeq = 0;
        let activeStageExitLayer = null;
        let activeStageExitTimer = null;
        let activeStageExitCleanup = null;
        let stagePeripheralSoftenTimer = null;
        let reducedMotion = false;
        function prefersReducedMotion() { return reducedMotion; }
        function softenChapterStagePeripherals() {}
        ${slice('        function clearRetiringStageLayer(', '        function stripRetiringLayerIdentifiers(')}
        ${slice('        function stripRetiringLayerIdentifiers(', '        let stagePeripheralSoftenTimer = null;')}
        ${slice('        function commitStageMarkup(', '        function buildUsageCursorReadoutMarkup(')}
        ;({
            commitStageMarkup,
            setReduced: value => { reducedMotion = value; },
            getSeq: () => stageTransitionSeq,
            getExit: () => activeStageExitLayer
        })
    `;
    const timers = [];
    const context = vm.createContext({
        document: fakeDocument(),
        setTimeout: (fn, ms) => { timers.push({fn, ms}); return timers.length; },
        clearTimeout: () => {},
        Array,
        Object,
        Set,
        console
    });
    const engine = vm.runInContext(code, context);
    return {engine, timers};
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

test('stage crossfade wraps and sanitizes the retiring layer, then removes it on animationend', () => {
    const {engine} = loadCommitEngine();
    const doc = fakeDocument();
    const container = doc.createElement('div');
    const old = doc.createElement('div');
    const duplicate = doc.createElement('div');
    duplicate.setAttribute('id', 'usage-cursor-line');
    const label = doc.createElement('label');
    label.setAttribute('for', 'err-model-warn-line');
    old.appendChild(duplicate);
    old.appendChild(label);
    container.appendChild(old);

    engine.commitStageMarkup(container, '<div id="usage-cursor-line">new</div>', true, 'drill-in');
    assert.equal(container.children.length, 2);
    const exit = engine.getExit();
    assert.ok(exit);
    assert.equal(exit.getAttribute('data-page-exit-layer'), 'drill-in');
    assert.equal(exit.getAttribute('aria-hidden'), 'true');
    assert.equal(exit.style.position, 'absolute');
    assert.equal(exit.style.top, '0');
    assert.equal(exit.style.left, '0');
    assert.equal(exit.style.right, '0');
    assert.equal(exit.style.width, '100%');
    assert.equal(exit.style.pointerEvents, 'none');
    assert.equal(duplicate.getAttribute('id'), null);
    assert.equal(label.getAttribute('for'), null);
    const enter = container.children.find(node => node.getAttribute('data-page-enter') === 'drill-in');
    assert.ok(enter);
    assert.equal(enter.getAttribute('id'), null);
    assert.equal(enter.querySelectorAll('[id]').length, 0);

    exit.listeners.animationend[0]({target: exit});
    assert.equal(engine.getExit(), null);
    assert.equal(container.children.length, 1);
    assert.equal(container.children[0], enter);
});

test('rapid page switches clear the previous exit layer and keep one live transition', () => {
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
    assert.equal(container.children.filter(node => node.getAttribute('data-page-exit-layer')).length, 1);
    assert.equal(container.children.filter(node => node.getAttribute('data-page-enter')).length, 1);
});

test('prefers-reduced-motion skips the retiring layer and renders sharp content immediately', () => {
    const {engine} = loadCommitEngine();
    const doc = fakeDocument();
    const container = doc.createElement('div');
    container.appendChild(doc.createElement('div'));
    engine.setReduced(true);
    engine.commitStageMarkup(container, '<div>instant</div>', true, 'chapter-next');
    assert.equal(container.children.length, 1);
    assert.equal(container.children[0].getAttribute('data-page-enter'), 'instant');
    assert.equal(container.children[0].className.includes('page-stage-enter'), false);
    assert.equal(engine.getExit(), null);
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
    const telemetry = slice('        async function sampleTelemetryNow(', '        // 开屏立即进行首拍采样');
    assert.match(telemetry, /isChapterEpochCurrent\(telemetryChapterEpoch, telemetryChapter\)/);
    assert.match(slice('        function ensureMaintenanceFastPolling(', '        function stopMaintenanceFastPolling('), /isChapterEpochCurrent\(pollChapterEpoch, pollChapter\)/);
});

test('chart reveal signatures prevent silent refresh replay and reset per chapter epoch', () => {
    const fn = slice('        function shouldRevealStageChart(', '        function clearRetiringStageLayer(');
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
    assert.match(enterPage, /requestStageTransition\('silent'\);[\s\S]*?populateProjectPageContent\(projectId, true\)/);
    assert.match(enterPage, /requestStageTransition\(enterStageTransitionMode\);[\s\S]*?renderEditorialStage\(true\)/);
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

test('page transition CSS is synchronized and limited to transform and opacity', () => {
    for (const sheet of [css, html]) {
        assert.match(sheet, /--ease-page-enter: cubic-bezier\(0\.16, 1, 0\.3, 1\);/);
        assert.match(sheet, /--ease-page-exit: cubic-bezier\(0\.4, 0, 1, 1\);/);
        assert.match(sheet, /@keyframes pageStageEnter[\s\S]*?opacity: 0;[\s\S]*?transform: translate3d/);
        assert.match(sheet, /@keyframes pageStageExit[\s\S]*?opacity: 0;[\s\S]*?transform: translate3d/);
        assert.match(sheet, /\.page-stage-enter \{[\s\S]*?260ms[\s\S]*?var\(--ease-page-enter\)/);
        assert.match(sheet, /\.page-stage-exit \{[\s\S]*?180ms[\s\S]*?var\(--ease-page-exit\)/);
        assert.match(sheet, /\.page-chapter-soften \{[\s\S]*?180ms/);
        assert.match(sheet, /prefers-reduced-motion: reduce[\s\S]*?\.page-stage-enter, \.page-stage-exit, \.page-chapter-soften/);
    }
    assert.doesNotMatch(css, /transition\s*:\s*all\b/i);
    assert.doesNotMatch(html, /transition\s*:\s*all\b/i);
    assert.doesNotMatch(source, /transition\s*:\s*all\b/i);
});

test('IN_PAGE canvas throttling recovers full frame rate outside the page stage', () => {
    const throttle = slice('        function shouldThrottleMainWorldFrame(', '        function renderMainWorld(');
    assert.match(throttle, /pageTransition\.state !== 'IN_PAGE'/);
    assert.match(throttle, /lastMainWorldPaintAt = 0;/);
    assert.match(throttle, /now - lastMainWorldPaintAt >= MAIN_WORLD_PAGE_FRAME_MS/);
    assert.match(source, /const MAIN_WORLD_PAGE_FRAME_MS = 64;/);
    assert.match(source, /if \(shouldThrottleMainWorldFrame\(now\)\) \{[\s\S]*?requestAnimationFrame\(renderMainWorld\)/);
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
