import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const html = readFileSync(new URL('./index.html', import.meta.url), 'utf8');
const geometric = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8');

test('frontend built-in version fallback is 3.2.0', () => {
  assert.match(geometric, /coreVersion:\s*'3\.2\.0'/);
  assert.match(geometric, /WBState\.coreVersion\s*\|\|\s*'3\.2\.0'/);
});

test('current geometry frontend exposes only the local session API families', () => {
  const sources = html + '\n' + geometric;
  const requestPaths = [...sources.matchAll(/(?:safeApiFetch|fetch)\(\s*(['"])([^'"]+)\1/g)]
    .map(([, , path]) => path);
  for (const path of [
    '/api/preload-bundle', '/auth/session', '/auth/login', '/auth/logout', '/auth/password',
    '/panel/api/overview', '/panel/api/meta/nodes', '/panel/api/packages',
    '/panel/api/request_logs', '/panel/api/accounts/',
    '/panel/api/meta/subscriptions', '/panel/api/customization', '/panel/api/update/check',
    '/panel/api/update/apply', '/panel/api/models', '/panel/api/refresh', '/panel/api/egress/default',
  ]) {
    assert.ok(requestPaths.some(requestPath => requestPath === path || requestPath.startsWith(path + '?')), 'missing frontend API family: ' + path);
  }
  assert.match(sources, /`\/panel\/api\/login\/poll\?state=\$\{st\}`/);
  assert.ok(requestPaths.length > 0, 'frontend must issue requests through the local API transport');
  assert.ok(requestPaths.every(path => path.startsWith('/')), 'frontend API requests must stay same-origin');
  assert.doesNotMatch(sources, /Authorization\s*:/i);
});

test('refresh and deletion use the backend response contract', () => {
  const refreshStart = geometric.indexOf('async function triggerGlobalDataRefresh() {');
  const refreshEnd = geometric.indexOf("document.getElementById('btn-refresh-all')", refreshStart);
  assert.ok(refreshStart >= 0 && refreshEnd > refreshStart, 'missing refresh handler');
  const refresh = geometric.slice(refreshStart, refreshEnd);
  assert.match(refresh, /safeApiFetch\('\/panel\/api\/refresh'/);
  assert.match(refresh, /result\.ok\s*!==\s*true/);
  assert.match(refresh, /Object\.entries\(result\.components \|\| \{\}\)/);

  const deleteStart = geometric.indexOf('window.deleteAccountItem = async function(uid) {');
  assert.ok(deleteStart >= 0, 'missing account deletion handler');
  const deletion = geometric.slice(deleteStart, geometric.indexOf("document.getElementById('btn-about')", deleteStart));
  assert.match(deletion, /safeApiFetch\('\/panel\/api\/accounts\/' \+ encodeURIComponent\(uid\) \+ '\/remove'/);
  assert.match(deletion, /result\.ok\s*!==\s*true/);
});

test('mutating frontend calls keep same-origin credentials and CSRF session handling', () => {
  assert.match(geometric, /credentials:\s*['"]same-origin['"]/);
  assert.match(geometric, /X-CSRF-Token/);
  assert.match(geometric, /\/auth\/logout/);
  assert.match(geometric, /\/panel\/api\/customization/);
});

test('runtime inline page uses the documented API paths and methods', () => {
  const found = [...geometric.matchAll(/(?:safeApiFetch|fetch)\(\s*(['"`])([^'"`]+)\1\s*(?:\s*\+\s*encodeURIComponent\(uid\)\s*\+\s*'\/remove')?\s*(?:,\s*(\{[\s\S]*?\}))?/g)]
    .filter(([, , path]) => path.startsWith('/'))
    .map(([, , path, options = '']) => [path.replace(/\$\{[^}]+\}/g, '{state}'), /method\s*:\s*['"]POST['"]/i.test(options) ? 'POST' : 'GET']);
  const expected = [
    ['GET','/api/preload-bundle'], ['GET','/api/telemetry'], ['GET','/auth/session'], ['POST','/auth/login'],
    ['POST','/auth/logout'], ['POST','/auth/password'], ['GET','/panel/api/overview'],
    ['GET','/panel/api/meta/nodes'], ['GET','/panel/api/preferences'], ['GET','/panel/api/packages'], ['GET','/panel/api/request_logs?id={state}'], ['GET','/panel/api/request_logs?summary=1&limit=500'], ['GET','/panel/api/customization'],
    ['GET','/panel/api/login/poll?state={state}'], ['POST','/panel/api/meta/subscriptions'],
    ['POST','/panel/api/customization'], ['GET','/panel/api/egress'], ['GET','/panel/api/egress/default'], ['POST','/panel/api/egress/default'], ['POST','/panel/api/update/check'], ['POST','/panel/api/update/apply'],
    ['GET','/panel/api/models'], ['GET','/panel/api/music'], ['POST','/panel/api/music/upload'], ['POST','/panel/api/music/action'], ['POST','/panel/api/refresh'], ['POST','/panel/api/accounts/'],
    ['GET','/panel/api/accounts/'], ['GET','/panel/api/accounts/export'], ['GET','/panel/api/meta/accounts/'],
    ['GET','/panel/api/meta/subscriptions'], ['GET','/panel/api/usage?hours=24'], ['GET','/panel/api/usage?hours=6'], ['GET','/panel/api/usage?hours=24&model={state}'],
    ['GET','/panel/api/maintenance/status'], ['POST','/panel/api/maintenance/run'],
    ['GET','/panel/api/meta/tests'], ['POST','/panel/api/accounts/import'], ['POST','/panel/api/meta/tests'], ['POST','/panel/api/login/start'], ['POST','/panel/api/models/refresh'],
    ['POST','/panel/api/preferences'],
    ['POST','/panel/api/maintenance/pause'],
    ['GET','/panel/api/tasks/schedule'], ['POST','/panel/api/tasks/schedule'],
    ['GET','/panel/api/mobile/status'], ['POST','/panel/api/mobile/pair/code'], ['POST','/panel/api/mobile/devices/revoke'], ['POST','/panel/api/mobile/tls/rotate'], ['POST','/panel/api/config'],
  ];
  for (const [method,path] of expected) {
    assert.ok(found.some(([p,m]) => p === path && m === method), `${method} ${path} missing`);
  }
  assert.deepEqual([...new Set(found.map(([p,m]) => `${m} ${p}`))].sort(), expected.map(([m,p]) => `${m} ${p}`).sort());
});

test('runtime page request and response fields stay bound to the contract', () => {
  for (const pattern of [
    /JSON\.stringify\(\{\s*password:\s*entered\s*\}\)/,
    /JSON\.stringify\(\{\s*old_password:\s*oldVal,\s*new_password:\s*newVal,\s*confirm_password:\s*repVal\s*\}\)/,
    /JSON\.stringify\(\{\s*url:\s*urlVal,\s*name:\s*nameVal\s*\}\)/,
    /JSON\.stringify\(\{\s*customization:\s*nextCustomization\s*\}\)/,
    /bundle\.ciphertext\s*\|\|\s*!bundle\.iv/,
    /loginRes\.authenticated/, /loginRes\.csrf_token/,
    /ov\.uptime_sec/, /ov\.accounts/, /eg\.nodes/, /logs\.entries/,
    /res\.done\s*===\s*true\s*\|\|\s*res\.success\s*===\s*true/,
    /result\.components\s*\|\|\s*\{\}/,
  ]) assert.match(geometric, pattern);
});

test('log detail fetch failure closes the loading state and keeps the raw response', async () => {
  const start = geometric.indexOf('window.selectLogDetail = async (id) => {');
  const end = geometric.indexOf('window.exportIncidentLogsJson =', start);
  assert.ok(start >= 0 && end > start, 'missing selectLogDetail source');
  const item = { id: 'req-404', detailLoaded: false, raw: '' };
  const renders = [];
  const context = vm.createContext({
    window: {},
    WBState: { logs: [item], selectedLogId: '', currentChapter: 'logs' },
    IS_PROD_ENV: true,
    safeApiFetch: async () => ({ error: 'request log not found' }),
    notifyEditorialStatus() {},
    renderEditorialStage: (animate, deferred) => renders.push([animate, deferred]),
    encodeURIComponent,
  });
  vm.runInContext(geometric.slice(start, end), context);
  await context.window.selectLogDetail('req-404');
  assert.equal(item.detailLoaded, true);
  assert.equal(item.detailError, '未能拉取到日志详情');
  assert.match(item.raw, /request log not found/);
  assert.deepEqual(renders.at(-1), [false, true]);
});
