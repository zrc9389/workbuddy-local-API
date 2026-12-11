import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const html = readFileSync(new URL('./index.html', import.meta.url), 'utf8');
const geo = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8');
const events = readFileSync(new URL('./assets/editorial-events.js', import.meta.url), 'utf8');

test('09 system settings hosts mobile pairing as 3rd sub-tab after memory settings without QR', () => {
    assert.match(html, /data-chapter="encryption"[^>]*>09 系统设置<\/button>/);
    assert.match(html, /data-chapter="customization"[^>]*>10 个性化<\/button>/);
    assert.equal(/data-chapter="mobile"/.test(html), false, 'mobile must not occupy top-level nav');
    assert.match(geo, /encryption:\s*\{ num: '09'/);
    assert.match(geo, /customization:\s*\{ num: '10'/);
    const tabsMatch = geo.match(/data-tab="base"[\s\S]{0,400}data-tab="memory"[\s\S]{0,400}data-tab="mobile"/);
    assert.ok(tabsMatch, 'mobile pairing must sit strictly after base and memory sub-tabs');
    assert.match(geo, />基础设置<\/button>[\s\S]{0,200}>内存设置<\/button>[\s\S]{0,200}>配对设置<\/button>/);
    assert.equal(geo.includes('移动配对设置'), false, 'tab label must be simplified to 配对设置');
    assert.match(geo, /id="mobile-pair-code"/);
    assert.match(geo, /6 位数字配对码/);
    assert.match(geo, /page-spec-1/);
    assert.match(geo, /startMobileCountdown/);
});

test('mobile pairing UI exposes panel endpoints and has no QR generation path', () => {
    assert.match(geo, /\/panel\/api\/mobile\/status/);
    assert.match(geo, /\/panel\/api\/mobile\/pair\/code/);
    assert.match(geo, /\/panel\/api\/mobile\/devices\/revoke/);
    assert.match(geo, /\/panel\/api\/mobile\/tls\/rotate/);
    assert.match(geo, /\/panel\/api\/config/);
    assert.match(geo, /expected_revision/);
    assert.match(geo, /if \(typeof window\.generateMobilePairingCode === 'function'\) window\.generateMobilePairingCode\(\)/);
    assert.equal(/window\.generateMobileCode\b/.test(geo), false, 'must call generateMobilePairingCode, not stale generateMobileCode');
    assert.match(geo, /revoke-mobile-device/);
    const lower = geo.toLowerCase();
    for (const forbidden of ['qrcode', 'qr_code', 'qr-code', 'qrcanvas', '二维码']) {
        assert.equal(lower.includes(forbidden), false, `mobile pairing must not contain ${forbidden}`);
    }
});

test('pairing main view uses spacious 3-column grid with zero-shift editor controls', () => {
    assert.equal(geo.includes('id="mobile-pair-countdown"'), false, 'countdown lives only in the KPI strip');
    assert.equal(geo.includes('[ 生成新的 6 位配对码 ]'), false, 'generate link belongs in the bottom dynamic action');
    assert.equal(geo.includes('data-action="copy-mobile-endpoint"'), false, 'endpoint copy button removed');
    assert.equal(geo.includes('data-action="copy-mobile-spki"'), false, 'SPKI copy button removed');
    assert.equal(geo.includes('仅允许 6 位数字码'), false, 'rule paragraph removed from main pairing view');
    assert.equal(geo.includes('控制面状态'), false, 'inner three-column status row removed');
    assert.equal(geo.includes('text-[50px]'), false, 'pairing code must use the compact readable 36px scale');
    assert.match(geo, /<div class="space-y-6 pt-1 text-left">/);
    assert.match(geo, /class="grid grid-cols-1 md:grid-cols-3 gap-6 items-start"/);
    assert.match(geo, /class="min-w-0 md:col-span-1"/);
    assert.match(geo, /class="min-w-0 md:col-span-2"/);
    assert.match(geo, /class="h-9 flex items-center"/);
    assert.match(geo, /class="flex items-center justify-between gap-3 h-5 mb-2 whitespace-nowrap"/);
    assert.match(geo, /class="flex items-center justify-between gap-4 h-5 mb-2 whitespace-nowrap"/);
    assert.match(geo, /class="pt-4 border-t border-white\/10"/);
    assert.match(geo, /class="min-h-\[2rem\] flex items-center"/);
    assert.match(geo, /text-\[9\.5px\] tracking-\[0\.14em\] text-white\/38 mb-2 whitespace-nowrap">6 位数字配对码/);
    assert.match(geo, /id="mobile-pair-code" class="text-\[36px\] leading-none font-\['Space_Grotesk'\] tracking-\[0\.16em\] selectable-text/);
    assert.match(geo, /id="mobile-endpoint-text" class="w-full text-\[14px\] font-\['Space_Grotesk'\] tracking-wide text-white\/85 truncate selectable-text" title="/);
    assert.match(geo, /id="mobile-public-endpoint" class="editorial-input w-full h-8 text-\[13px\] font-mono py-0"/);
    assert.match(geo, /data-action="edit-mobile-endpoint"/);
    assert.match(geo, /data-action="save-mobile-endpoint"/);
    assert.match(geo, /data-action="restore-mobile-endpoint"/);
    assert.match(geo, /data-action="cancel-mobile-endpoint"/);
    assert.match(geo, /data-action="begin-mobile-tls-rotate"/);
    assert.match(geo, /data-action="confirm-mobile-tls-rotate"/);
    assert.match(geo, /data-action="cancel-mobile-tls-rotate"/);
    assert.match(geo, /public_endpoint/);
    assert.match(geo, /id="mobile-public-endpoint"/);
    assert.match(events, /globalObj\.saveMobileEndpoint/);
    assert.match(geo, /data-action="save-mobile-endpoint">\[ 保存 \][\s\S]{0,260}data-action="restore-mobile-endpoint">\[ 自动 \][\s\S]{0,260}data-action="cancel-mobile-endpoint">\[ 取消 \]/);
    assert.match(geo, /确认轮换？[\s\S]{0,260}data-action="confirm-mobile-tls-rotate">\[ 确认 \][\s\S]{0,260}data-action="cancel-mobile-tls-rotate">\[ 取消 \]/);
    assert.match(geo, /id="mobile-spki-text" class="w-full text-\[13\.5px\] font-mono tracking-wide text-white\/80 break-all md:break-normal md:truncate selectable-text" title="/);
    assert.equal((geo.match(/class="h-9 flex items-center"/g) || []).length, 2, 'endpoint and pairing-code slots must both use fixed 36px height');
    const endpointInputIndex = geo.indexOf('id="mobile-public-endpoint"');
    const endpointSaveIndex = geo.indexOf('data-action="save-mobile-endpoint"');
    const endpointCancelIndex = geo.indexOf('data-action="cancel-mobile-endpoint"');
    assert.ok(endpointSaveIndex >= 0 && endpointSaveIndex < endpointInputIndex, 'save control must stay in the endpoint header above the fixed value slot');
    assert.ok(endpointCancelIndex >= 0 && endpointCancelIndex < endpointInputIndex, 'cancel must not stack below the endpoint input');
    const spkiValueIndex = geo.indexOf('id="mobile-spki-text"');
    const tlsConfirmIndex = geo.indexOf('data-action="confirm-mobile-tls-rotate"');
    assert.ok(tlsConfirmIndex >= 0 && tlsConfirmIndex < spkiValueIndex, 'TLS confirmation controls must stay on the SPKI header line');
});

test('devices sub-view paginates active devices and swaps bottom actions', () => {
    const devicesBlock = geo.match(/if \(WBState\.mobileView === 'devices'\) \{\s*const pageSize = Number\(m\.devicePageSize\)[\s\S]*?\n\s*\} else \{/);
    assert.ok(devicesBlock, 'devices render branch must exist');
    assert.match(geo, /WBState\.mobileView === 'devices'/);
    assert.match(geo, /renderPagerControls\(WBState\.mobile\.devicePage \|\| 0, totalPages, 'changeMobileDevicePage', totalPages > 1\)/);
    assert.match(geo, /devicePageSize:\s*4/);
    assert.match(geo, /window\.changeMobileDevicePage/);
    assert.match(geo, /\[ GENERATE CODE \]/);
    assert.match(geo, /\[ UNBIND DEVICES \]/);
    assert.match(geo, /\[ <- PAIRING \]/);
    assert.match(geo, /\[ \\u21BB REFRESH \]/);
    assert.match(devicesBlock[0], /class="editorial-row mobile-device-row flex flex-col gap-1 py-2\.5 text-xs/);
    assert.match(devicesBlock[0], /md:grid md:items-center md:gap-x-3/);
    assert.match(devicesBlock[0], /text-\[13px\] text-white\/85 truncate selectable-text/);
    assert.match(devicesBlock[0], /text-\[11\.5px\] text-white\/65 truncate/);
    assert.match(devicesBlock[0], /text-\[11\.5px\] text-white\/55 font-mono truncate/);
    assert.match(devicesBlock[0], /text-\[11px\] text-white\/40 font-mono whitespace-nowrap/);
    assert.match(devicesBlock[0], /<span>\$\{platform\}<\/span> · <span>\$\{maskedIp\}<\/span> · <span class="text-\[11px\]">\$\{seen\}<\/span>/);
    assert.match(devicesBlock[0], /class="py-8 text-xs text-white\/35 text-left">尚未配对任何安卓设备/);
    assert.doesNotMatch(devicesBlock[0], /已配对设备|仅活动设备|设备名称|最近 IP|最近活跃|>操作</);
    assert.match(geo, /WBState\.mobileView = 'devices'/);
    assert.match(geo, /WBState\.mobileView = 'pairing'/);
    assert.match(geo, /if \(WBState\.mobileView === 'devices'\) \{\s*t1 = '\[ \\u21BB REFRESH \]';\s*t2 = '\[ <- PAIRING \]';/);
    assert.match(geo, /t1 = '\[ GENERATE CODE \]';\s*t2 = '\[ UNBIND DEVICES \]';/);
    assert.match(geo, /if \(WBState\.mobileView === 'devices'\) \{\s*if \(typeof window\.refreshMobilePairingStatus === 'function'\) \{\s*window\.refreshMobilePairingStatus\(\{\s*animate:\s*true,\s*notify:\s*true,\s*triggerNote:\s*true\s*\}\);\s*\}\s*return;/);
    assert.match(geo, /requestStageTransition\('tab-swap'\)/);
    assert.match(geo, /if \(WBState\.mobileView === 'devices'\) \{\s*WBState\.mobileView = 'pairing';/);
});

test('pairing views include static CSS fallbacks for every dynamic utility used', () => {
    for (const selector of [
        '.md\\:grid-cols-3',
        '.md\\:col-span-1',
        '.md\\:col-span-2',
        '.h-9',
        '.h-8',
        '.h-5',
        '.pt-4',
        '.py-8',
        '.py-0',
        '.text-\\[36px\\]',
        '.text-\\[14px\\]',
        '.text-\\[13\\.5px\\]',
        '.min-h-\\[2rem\\]',
        '.md\\:break-normal',
        '.md\\:truncate',
        '.text-white\\/38',
        '.text-white\\/80',
        '.text-amber-300',
        '.hover\\:text-amber-200',
        '.mobile-device-row'
    ]) {
        assert.ok(html.includes(selector), `index.html must define ${selector}`);
    }
});
