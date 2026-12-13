import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const html = readFileSync(new URL('./assets/geometric.js', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const accountImportNoticeSource = (html.match(/export function accountImportNotice\([\s\S]*?\n\}\n/) || [''])[0]
  .replace(/^export\s+/, '');
assert.ok(accountImportNoticeSource, 'missing accountImportNotice helper');
function functionSource(startMarker, endMarker) {
  const start = html.indexOf(startMarker);
  assert.notEqual(start, -1, `missing inline handler: ${startMarker}`);
  const end = html.indexOf(endMarker, start);
  assert.ok(end > start, `missing inline handler boundary: ${endMarker}`);
  return html.slice(start, end);
}
function runFunction(source, name, globals) {
  const context = vm.createContext(globals);
  return vm.runInContext(`${accountImportNoticeSource}\n${source}; ${name}`, context);
}

function readChapterMeta() {
  const start = html.indexOf('const CHAPTER_META = {');
  assert.notEqual(start, -1, 'missing CHAPTER_META');
  const endMarker = '\n        };';
  const end = html.indexOf(endMarker, start);
  assert.ok(end > start, 'missing CHAPTER_META boundary');
  return vm.runInNewContext(`${html.slice(start, end + endMarker.length)}; CHAPTER_META`, {});
}

function buildGeometry(geoId) {
  const factory = runFunction(
    functionSource('        function buildOriginalGeometry(geoId) {', '        // ==================== 框内三维平滑插值变形与纯虚线连接状态机 ===================='),
    'buildOriginalGeometry',
    { Math },
  );
  return JSON.parse(JSON.stringify(factory(geoId)));
}

test('scheduler reuses the exact tasks cross-frame geometry', () => {
  const tasks = buildGeometry('tasks');
  const scheduler = buildGeometry('scheduler');
  assert.deepEqual(scheduler, tasks);
  assert.equal(scheduler.verts.length, tasks.verts.length);
  assert.equal(scheduler.edges.length, tasks.edges.length);
  assert.ok(scheduler.verts.length < 32, 'scheduler must not use the 32-vertex star model');
});

test('gateway reuses the exact overview obelisk geometry', () => {
  const overview = buildGeometry('overview');
  const gateway = buildGeometry('gateway');
  const fallback = buildGeometry('unknown-chapter');
  assert.deepEqual(gateway, overview);
  assert.deepEqual(fallback, overview);
  assert.equal(gateway.verts.length, overview.verts.length);
  assert.equal(gateway.edges.length, overview.edges.length);
  assert.equal(Math.max(...gateway.verts.map(([, y]) => Math.abs(y))), 64);
});

test('chapter metadata maps gateway and scheduler to canonical geometry ids', () => {
  const meta = readChapterMeta();
  assert.equal(meta.scheduler.geoId, 'tasks');
  assert.equal(meta.scheduler.geoLabel, 'CROSS FRAME');
  assert.equal(meta.gateway.geoId, 'overview');
  assert.equal(meta.gateway.geoLabel, 'OBELISK');
  assert.doesNotMatch(html, /KEPLER STAR|STELLATED DODECAHEDRON|32-VERTEX|小星状十二面体|CONDUIT SLAB/);
});

test('step detail keeps one title divider and one flat priority-sorted group', () => {
  const detail = functionSource('const detailRows = [...failRows, ...doneRows, ...skipRows]', 'const renderFlatRows =');
  assert.match(html, /justify-between items-center border-b border-white\/10 pb-2\.5/);
  assert.match(detail, /sort\(\(a, b\) => a\.rank - b\.rank\)/);
  assert.doesNotMatch(detail, /失败账号及原因|已完成账号明细|跳过账号明细/);
  assert.match(html, /const renderFlatRows = rows => `<div class="step-detail-group">/);
});

test('expiry cursor keeps its last selected point on mouseout and redraw', () => {
  const state = {packageModelHoverIdx: -1};
  const line = {attrs: {}, setAttribute(k, v) { this.attrs[k] = v; }};
  const readout = {textContent: ''};
  const points = [{day: 1, survival: 90, expAcc: 1, packs: 2, x: 40}, {day: 3, survival: 80, expAcc: 2, packs: 3, x: 110}];
  const handler = runFunction(functionSource('    window.hoverPackageModelPoint = (idx) => {', '    window.hoverAccountModelPoint = (idx) => {'), 'window.hoverPackageModelPoint', {
    window: {}, WBState: state, getWeibullModelPoints: () => points,
    document: {getElementById: id => id === 'pkg-model-cursor' ? line : readout}, setVertexHover() {}, Number,
  });
  handler(0);
  handler(-1);
  assert.equal(state.packageModelHoverIdx, 0);
  assert.equal(line.attrs.x1, 40);
  assert.match(readout.textContent, /1天/);
  assert.match(html, /points[Math.max(0, Math.min(points.length - 1, WBState.packageModelHoverIdx))]/);
});

test('actual geometry account delete requires confirmation, calls backend and only mutates after success', async () => {
  const calls = [], notices = [];
  const account = {uid: 'acct-1', name: 'Primary'};
  const state = {accounts: [account], accountPage: 0, frozenAccountNodeIds: ['stale'], frozenAccountNodesUid: 'acct-1'};
  let cacheClears = 0;
  let accepted = false, response = {ok: true};
  const handler = runFunction(
    functionSource('window.deleteAccountItem = async function(uid) {', '        document.getElementById(\'btn-about\')'),
    'window.deleteAccountItem',
    {
      window: {confirm: message => { return accepted; }},
      WBState: state, IS_PROD_ENV: true,
      safeApiFetch: async (...args) => { calls.push(args); return response; },
      soundscape: {triggerTileNote() {}},
      notifyEditorialStatus: value => notices.push(value),
      updateEditorialKeyFigures() {}, renderEditorialStage() {}, Math, encodeURIComponent,
      clearAccountNodeOrderCache: () => { cacheClears++; state.frozenAccountNodeIds = null; state.frozenAccountNodesUid = null; },
      feedbackTarget: null, revisionConflictEpoch: 0,
      beginActionFeedback: () => { const finish = () => {}; finish.locked = false; return finish; },
    },
  );
  await handler('acct-1');
  assert.equal(state.accounts.length, 1, 'cancel keeps the account in view');
  assert.equal(calls.length, 0);
  assert.match(functionSource('window.deleteAccountItem = async function(uid) {', '        document.getElementById(\'btn-about\')'), /window\.confirm/);

  accepted = true; response = {ok: false};
  await handler('acct-1');
  assert.equal(state.accounts.length, 1, 'backend failure keeps the account in view');
  assert.equal(calls[0][0], '/panel/api/accounts/acct-1/remove');
  assert.match(notices.at(-1), /DELETE FAILED/);

  response = {ok: true};
  await handler('acct-1');
  assert.equal(state.accounts.length, 0, 'successful backend delete updates the UI');
	  assert.equal(cacheClears, 1, 'successful delete clears the frozen node order');
	  assert.equal(state.frozenAccountNodeIds, null);
});

test('actual geometry refresh calls the component endpoint and treats partial results as failure state', async () => {
  const calls = [], notices = [], frameStates = [];
  const components = {balance: {ok: true}, usage: {ok: true}, errors: {ok: true}, packages: {ok: false}};
  const refresh = runFunction(
    functionSource('        async function syncLocalPanelData() {', '        document.getElementById(\'btn-refresh-all\')'),
    'syncLocalPanelData',
    {
      feedbackTarget: null,
      beginActionFeedback: () => { frameStates.push('busy'); return state => frameStates.push(state); },
      setPreviewFrameState: state => frameStates.push(state),
      soundscape: {triggerTileNote() {}}, IS_PROD_ENV: true,
      safeApiFetch: async (url, options) => { calls.push([url, options]); return {ok: true, components}; },
      syncOverviewData() {}, syncEgressData() {}, syncPackagesData() {}, syncLogsData() {}, syncUsageData() {},
      notifyEditorialStatus: value => notices.push(value),
      Promise, Object, pageTransition: {state: 'IN_PAGE'}, renderEditorialStage() {},
      setTimeout: fn => { fn(); return 1; },
    },
  );
  await refresh();
  assert.equal(calls[0][0], '/panel/api/refresh');
  assert.equal(calls.length, 6);
  assert.ok(calls.some(([url]) => url === '/panel/api/usage?hours=24'));
  assert.match(notices.at(-1), /本地数据部分同步/);
  assert.match(notices.at(-1), /积分构成/);
  assert.ok(frameStates.includes('error'), 'partial result must not flash success');
});

test('local sync applies partial snapshots and refreshes active 6H usage without upstream balance wording', async () => {
  const calls = [], applied = [], notices = [], finishStates = [];
  const refresh = runFunction(
    functionSource('        async function syncLocalPanelData() {', '        document.getElementById(\'btn-refresh-all\')'),
    'syncLocalPanelData',
    {
      feedbackTarget: null,
      beginActionFeedback: () => { const finish = state => finishStates.push(state); finish.locked = false; return finish; },
      soundscape: {triggerTileNote() {}}, IS_PROD_ENV: true,
      WBState: {usageRange: '6H'}, usageRangeRequestSeq: 0,
      safeApiFetch: async (url, options) => {
        calls.push([url, options]);
        if (url === '/panel/api/refresh') return {
          ok: false, partial: true,
          components: {
            balance: {ok: true, total: 3, completed: 2, failed: 1, failed_accounts: [{name: 'Broken-A'}]},
            usage: {ok: false}
          },
          snapshot: {
            overview: {accounts: [{uid: 'u1', credits: 9}]},
            nodes: {nodes: [{id: 'n1'}]},
            packages: {accounts: [{uid: 'u1', credits: 9, credits_total: 20, credits_estimated: true, packages: []}]},
            logs: {entries: []},
            usage: {totals: {prompt_tokens: 1, completion_tokens: 2}, by_model: [], series: []}
          }
        };
        if (url === '/panel/api/usage?hours=6') return {totals: {prompt_tokens: 3, completion_tokens: 4}, by_model: [{key: 'M6'}], series: []};
        return null;
      },
      syncOverviewData: value => applied.push(['overview', value]),
      syncEgressData: value => applied.push(['nodes', value]),
      syncPackagesData: value => applied.push(['packages', value]),
      syncLogsData: value => applied.push(['logs', value]),
      syncUsageData: (value, range) => applied.push(['usage', value, range]),
      notifyEditorialStatus: value => notices.push(value),
      Promise, Object, pageTransition: {state: 'IN_PAGE'}, renderEditorialStage() { applied.push(['render']); },
    },
  );
  await refresh();
  assert.deepEqual(calls.map(([url]) => url), ['/panel/api/refresh', '/panel/api/usage?hours=6']);
  assert.deepEqual(applied.map(item => item[0]), ['overview', 'nodes', 'packages', 'logs', 'usage', 'usage', 'render']);
  assert.equal(applied[4][2], '24H');
  assert.equal(applied[5][2], '6H');
  assert.match(notices.at(-1), /本地数据部分同步[\s\S]*快照已更新/);
  assert.match(notices.at(-1), /用量存储/);
  assert.doesNotMatch(notices.at(-1), /Broken-A|账号额度或出口/);
  assert.equal(finishStates.at(-1), 'error');
});

test('maintenance results escape markup and avoid repainting unchanged state', () => {
  const frames = [];
  const state = {currentChapter:'tasks', accounts: [{uid: 'test-uid', name: 'Test Account', region: 'CN'}], tasks: {running: false}};
  const sync = runFunction(
    functionSource('        let maintenanceFingerprint =', '        async function triggerBackendPreload() {'),
    '({ syncMaintenanceData, escapeDisplayText })', {WBState: state, JSON, String, Math, setPreviewFrameState: value => frames.push(value)},
  );
  const payload = {running: false, paused: false, steps: [{name: 'checkin', state: 'failed', total: 1, failed: 1, accounts: [{uid: 'test-uid', state: 'failed', message: '<img src=x onerror=alert(1)>'}]}]};
  assert.equal(sync.syncMaintenanceData(payload), true);
  assert.equal(sync.syncMaintenanceData(payload), false);
  assert.equal(state.tasks.steps[0].failures[0].region, 'CN');
  assert.equal(sync.escapeDisplayText(state.tasks.steps[0].failures[0].reason), '&lt;img src=x onerror=alert(1)&gt;');
  sync.syncMaintenanceData({...payload, running: true});
  sync.syncMaintenanceData(payload);
  assert.deepEqual(frames, ['busy', 'error']);
});

test('maintenance start reports conflict and authentication failures distinctly', async () => {
  const notices = [];
  let statusCode = 409;
  let synced = null;
  const start = runFunction(
    functionSource('        let maintenanceStarting = false;', '        function runFourStepPipeline() {'),
    'startMaintenance',
    {
      window: {}, csrfToken: 'csrf', AbortSignal,
      fetch: async () => ({status: statusCode, ok: false}),
      safeApiFetch: async () => ({running: true, steps: []}),
      syncMaintenanceData: value => { synced = value; },
      renderEditorialStage() {}, notifyEditorialStatus: value => notices.push(value),
      feedbackTarget: null,
      beginActionFeedback: () => { const finish = () => {}; finish.locked = false; return finish; },
    },
  );
  await start();
  assert.equal(synced.running, true);
  assert.match(notices.at(-1), /正在运行/);
  statusCode = 403;
  await start();
  assert.match(notices.at(-1), /重新登录/);
});

test('embedded boot and audio contracts are tied to backend bootstrap and looping playback', () => {
  assert.match(html, /async function triggerBackendPreload()/);
  assert.match(html, /safeApiFetch\('\/api\/preload-bundle'/);
  assert.match(html, /backendPreloadSuccess/);
  assert.match(html, /const MAX_LOADING_WAIT_MS = 6000/);
  assert.match(html, /newAudio.loop = false/);
  assert.match(html, /audioGeneration/);
  assert.match(html, /ENTER A NAME AND SELECT AN AUDIO FILE/);
  assert.doesNotMatch(html, /10 \* 1024 \* 1024/);
  assert.match(html, /safeApiFetch\('\/panel\/api\/customization'/);
  assert.ok(html.includes('MUSIC // SAVE FAILED'));
});

test('music upload retains the previous state on failure and sends the original file', async () => {
  const calls = [], notices = [];
  const file = {name:'track.FLAC', type:'', size:30 * 1024 * 1024};
  const state = {customization:{musicList:[{id:'m-default'}], activeMusicId:'m-default', randomMusic:false, isAdding:true}};
  let success = false;
  const save = runFunction(functionSource('        let musicQueue =', '        async function saveCustomSlogan()'), 'saveCustomMusic', {
    document:{getElementById:id => id === 'custom-music-name-input' ? {value:'新音频'} : {files:[file]}},
    WBState:state, Promise, encodeURIComponent, setTimeout: fn => fn(),
    revisionConflictEpoch: 0,
    safeApiFetch: async (...args) => { calls.push(args); return success ? {musicList:[{id:'new'}],activeMusicId:'m-default',randomMusic:false} : null; },
    beginActionFeedback: () => () => {}, setPreviewFrameState(){}, notifyEditorialStatus: value => notices.push(value), soundscape:{triggerTileNote(){}},
    updateEditorialKeyFigures(){},renderEditorialStage(){},syncDynamicBottomButtons(){}
  });
  await save(); assert.equal(state.customization.musicList[0].id,'m-default'); assert.match(notices.at(-1),/SAVE FAILED/);
  success=true; await save(); assert.equal(state.customization.musicList[0].id,'new');
  assert.equal(calls[1][1].body,file); assert.equal(calls[1][1].headers['Content-Type'],'audio/flac');
});


test('shared action feedback follows outcomes and ignores stale concurrent results', () => {
  const states = [], timers = [], listeners = {};
  const classes = () => { const values = new Set(); return {values, add: x => values.add(x), remove: (...xs) => xs.forEach(x => values.delete(x))}; };
  const row = {classList: classes()};
  const button = {classList: classes(), closest: () => row};
  const helper = runFunction(
    functionSource('        let feedbackTarget = null;', '        window.setPreviewFrameState = setPreviewFrameState;'),
    'beginActionFeedback',
    {document: {addEventListener: (name, fn) => { listeners[name] = fn; }}, setPreviewFrameState: state => states.push(state), setTimeout: fn => timers.push(fn), inFlightActionKeys: new Set(), feedbackTarget: null}
  );
  const first = helper(button);
  assert.ok(button.classList.values.has('action-feedback-busy'));
  const second = helper(button);
  first('error');
  assert.ok(button.classList.values.has('action-feedback-busy'));
  assert.deepEqual(states, ['busy', 'busy']);
  second('success');
  assert.ok(row.classList.values.has('action-feedback-success'));
  assert.equal(states.at(-1), 'success');
  timers.forEach(fn => fn());
  assert.equal(button.classList.values.size, 0);
});

test('isolated account enable failure shows error without changing state', async () => {
  const notices = [], frames = [], feedbackTargets = [], account = {uid:'u', manualOn:false, state:'BLOCKED'};
  const window = {};
  const clicked = {dataset:{action:'toggle-account-manual', uid:'u'}, closest:() => null};
  const handler = runFunction(functionSource('window.toggleAccountManual = async (uid, el = feedbackTarget) => {', '            window.bindAccountEgress = async'), 'window.toggleAccountManual', {
    window, WBState:{accounts:[account]}, safeApiFetch:async () => null,
    beginActionFeedback: el => { feedbackTargets.push(el); return x => frames.push(x); }, notifyEditorialStatus:x => notices.push(x), encodeURIComponent,
  });
  await handler('u', clicked);
  assert.equal(account.manualOn, false);
  assert.equal(feedbackTargets[0], clicked);
  assert.equal(frames[0], 'error');
  assert.match(notices[0], /重新授权/);
});

test('credential import submits JSON and only closes after success', async () => {
  const window = {}, input = {value:'{"uid":"fake","accessToken":"fake"}'}, calls = [], notices = [];
  const state = {accountSubmode:'INGEST'};
  let result = null;
  const handler = runFunction(functionSource('window.importFromPastedCallbackUrl = async () => {\n                const input', '            window.probeSingleNode = '), 'window.importFromPastedCallbackUrl', {
    window, document:{getElementById:()=>input}, WBState:state, JSON, setTimeout: fn => fn(),
    safeApiFetch:async (...args)=>{calls.push(args); return result}, beginActionFeedback: () => () => {},
    notifyEditorialStatus:x=>notices.push(x), loadAuthenticatedPanelData:async()=>{}, renderEditorialStage(){},
  });
  await handler();
  assert.equal(state.accountSubmode,'INGEST');
  assert.match(notices.at(-1),/失败/);
  result = {ok:true};
  await handler();
  assert.equal(calls[0][0], '/panel/api/accounts/import');
  assert.equal(state.accountSubmode,null);
  assert.equal(input.value,'');
});

test('feedback rebinds to the same node after redraw and finishes on the new element', () => {
  const states = [], timers = [], candidates = [];
  const classes = () => { const values = new Set(); return {values, add: x => values.add(x), remove: (...xs) => xs.forEach(x => values.delete(x))}; };
  const make = id => ({dataset:{action:'probe-node', nodeId:id}, classList:classes(), closest:()=>null});
  const old = make('a'), unrelated = make('b'), next = make('a');
  const helper = runFunction(functionSource('        let feedbackTarget = null;', '        window.setPreviewFrameState = setPreviewFrameState;'), 'beginActionFeedback', {
    document:{addEventListener(){}, querySelectorAll:()=>candidates}, setPreviewFrameState:x=>states.push(x), setTimeout:fn=>timers.push(fn), inFlightActionKeys:new Set(), feedbackTarget:null
  });
  const finish = helper(old);
  candidates.push(unrelated, next);
  finish.rebind();
  assert.ok(next.classList.values.has('action-feedback-busy'));
  assert.equal(unrelated.classList.values.size, 0);
  finish('error');
  assert.ok(next.classList.values.has('action-feedback-error'));
  assert.equal(states.at(-1), 'error');
  timers.forEach(fn=>fn());
  assert.equal(next.classList.values.size, 0);
});

test('node batch keeps its large button unchanged and ring reflects actual bound timeouts', async () => {
  const frames=[], feedback=[];
  const state={egressTab:'NODES',nodes:[],_egressRefreshing:false};
  let nodes=[{id:'ok',status:'ok',binding_count:1},{id:'bad',status:'timeout',binding_count:0}];
  const refresh=runFunction(functionSource('        async function refreshEgressView(', '        function handleViewportScaleSync()'), 'refreshEgressView', {
    WBState:state, setPreviewFrameState:x=>frames.push(x), beginActionFeedback:()=>{feedback.push('paint'); const f=(...v)=>feedback.push(v);f.rebind=()=>{};return f},
    safeApiFetch:async url=>url.endsWith('/tests')?{id:'job',running:false,total:2,completed:2,failed:1}: {nodes},
    syncEgressData:data=>{state.nodes=data.nodes.map(n=>({...n,timeout:n.status==='timeout',bindingCount:n.binding_count}))},
    notifyEditorialStatus(){},renderEditorialStage(){},loadAuthenticatedPanelData:async()=>{},setTimeout,Promise
  });
  await refresh(); assert.deepEqual(frames,['busy','success']); assert.equal(feedback.length,0);
  nodes=[{id:'ok',status:'ok',binding_count:1},{id:'bad',status:'timeout',binding_count:1}];
  await refresh(); assert.equal(frames.at(-1),'error'); assert.equal(feedback.length,0);
  nodes=[{id:'ok',status:'ok',binding_count:0},{id:'bad',status:'error',binding_count:1}];
  await refresh(); assert.equal(frames.at(-1),'error'); assert.equal(feedback.length,0);
  nodes=[{id:'ok',status:'ok',binding_count:1},{id:'bad',status:'error',binding_count:0}];
  await refresh(); assert.equal(frames.at(-1),'success'); assert.equal(feedback.length,0);
  const refreshAllFail=runFunction(functionSource('        async function refreshEgressView(', '        function handleViewportScaleSync()'), 'refreshEgressView', {
    WBState:state, setPreviewFrameState:x=>frames.push(x), beginActionFeedback:()=>{feedback.push('paint'); const f=(...v)=>feedback.push(v);f.rebind=()=>{};return f},
    safeApiFetch:async url=>url.endsWith('/tests')?{id:'job',running:false,total:2,completed:0,failed:2}: {nodes},
    syncEgressData:data=>{state.nodes=data.nodes.map(n=>({...n,timeout:n.status==='timeout',bindingCount:n.binding_count}))},
    notifyEditorialStatus(){},renderEditorialStage(){},loadAuthenticatedPanelData:async()=>{},setTimeout,Promise
  });
  await refreshAllFail(); assert.equal(frames.at(-1),'error');
});

test('audio picker reports pending, selection and cancellation', () => {
  const events = [], listeners = new Map();
  const input = {files:[], addEventListener:(name,fn)=>listeners.set(name,fn), removeEventListener:name=>listeners.delete(name), click(){events.push('open')}};
  const name = {value:'', textContent:'', className:''};
  const api = runFunction(functionSource('        let finishMusicPicker = null;', '        let musicQueue = Promise.resolve();'), '({openCustomMusicPicker, handleCustomMusicFileSelected})', {
    document:{getElementById:()=>name}, beginActionFeedback:()=>{events.push('busy'); return x=>events.push(x)}
  });
  api.openCustomMusicPicker({}, input);
  assert.deepEqual(events,['busy','open']);
  listeners.get('cancel')();
  assert.equal(events.at(-1),'idle');
  api.openCustomMusicPicker({},input);
  input.files=[{name:'track.mp3'}];
  api.handleCustomMusicFileSelected(input);
  assert.equal(events.at(-1),'success');
  assert.equal(name.value,'track');
  assert.equal(listeners.has('cancel'),false);
});

test('update check and apply reflect actual asynchronous outcomes', async () => {
  const state = {currentChapter:'sphere', sphereUpdateReady:false, sphereUpdating:false};
  const classes = new Set(), frames = [], timers = [], requests = [];
  const button = {classList:{add:(...xs)=>xs.forEach(x=>classes.add(x)), remove:(...xs)=>xs.forEach(x=>classes.delete(x))}, addEventListener:(_type,fn)=>button.handler=fn};
  let resolveRequest;
  const source = functionSource("        document.getElementById('btn-page-chord').addEventListener('click', () => {", '// second ch removed') + '});';
  runFunction(source, 'null', {document:{getElementById:()=>button}, WBState:state, soundscape:{triggerTileNote(){}}, notifyEditorialStatus(){}, syncDynamicBottomButtons(){}, setPreviewFrameState:x=>frames.push(x),
    safeApiFetch:(...args)=>{requests.push(args); return new Promise(resolve=>resolveRequest=resolve)},
    setTimeout:fn=>{timers.push(fn)}, Promise, Error, location:{reload(){}}
  });
  button.handler();
  assert.equal(state.sphereCheckingUpdate,true);
  assert.equal(frames.at(-1),'busy');
  resolveRequest({has_update:true,current_version:'1',latest_version:'2',data:{artifact:{verified:true}}});
  timers.shift()();
  for (let i=0;i<4;i++) await new Promise(resolve=>setImmediate(resolve));
  assert.equal(state.sphereUpdateReady,true);
  assert.equal(frames.at(-1),'success');
  button.handler();
  assert.equal(state.sphereUpdating,true);
  assert.equal(frames.at(-1),'busy');
  assert.equal(requests[1][2],0x7fffffff);
  resolveRequest({ok:false});
  for (let i=0;i<4;i++) await new Promise(resolve=>setImmediate(resolve));
  assert.equal(state.sphereUpdating,false);
  assert.equal(frames.at(-1),'error');
  assert.ok(classes.has('border-rose-500'));
});

test('update check forwards platform errors and uses the extended timeout', async () => {
  const cases = [
    [{ok:false,code:'not_configured',error:'update source is not configured'}, /NOT_CONFIGURED: UPDATE SOURCE IS NOT CONFIGURED/],
    [{ok:true,has_update:true,current_version:'3.0.1',latest_version:'3.0.2'}, /NO VERIFIED BINARY FOR THIS PLATFORM/],
  ];
  for (const [response, expected] of cases) {
    const state = {currentChapter:'sphere', sphereUpdateReady:false, sphereUpdating:false, sphereCheckingUpdate:false};
    const notices = [], frames = [], requests = [];
    const button = {classList:{add(){}, remove(){}}, addEventListener:(_type,fn)=>button.handler=fn};
    const source = functionSource("        document.getElementById('btn-page-chord').addEventListener('click', () => {", '// second ch removed') + '});';
    runFunction(source, 'null', {
      document:{getElementById:()=>button}, WBState:state, soundscape:{triggerTileNote(){}},
      notifyEditorialStatus:value=>notices.push(value), syncDynamicBottomButtons(){}, setPreviewFrameState:x=>frames.push(x),
      safeApiFetch:(...args)=>{requests.push(args); return Promise.resolve(response)},
      setTimeout:fn=>{fn()}, Promise, Error, location:{reload(){}}
    });
    button.handler();
    for (let i=0;i<6;i++) await new Promise(resolve=>setImmediate(resolve));
    assert.equal(requests.length, 1);
    assert.equal(requests[0][0], '/panel/api/update/check');
    assert.equal(requests[0][2], 15000);
    assert.equal(requests[0][3], true);
    assert.equal(state.sphereCheckingUpdate, false);
    assert.equal(state.sphereUpdateReady, false);
    assert.equal(frames.at(-1), 'error');
    assert.match(notices.at(-1), expected);
  }
});

test('applied update requires restart and never re-sends apply', async () => {
  const state = {currentChapter:'sphere', sphereUpdateReady:true, sphereUpdating:false};
  const notices = [], frames = [], requests = [];
  const button = {classList:{add(){}, remove(){}}, addEventListener:(_type,fn)=>button.handler=fn};
  const source = functionSource("        document.getElementById('btn-page-chord').addEventListener('click', () => {", '// second ch removed') + '});';
  runFunction(source, 'null', {
    document:{getElementById:()=>button}, WBState:state, soundscape:{triggerTileNote(){}},
    notifyEditorialStatus:value=>notices.push(value), syncDynamicBottomButtons(){}, setPreviewFrameState:x=>frames.push(x),
    safeApiFetch:(...args)=>{requests.push(args); return Promise.resolve({ok:true})},
    setTimeout:fn=>{fn()}, Promise, Error, location:{reload(){}}
  });
  button.handler();
  for (let i=0;i<6;i++) await new Promise(resolve=>setImmediate(resolve));
  assert.equal(requests.length, 1);
  assert.equal(requests[0][0], '/panel/api/update/apply');
  assert.equal(requests[0][2], 0x7fffffff);
  assert.equal(requests[0][3], true);
  assert.equal(state.sphereUpdateApplied, true);
  assert.equal(state.sphereUpdateReady, false);
  assert.equal(state.sphereUpdating, false);
  assert.equal(frames.at(-1), 'success');
  assert.equal(notices.at(-1), 'UPDATE INSTALLED // RESTART SERVICE TO ACTIVATE');

  button.handler();
  for (let i=0;i<6;i++) await new Promise(resolve=>setImmediate(resolve));
  assert.equal(requests.length, 1);
  assert.equal(notices.at(-1), 'UPDATE ALREADY INSTALLED // RESTART SERVICE TO ACTIVATE');
});

test('update check no-update triggers red fault jolt and error ring state', async () => {
  const state = {currentChapter:'sphere', sphereUpdateReady:false, sphereUpdating:false, sphereCheckingUpdate:false};
  const notices = [], frameCalls = [], requests = [], timers = [], classes = new Set();
  const button = {
    classList:{add:(...xs)=>xs.forEach(x=>classes.add(x)), remove:(...xs)=>xs.forEach(x=>classes.delete(x))},
    addEventListener:(_type,fn)=>button.handler=fn
  };
  const source = functionSource("        document.getElementById('btn-page-chord').addEventListener('click', () => {", '// second ch removed') + '});';
  runFunction(source, 'null', {
    document:{getElementById:()=>button}, WBState:state, soundscape:{triggerTileNote(){}},
    notifyEditorialStatus:value=>notices.push(value), syncDynamicBottomButtons(){},
    setPreviewFrameState:(s,d)=>frameCalls.push([s,d]),
    safeApiFetch:(...args)=>{requests.push(args); return Promise.resolve({ok:true, has_update:false})},
    setTimeout:(fn,ms)=>{timers.push({fn,ms}); return timers.length}, clearTimeout(){}, Promise, Error, location:{reload(){}}
  });
  button.handler();
  assert.equal(frameCalls.at(-1)[0], 'busy');
  // Resolve minimum 800ms search timer
  timers.shift().fn();
  for (let i=0;i<6;i++) await new Promise(resolve=>setImmediate(resolve));
  assert.equal(state.sphereCheckingUpdate, false);
  assert.equal(state.sphereUpdateReady, false);
  assert.equal(state.sphereFaultActive, true);
  assert.deepEqual(frameCalls.at(-1), ['error', 800]);
  assert.ok(classes.has('border-rose-500'));
  assert.ok(classes.has('canvas-fault-jolt'));
  assert.equal(notices.at(-1), 'ALREADY UP TO DATE // NO NEW VERSION');
  // 1200ms fault cleanup clears fault state and classes
  const faultTimer = timers.find(t => t.ms === 1200);
  assert.ok(faultTimer);
  faultTimer.fn();
  assert.equal(state.sphereFaultActive, false);
  assert.ok(!classes.has('border-rose-500'));
});

test('verified update keeps solid green ring (Infinity) and restarting apply polls overview then reloads', async () => {
  const state = {currentChapter:'sphere', sphereUpdateReady:false, sphereUpdating:false, sphereCheckingUpdate:false};
  const notices = [], frameCalls = [], requests = [], timers = [];
  let reloaded = false;
  const button = {classList:{add(){}, remove(){}}, addEventListener:(_type,fn)=>button.handler=fn};
  const source = functionSource("        document.getElementById('btn-page-chord').addEventListener('click', () => {", '// second ch removed') + '});';
  let overviewCalls = 0;
  runFunction(source, 'null', {
    document:{getElementById:()=>button}, WBState:state, soundscape:{triggerTileNote(){}},
    notifyEditorialStatus:value=>notices.push(value), syncDynamicBottomButtons(){},
    setPreviewFrameState:(s,d)=>frameCalls.push([s,d]),
    safeApiFetch:(url, ...rest)=>{
      requests.push([url, ...rest]);
      if (url === '/panel/api/update/check') return Promise.resolve({ok:true, has_update:true, current_version:'3.0.2', latest_version:'3.0.3', data:{artifact:{verified:true}}});
      if (url === '/panel/api/update/apply') return Promise.resolve({ok:true, status:'restarting'});
      if (url === '/panel/api/overview') {
        overviewCalls++;
        if (overviewCalls === 1) return Promise.reject(new Error('restarting'));
        return Promise.resolve({ok:true, accounts:[]});
      }
      return Promise.resolve({ok:true});
    },
    setTimeout:(fn,ms)=>{timers.push({fn,ms}); return timers.length}, clearTimeout(){}, Promise, Error,
    location:{reload(){ reloaded = true; }}
  });
  button.handler();
  timers.shift().fn();
  for (let i=0;i<6;i++) await new Promise(resolve=>setImmediate(resolve));
  assert.equal(state.sphereUpdateReady, true);
  assert.deepEqual(frameCalls.at(-1), ['success', Infinity]);

  // Second click applies update and enters restarting poll loop
  button.handler();
  for (let i=0;i<6;i++) await new Promise(resolve=>setImmediate(resolve));
  assert.equal(state.sphereUpdateApplied, true);
  assert.equal(state.sphereRestarting, true);
  assert.equal(notices.at(-1), 'UPDATING // RESTARTING SERVICE...');
  assert.equal(reloaded, false);
  // First poll fails during restart, schedules retry
  const firstPoll = timers.shift();
  assert.equal(firstPoll.ms, 1200);
  firstPoll.fn();
  for (let i=0;i<6;i++) await new Promise(resolve=>setImmediate(resolve));
  assert.equal(reloaded, false);
  // Second poll succeeds and triggers location.reload()
  const secondPoll = timers.shift();
  assert.equal(secondPoll.ms, 1000);
  secondPoll.fn();
  for (let i=0;i<6;i++) await new Promise(resolve=>setImmediate(resolve));
  assert.equal(reloaded, true);
});

test('setPreviewFrameState clears isGlobalSpinning on idle, success and error and keeps solid green on Infinity', () => {
  const state = {ringState:'idle', isGlobalSpinning:false, _ringTimer:null, spinTimer:null};
  const timers = [];
  const fn = runFunction(
    functionSource('        function setPreviewFrameState(state, durationMs = 800) {', '        // Visual feedback is explicitly started'),
    'setPreviewFrameState',
    {
      WBState: state,
      document: {getElementById: () => null},
      window: {triggerModelSpinAcceleration: () => { state.isGlobalSpinning = true; }},
      setTimeout: (cb, ms) => { timers.push({cb, ms}); return timers.length; },
      clearTimeout() {},
      soundscape: undefined,
    }
  );
  fn('busy', 0);
  assert.equal(state.ringState, 'busy');
  assert.equal(state.isGlobalSpinning, true);
  assert.equal(timers.length, 0);

  fn('success', Infinity);
  assert.equal(state.ringState, 'success');
  assert.equal(state.isGlobalSpinning, false);
  assert.equal(timers.length, 0, 'Infinity success ring must not schedule auto-reset');

  fn('busy', 0);
  assert.equal(state.isGlobalSpinning, true);
  fn('error', 800);
  assert.equal(state.ringState, 'error');
  assert.equal(state.isGlobalSpinning, false);
  assert.equal(timers.length, 1);
  timers.shift().cb();
  assert.equal(state.ringState, 'idle');
  assert.equal(state.isGlobalSpinning, false);
});
