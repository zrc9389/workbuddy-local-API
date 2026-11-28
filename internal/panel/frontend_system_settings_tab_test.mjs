import test from 'node:test';
import assert from 'node:assert/strict';
import { setupDOM, flush } from './frontend_helpers_test.mjs';
import { handleDataAction } from './assets/editorial-events.js';

test('system settings tab: sub-tabs render, switch smoothly, link bottom buttons and have zero emojis', async () => {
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

    const notices = [];
    globalThis.notifyEditorialStatus = (msg) => notices.push(msg);

    const calls = [];
    globalThis.fetch = async (url, options = {}) => {
        calls.push({ url, options });
        return { status: 200, ok: true, json: async () => ({ ok: true }) };
    };

    const module = await import('./assets/geometric.js');
    if (typeof module.bootGeometricRuntime === 'function') {
        module.bootGeometricRuntime();
    }

    // 1. 进入系统设置章节 (encryption)
    globalThis.WBState.currentChapter = 'encryption';
    globalThis.WBState.systemSettingsTab = 'base';
    globalThis.renderEditorialStage(false);

    const stageBody = dom.$('editorial-stage-body');
    const stageHtml1 = stageBody.innerHTML;

    // 验证二级菜单栏存在且包含 class="editorial-tab"
    assert.ok(stageHtml1.includes('editorial-tab'), '必须包含 editorial-tab 样式');
    assert.ok(stageHtml1.includes('基础设置'), '第一栏必须为基础设置');
    assert.ok(stageHtml1.includes('内存设置'), '第二栏必须为内存设置');
    assert.ok(stageHtml1.includes('margin-bottom: 24px') || stageHtml1.includes('mb-5'), '二级菜单栏必须具有足够的下间隙');
    assert.ok(stageHtml1.includes('cfg-old-pwd'), '基础设置必须包含当前访问密码输入框');
    assert.ok(stageHtml1.includes('cfg-threshold'), '基础设置必须包含低额退池保护阈值');
    assert.ok(stageHtml1.includes('cfg-sub-refresh'), '基础设置必须包含订阅定时刷新时间');

    // 验证底部动态按钮（基础设置状态）
    const btnChord = dom.$('btn-page-chord');
    const btnRipple = dom.$('btn-page-ripple');
    assert.equal(btnChord.getAttribute('data-scramble'), '√ SAVE CONFIG', '基础设置按钮 1 必须为 √ SAVE CONFIG');
    assert.equal(btnRipple.getAttribute('data-scramble'), 'LOG OUT', '基础设置按钮 2 必须为 LOG OUT');

    // 2. 切换到“内存设置”
    const switched = handleDataAction({ dataset: { action: 'switch-system-settings-tab', tab: 'memory' } }, {});
    assert.equal(switched, true, 'switch-system-settings-tab 动作必须被成功处理');
    assert.equal(globalThis.WBState.systemSettingsTab, 'memory');

    const stageHtml2 = stageBody.innerHTML;
    assert.ok(stageHtml2.includes('cfg-max-body-mb'), '内存设置必须包含请求体限制输入框');
    assert.ok(stageHtml2.includes('cfg-max-concurrent'), '内存设置必须包含最大并发流式处理数输入框');
    assert.ok(stageHtml2.includes('cfg-min-disk-free-gb'), '内存设置必须包含磁盘保底预留空间输入框');
    assert.ok(stageHtml2.includes('cfg-queue-timeout-sec'), '内存设置必须包含排队等待超时时间输入框');

    // 验证去除英文解释与小字部分
    assert.ok(!stageHtml2.includes('MAX BODY'), '严禁包含英文解释 (MAX BODY)');
    assert.ok(!stageHtml2.includes('CONCURRENT'), '严禁包含英文解释 (CONCURRENT)');
    assert.ok(!stageHtml2.includes('MIN DISK FREE'), '严禁包含英文解释 (MIN DISK FREE)');
    assert.ok(!stageHtml2.includes('QUEUE TIMEOUT'), '严禁包含英文解释 (QUEUE TIMEOUT)');
    assert.ok(!stageHtml2.includes('默认 16 MB'), '严禁包含提示小字 默认 16 MB');
    assert.ok(!stageHtml2.includes('默认 4 个'), '严禁包含提示小字 默认 4 个');

    // 验证底部动态按钮（内存设置状态）
    assert.equal(btnChord.getAttribute('data-scramble'), '√ SAVE CONFIG', '内存设置按钮 1 必须为 √ SAVE CONFIG');
    assert.equal(btnRipple.getAttribute('data-scramble'), 'RESTORE DEFAULTS', '内存设置按钮 2 必须为 RESTORE DEFAULTS');

    // 3. 验证内存设置默认值（在 HTML 属性中准确物化）
    assert.match(stageHtml2, /id="cfg-max-body-mb"[^>]*value="16"/, '默认请求体上限为 16MB');
    assert.match(stageHtml2, /id="cfg-max-concurrent"[^>]*value="4"/, '默认最大并发流式数为 4');
    assert.match(stageHtml2, /id="cfg-min-disk-free-gb"[^>]*value="1.5"/, '默认磁盘保底预留空间为 1.5GB');
    assert.match(stageHtml2, /id="cfg-queue-timeout-sec"[^>]*value="60"/, '默认排队等待超时时间为 60s');

    // 4. 修改参数并测试 SAVE CONFIG（仅修改项高亮测试）
    const elMb = globalThis.document.getElementById('cfg-max-body-mb');
    const elConc = globalThis.document.getElementById('cfg-max-concurrent');
    const elDisk = globalThis.document.getElementById('cfg-min-disk-free-gb');
    const elTimeout = globalThis.document.getElementById('cfg-queue-timeout-sec');

    // 初始化 mock 节点值
    elMb.value = '16';
    elConc.value = '4';
    elDisk.value = '1.5';
    elTimeout.value = '60';

    // 仅修改 elMb，其他保持默认
    elMb.value = '100';
    await btnChord.fire('click');
    await flush();
    assert.equal(globalThis.WBState.configMemory.maxBodyMb, 100);
    assert.ok(elMb.classes.has('action-feedback-success'), '被修改的输入框必须高亮成功状态');
    assert.ok(!elConc.classes.has('action-feedback-success'), '未被修改的输入框不得添加高亮');
    assert.ok(!btnChord.classes.has('action-feedback-success'), '保存按钮本身严禁变绿');

    // 4.1 超限报错测试（上限 99999）
    elMb.value = '100000';
    await btnChord.fire('click');
    assert.ok(elMb.classes.has('input-error-shake'), '超过 99999 必须触发红色抖动报错');
    assert.ok(!elConc.classes.has('input-error-shake'), '未超限的输入框不得触发报错抖动');
    assert.ok(!btnChord.classes.has('action-feedback-success'), '报错时保存按钮本身严禁变绿');

    // 4.2 全部合法修改
    elMb.value = '100';
    elConc.value = '8';
    elDisk.value = '2.0';
    elTimeout.value = '120';

    await btnChord.fire('click');
    await flush();
    assert.equal(globalThis.WBState.configMemory.maxBodyMb, 100);
    assert.equal(globalThis.WBState.configMemory.maxConcurrent, 8);
    assert.equal(globalThis.WBState.configMemory.minDiskFreeGb, 2.0);
    assert.equal(globalThis.WBState.configMemory.queueTimeoutSec, 120);
    assert.ok(!btnChord.classes.has('action-feedback-success'), '全部修改保存时按钮自身依然不得变绿');

    // 5. 测试 RESTORE DEFAULTS 恢复默认值
    await btnRipple.fire('click');
    assert.equal(globalThis.WBState.configMemory.maxBodyMb, 16);
    assert.equal(globalThis.WBState.configMemory.maxConcurrent, 4);
    assert.equal(globalThis.WBState.configMemory.minDiskFreeGb, 1.5);
    assert.equal(globalThis.WBState.configMemory.queueTimeoutSec, 60);
    assert.equal(elMb.value, '16');
    assert.equal(elConc.value, '4');
    assert.equal(elDisk.value, '1.5');
    assert.equal(elTimeout.value, '60');
    assert.ok(!btnRipple.classes.has('action-feedback-success'), '恢复默认按钮自身不得变绿');

    // 5.1 测试负数输入代表无上限，以及小于 -1 的负数持续触发绿色下划线且按钮不变绿
    elMb.value = '-1';
    elConc.value = '-1';
    elDisk.value = '-1';
    elTimeout.value = '-1';
    await btnChord.fire('click');
    await flush();
    assert.equal(globalThis.WBState.configMemory.maxBodyMb, -1, '负数必须保存为 -1 代表无上限');
    assert.equal(globalThis.WBState.configMemory.maxConcurrent, -1, '负数并发保存为 -1 代表无上限');
    assert.equal(globalThis.WBState.configMemory.minDiskFreeGb, -1, '负数磁盘空间保存为 -1 代表无上限');
    assert.equal(globalThis.WBState.configMemory.queueTimeoutSec, -1, '负数超时保存为 -1 代表无上限');
    assert.ok(elMb.classes.has('action-feedback-success'), '输入 -1 时下划线必须变绿');
    assert.ok(!btnChord.classes.has('action-feedback-success'), '负数保存时按钮本身严禁变绿');
    const v1 = dom.$('page-spec-1');
    assert.ok(v1 && v1.textContent.includes('无上限'), `指标卡应显示无上限，实际为: ${v1?.textContent}`);

    // 测试当当前已经是 -1 时，再次输入小于 -1 的其他负数（如 -2），仍然必须精准变绿反馈且归一化
    elMb.classes.clear();
    elConc.classes.clear();
    elMb.value = '-2';
    await btnChord.fire('click');
    await flush();
    assert.equal(globalThis.WBState.configMemory.maxBodyMb, -1, '小于-1的负数依然归一化为 -1');
    assert.ok(elMb.classes.has('action-feedback-success'), '从 -1 改为 -2 时下划线依然必须变绿');
    assert.ok(!elConc.classes.has('action-feedback-success'), '未改动的项不得变绿');
    assert.ok(!btnChord.classes.has('action-feedback-success'), '输入小于-1负数保存时按钮本身严禁变绿');
    assert.equal(elMb.value, '-1', 'DOM 中的值应归一化为 -1');

    // 恢复默认
    await btnRipple.fire('click');

    // 5.2 验证优化后的超立方体数学几何 (4D Tesseract)
    const geo = module.buildOriginalGeometry('encryption');
    assert.equal(geo.verts.length, 16, '超立方体必须有 16 个顶点');
    assert.equal(geo.edges.length, 32, '超立方体必须有 32 条正交刚性棱线');

    // 6. 严禁 Emoji 符号校验
    const emojiRegex = /[\u{1F600}-\u{1F64F}\u{1F300}-\u{1F5FF}\u{1F680}-\u{1F6FF}\u{1F1E0}-\u{1F1FF}\u{2600}-\u{26FF}\u{2700}-\u{27BF}]/u;
    assert.ok(!emojiRegex.test(stageHtml1), '基础设置页面严禁包含任何 emoji');
    assert.ok(!emojiRegex.test(stageHtml2), '内存设置页面严禁包含任何 emoji');
    for (const msg of notices) {
        assert.ok(!emojiRegex.test(msg), `提示状态文本严禁包含 emoji: ${msg}`);
    }
});
