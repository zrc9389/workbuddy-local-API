/**
 * WorkBuddy V4.0.2 — 运维控制台主脚本（无构建依赖，原生 ESM/IIFE）。
 * 覆盖：登录门禁、运行概览与实时路由、每日任务排程、账号池与 2s 同步模型冷却、
 * 出口节点/订阅测速、模型目录、积分与 Token 用量、24h 日志、系统设置、移动端配对与版本管理。
 */
(() => {
  'use strict';

  const CLIENT_WEB_REV = (() => {
    try {
      const src = document.currentScript?.src || '';
      const v = src ? new URL(src, location.href).searchParams.get('v') : '';
      if (v && v.trim()) return v.trim();
    } catch {}
    return '4.0.2';
  })();
  let staleReloadQueued = false;
  function checkStaleWebRev(serverRev) {
    const rev = String(serverRev || '').trim();
    if (!rev || rev === CLIENT_WEB_REV || staleReloadQueued) return;
    try {
      if (sessionStorage.getItem('wb_reloaded_rev') === rev) return;
      if (document.activeElement?.matches?.('input, textarea, select')) return;
      staleReloadQueued = true;
      sessionStorage.setItem('wb_reloaded_rev', rev);
    } catch { return; }
    if (typeof sonner === 'function') sonner('检测到控制台新版本，正在自动更新…');
    setTimeout(() => window.location.reload(), 450);
  }

  /* ========================================================================
     1. ICONS & HELPERS
     ======================================================================== */
  const PATHS = {
    overview: 'M3 3h7v9H3zM14 3h7v5h-7zM3 16h7v5H3zM14 12h7v9h-7z',
    tasks: 'M12 22a10 10 0 1 1 0-20 10 10 0 0 1 0 20ZM12 6v6l4 2',
    people: 'M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8ZM22 21v-2a4 4 0 0 0-3-3.87M16 3.13a4 4 0 0 1 0 7.75',
    exit: 'M9 3h6v5H9zM2 16h7v5H2zM15 16h7v5h-7zM12 8v4M5.5 16v-3h13v3',
    box: 'M12 2 3 7v10l9 5 9-5V7zM3 7l9 5 9-5M12 12v10',
    pie: 'M21.21 15.89A10 10 0 1 1 8 2.83M22 12A10 10 0 0 0 12 2v10z',
    bar: 'M4 20v-7M12 20V4M20 20V9',
    logs: 'M5 3h14v18H5zM9 8h6M9 12h6M9 16h4',
    settings: 'M4 6h6m4 0h6M4 18h10m4 0h2M4 12h2m4 0h10M10 4v4M14 16v4M6 10v4',
    plugin: 'M12 2v4m0 12v4M4.93 4.93l2.83 2.83m8.48 8.48 2.83 2.83M2 12h4m12 0h4M4.93 19.07l2.83-2.83m8.48-8.48 2.83-2.83',
    version: 'M20.59 13.41l-7.17 7.17a2 2 0 0 1-2.83 0L2 12V2h10l8.59 8.59a2 2 0 0 1 0 2.82zM7 7h.01',
    side: 'M3 4h18v16H3zM9 4v16',
    menu: 'M3 6h18M3 12h18M3 18h18',
    find: 'M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16ZM21 21l-4.35-4.35',
    reset: 'M3 12a9 9 0 1 0 3-6.7L3 8M3 3v5h5',
    swap: 'M7 16V4m0 0L3 8m4-4 4 4M17 8v12m0 0 4-4m-4 4-4-4',
    node: 'M12 21s-7-5.5-7-11a7 7 0 1 1 14 0c0 5.5-7 11-7 11ZM12 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4Z',
    chev: 'm9 6 6 6-6 6',
    close: 'M18 6 6 18M6 6l12 12',
    back: 'M19 12H5m0 0 6-6m-6 6 6 6',
    eye: 'M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7ZM12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6Z',
    eyeOff: 'M17.94 17.94A10.94 10.94 0 0 1 12 19c-6.5 0-10-7-10-7a18.4 18.4 0 0 1 5.06-5.94M9.9 4.24A10.9 10.9 0 0 1 12 5c6.5 0 10 7 10 7a18.5 18.5 0 0 1-2.16 3.19M1 1l22 22',
    download: 'M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M7 10l5 5 5-5M12 15V3',
    upload: 'M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M17 8l-5-5-5 5M12 3v12',
    link: 'M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71',
    play: 'M6 4l14 8-14 8V4z',
    pause: 'M7 5v14M17 5v14',
    zap: 'M13 2 3 14h7l-1 8 10-12h-7l1-8z',
    alert: 'M12 9v4m0 4h.01M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z',
    sort: 'M8 20V4L4 8m12-4v16l4-4',
    copy: 'M9 9h11v11H9zM5 15H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v1',
    check: 'M5 13l4 4L19 7',
    trash: 'M3 6h18M8 6V4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2m3 0v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6h14ZM10 11v6M14 11v6',
    shield: 'M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z'
  };
  const NAV_ICON_SVG = {
    overview: '<rect class="ni-tile ni-t1" x="3" y="3" width="7" height="9" rx="1"/><rect class="ni-tile ni-t2" x="14" y="3" width="7" height="5" rx="1"/><rect class="ni-tile ni-t3" x="3" y="16" width="7" height="5" rx="1"/><rect class="ni-tile ni-t4" x="14" y="12" width="7" height="9" rx="1"/>',
    tasks: '<circle class="ni-ring" cx="12" cy="12" r="9.5"/><path class="ni-hand" d="M12 6.5v5.5l3.8 2"/>',
    people: '<path class="ni-user-a" d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8Z"/><path class="ni-user-b" d="M22 21v-2a4 4 0 0 0-3-3.87M16 3.13a4 4 0 0 1 0 7.75"/>',
    exit: '<rect class="ni-hub" x="9" y="3" width="6" height="5" rx="1"/><path class="ni-branch" d="M12 8v4M5.5 16v-3h13v3"/><rect class="ni-leaf ni-l1" x="2" y="16" width="7" height="5" rx="1"/><rect class="ni-leaf ni-l2" x="15" y="16" width="7" height="5" rx="1"/>',
    box: '<g class="ni-cube"><path d="M12 2 3 7v10l9 5 9-5V7z"/><path d="M3 7l9 5 9-5M12 12v10"/></g>',
    pie: '<path class="ni-pie-base" d="M21.21 15.89A10 10 0 1 1 8 2.83"/><path class="ni-pie-wedge" d="M22 12A10 10 0 0 0 12 2v10z"/>',
    bar: '<line class="ni-bar ni-b1" x1="4" y1="20" x2="4" y2="13"/><line class="ni-bar ni-b2" x1="12" y1="20" x2="12" y2="4"/><line class="ni-bar ni-b3" x1="20" y1="20" x2="20" y2="9"/>',
    logs: '<rect class="ni-doc" x="5" y="3" width="14" height="18" rx="1.5"/><line class="ni-line ni-ln1" x1="9" y1="8" x2="15" y2="8"/><line class="ni-line ni-ln2" x1="9" y1="12" x2="15" y2="12"/><line class="ni-line ni-ln3" x1="9" y1="16" x2="13" y2="16"/>',
    settings: '<path class="ni-rail" d="M4 6h16M4 12h16M4 18h16"/><line class="ni-knob ni-k1" x1="10" y1="4" x2="10" y2="8"/><line class="ni-knob ni-k2" x1="6" y1="10" x2="6" y2="14"/><line class="ni-knob ni-k3" x1="14" y1="16" x2="14" y2="20"/>',
    plugin: '<g class="ni-spark"><path d="M12 2v4m0 12v4M4.93 4.93l2.83 2.83m8.48 8.48 2.83 2.83M2 12h4m12 0h4M4.93 19.07l2.83-2.83m8.48-8.48 2.83-2.83"/></g>',
    version: '<g class="ni-tag"><path d="M20.59 13.41l-7.17 7.17a2 2 0 0 1-2.83 0L2 12V2h10l8.59 8.59a2 2 0 0 1 0 2.82z"/><circle cx="7" cy="7" r="1" fill="currentColor"/></g>',
    monitor: '<rect class="ni-mon-frame" x="3" y="4" width="18" height="16" rx="2"/><path class="ni-mon-wave" pathLength="100" d="M6.5 14l2.8-4 3 5.5 2.6-3.8 2.6 2.3"/>',
    cloud: '<path class="ni-cloud" d="M17.5 19H7a4.5 4.5 0 0 1-.4-8.98A6 6 0 0 1 18.2 9.2a4.9 4.9 0 0 1-.7 9.8Z"/>'
  };
  const PLUGIN_ICON_MAP = {
    'dev-monitor': 'monitor',
    'gdrive-backup': 'cloud'
  };
  const navIcon = (name, size = 17) =>
    `<svg class="nav-svg" aria-hidden="true" width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">${NAV_ICON_SVG[name] || `<path d="${PATHS[name] || PATHS.box}"/>`}</svg>`;
  const icon = (name, size = 15) =>
    `<svg aria-hidden="true" width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="${PATHS[name] || PATHS.box}"/></svg>`;
  const $ = id => document.getElementById(id);
  const esc = s => String(s).replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  const safeTone = raw => /^s[0-8]$/.test(String(raw ?? '')) ? String(raw) : 's4';
  const safePluginTone = raw => /^s[0-5]$/.test(String(raw ?? '')) ? String(raw) : 's4';
  const safeColor = (raw, fallback = '#6b9bd2') => {
    const s = String(raw ?? '').trim();
    return /^(#[0-9a-fA-F]{3,8}|var\(--[a-z0-9-]+\))$/.test(s) ? s : fallback;
  };
  const fmt = n => Number(n).toLocaleString('en-US');
  const fmtPts = n => {
    const v = Number(n || 0);
    if (!Number.isFinite(v)) return '0';
    return Number.isInteger(v) ? fmt(v) : v.toLocaleString('en-US', { minimumFractionDigits: 0, maximumFractionDigits: 2 });
  };
  const pill = (text, tone = 's4', tip = '') => `<span class="pill ${safeTone(tone)}"${tip ? ` title="${esc(tip)}"` : ''}>${esc(text)}</span>`;
  const reducedMotion = () => !!window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;

  /* ========================================================================
     2. DATA & STATE (100% REAL BACKEND HYDRATED — ZERO DEMO DATA)
     ======================================================================== */
  const STATES = ['正常', '令牌隔离', '限流冷却', '执行中', '已停用', '低额保护', '节点超时', '冷却', '封号', '系统停用', '强行启用', '删除挂起'];
  const REGION_GROUP = { '香港': '香港', '东京': '日本', '大阪': '日本', '新加坡': '新加坡', '首尔': '韩国' };

  const ALL_NODES = [];
  const MODELS = [];
  const PACKAGES = [];
  const TASKS = [];
  const USAGE_SETS = {
    '24H': { req: 0, ok: 0, fail: 0, bonus: 0, labels: [], trend: [], buckets: [], models: [] },
    '6H': { req: 0, ok: 0, fail: 0, bonus: 0, labels: [], trend: [], buckets: [], models: [] }
  };
  const LOGS = [];

  const NAV_GROUPS = [
    ['运行', [['overview', '概览'], ['tasks', '任务管理']]],
    ['网关', [['people', '账号池'], ['exit', '账号出口'], ['box', '模型查看'], ['pie', '积分构成']]],
    ['观测', [['bar', '积分用量'], ['logs', '日志记录']]],
    ['控制', [['settings', '系统设置'], ['plugin', '插件'], ['version', '版本管理']]]
  ];
  const META = Object.fromEntries(NAV_GROUPS.flatMap(([g, items]) => items.map(([k, n]) => [k, [g, n]])));

  const state = {
    page: 'overview',
    ovTab: 'core',
    ovVolRange: '24H',
    accounts: [],
    pausedMap: new Map(),
    accFilter: 'all',
    accQuery: '',
    accSort: 'id',
    accDir: 1,
    nodeSub: 'all',
    selVer: 'V4.0.2',
    accAddTab: 'oauth',
    oauthLink: '',
    oauthSessionId: '',
    oauthStatus: '',
    oauthRealm: 'cn_personal',
    oauthNodeId: '',
    uploadedFileName: '',
    uploadedFileObj: null,
    uploadedFiles: [],
    exportSelectedUids: null,
    nodeQuery: '',
    hideTimeoutNodes: false,
    modelRealm: 'ALL',
    ptsFilter: 'all',
    ptsHeroRange: '7D',
    ptsDrawerRange: '7D',
    accDrawerRange: '7D',
    creditHistory: { '7D': [], '30D': [] },
    maintMeta: { server_cst_date: '', night_window_active: false, today_credits_gained: 0, paused: false },
    versionInfo: null,
    verCheckPhase: 'idle',
    verLatestTag: '',
    verUpdatePct: 0,
    verUpdateMsg: '',
    pluginTab: 'all',
    pluginFilter: 'all',
    pluginQuery: '',
    pluginCtrlTabs: {},
    pluginTicketFilter: {},
    pluginTicketQuery: {},
    pluginTicketGroupByNode: {},
    pluginActiveTicket: null,
    activePluginId: '',
    plugins: [],
    pluginsRevision: 1,
    pluginUiCache: {},
    pluginUiLoading: {},
    pluginProtocol: { version: 'v1', transport: 'loopback HTTP/1.1 + Bearer', dir: 'data/plugins/' },
    pluginUploadFile: null,
    pluginUploadMeta: null,
    pluginUploadBusy: false,
    cache: { input_tokens: 0, cached_tokens: 0, points: 0, points_estimated: false },
    creditsEstimated: false,
    taskFilter: 'all',
    usageRange: '24H',
    usageSort: 'tokens',
    usageDir: -1,
    logFilter: 'all',
    logPage: 1,
    logMeta: { retentionDays: 1, minDiskFreeGb: 1, diskFreeBytes: 0, diskGuardOk: true },
    rtFeedSig: '',
    rtCacheSig: '',
    travelWinMode: 'auto',
    settingsTab: 'basic',
    routePolicyPage: 0,
    demoteCardPage: 0,
    settingsDirty: false,
    settingsBaseline: null,
    nodeBindNodeId: null,
    nodeBindTargetUid: '',
    nodeBindFilter: 'free',
    lockSearchInputs: false,
    verTimer: null,
    settings: {
      threshold: 100, refreshHours: 12, dailyTasks: true, autoAssignNode: false,
      maxBodyMb: 32, maxConcurrent: 16, minDiskFreeGb: 1, queueTimeoutSec: 30, stickySessionHours: 12,
      concurrencyStrategy: 'spread',
      autoFailoverRetries: 2, queueBusyWaitSec: 20, queueBusyMode: 'wait_then_switch', egressJitterMinMs: 250, egressJitterExtraMaxMs: 150, midStreamDemoteThreshold: 2, midStreamDemoteMins: 30, consecutiveFailThreshold: 5, invalidThinkingFallback: 'max', logRetentionDays: 1, lockSearchInputs: false,
      soft_cooldown: true, autoRepairContext: true, starvedRescue: true, logging_enabled: true,
      autoEndpointUrl: '',
      endpoint: '',
      endpointEditing: false,
      pairCode: '------',
      spki: '',
      tlsConfirm: false,
      devices: []
    },
    requestStats24h: null,
    rtPlaying: true,
    rtMode: 'normal',
    rtActiveCount: 0,
    rtQps: 0,
    rtFeed: [],
    rtCache: [],
    rtModelIds: [],
    rtAccUids: [],
    rtModelMeta: new Map(),
    rtAccMeta: new Map(),
    startedAt: Date.now(),
    host: { cpu: [], mem: [], memTotal: 0, up: [], down: [] }
  };

  let oauthPollTimer = null;
  const stopOAuthPolling = () => {
    if (oauthPollTimer) {
      clearInterval(oauthPollTimer);
      oauthPollTimer = null;
    }
  };
  let prefSaveTimer = null;
  const persistPreferences = () => {
    if (!window.WB_BRIDGE?.isLive) return;
    clearTimeout(prefSaveTimer);
    prefSaveTimer = setTimeout(() => {
      window.WB_BRIDGE.savePreferences({
        hideTimeoutNodes: !!state.hideTimeoutNodes,
        accSort: state.accSort,
        accDir: state.accDir,
        ovVolRange: state.ovVolRange,
        usageRange: state.usageRange,
        ptsHeroRange: state.ptsHeroRange,
        ptsDrawerRange: state.ptsDrawerRange,
        lockSearchInputs: !!state.lockSearchInputs,
        sidebarFold: document.body.classList.contains('fold')
      }).catch(() => {});
    }, 300);
  };
  const SUB_DETAILS = [];
  let lastAccSig = '';
  let lastHostSig = '';
  let lastExitSig = '';
  let lastModelSig = '';
  let lastLogSig = '';
  let lastNavPage = '';
  let lastNavCount = -1;
  let lastPluginsSig = '';
  const computeAccSig = () => state.accounts.map(a => {
    const hSig = Array.isArray(a.hourly_24h) ? a.hourly_24h.map(b => `${b?.ok || 0}/${b?.failed || 0}`).join(',') : '';
    const cdCnt = (a.cooldownRemainingSec > 0 ? 1 : 0) + ':' + (a.demotedRemainingSec > 0 ? 1 : 0) + ':' + (Array.isArray(a.modelCooldowns) ? a.modelCooldowns.length : 0);
    return `${a.uid}:${a.s}:${a.credit}:${a.ok}:${a.bad}:${a.time}:${a.ping}:${a.nodeId}:${a.bonus}:${cdCnt}:${hSig}`;
  }).join('|');
  const computeHostSig = () => `${state.host.cpu.join(',')}|${state.host.mem.join(',')}|${state.host.up.join(',')}|${state.host.down.join(',')}`;
  const computeExitSig = () => `${state.nodeSub}|${state.hideTimeoutNodes}|${ALL_NODES.map(n => `${n[3]}:${n[0]}:${n[1]}:${n[4]}`).join(',')}|${state.accounts.map(a => `${a.uid}:${a.nodeId}:${a.ping}`).join(',')}`;
  const modelKey = m => `${String(m?.realm || 'CN').toUpperCase()}:${m?.id || ''}`;
  const modelApiId = m => {
    const raw = String(m?.id || '').trim();
    const base = raw.replace(/^(cn|global|intl):/i, '');
    const prefix = String(m?.realm || 'CN').toUpperCase() === 'GLOBAL' ? 'global' : 'cn';
    return `${prefix}:${base}`;
  };
  const computeModelSig = () => `${state.modelRealm}|${MODELS.map(m => `${modelKey(m)}:${m.name}:${m.disabled ? 1 : 0}:${m.ctx || ''}:${m.request_count}:${m.ttft}:${m.synced}:${m.missing_since || ''}:${m.thinking_supported !== false ? 1 : 0}:${m.thinking_can_disable ? 1 : 0}:${(m.thinking_efforts || []).join('/')}:${m.thinking_default || ''}`).join(',')}`;
  const computeLogSig = () => `${state.logFilter}|${state.logPage}|${LOGS.length}|${LOGS.map(l => `${l.id}:${l.time}:${l.status}:${l.tone}:${l.pinned}:${l.type}:${l.msg}:${Array.isArray(l.extra) ? l.extra.map(x => x.join('=')).join(',') : ''}`).join('|')}`;

  function buildAccountHeatmapHtml(a, withDelay = false) {
    const curH = new Date(Date.now() + 8 * 3600000).getUTCHours();
    return Array.from({ length: 24 }, (_, j) => {
      const hIdx = (curH - 23 + j + 24) % 24;
      const b = Array.isArray(a.hourly_24h)
        ? (a.hourly_24h.find(x => Number(x?.hour) === hIdx) ?? a.hourly_24h[hIdx])
        : null;
      const ok = Number(b?.ok || 0);
      const fail = Number(b?.failed || 0);
      const total = ok + fail;
      let cls = 'k0';
      let desc = '无调用';
      if (total > 0) {
        const rate = (ok / total) * 100;
        if (rate >= 95) cls = 'lv5';
        else if (rate >= 85) cls = 'lv4';
        else if (rate >= 70) cls = 'lv3';
        else if (rate >= 50) cls = 'lv2';
        else cls = 'lv1';
        desc = `成功率 ${rate.toFixed(0)}% · 成功 ${ok} / 失败 ${fail}`;
      }
      const hh = String(hIdx).padStart(2, '0');
      const nh = String((hIdx + 1) % 24).padStart(2, '0');
      const delayAttr = withDelay ? ` style="--ci:${j}"` : '';
      return `<span class="hm-cell ${cls}"${delayAttr} data-tip="${esc(a.name)} · ${hh}:00–${nh}:00 · ${desc}"></span>`;
    }).join('');
  }

  const fmtMem = mb => (mb < 100 ? `${Number(mb).toFixed(2)} MB` : `${Math.round(mb).toLocaleString('en-US')} MB`);
  const fmtRate = kbps => {
    const v = Number(kbps || 0);
    return v >= 1024 ? `${(v / 1024).toFixed(2)} MB/s` : `${v.toFixed(1)} KB/s`;
  };

  function statusFromRust(statusStr) {
    if (statusStr === 'banned') return 8;
    if (statusStr === 'locked') return 1;
    if (statusStr === 'import_cooldown') return 7;
    if (statusStr === 'cooldown') return 2;
    if (statusStr === 'running') return 3;
    if (statusStr === 'disabled') return 4;
    if (statusStr === 'low_quota') return 5;
    if (statusStr === 'node_timeout') return 6;
    return 0;
  }

  // 多标签共存与优先级裁剪（最多 3 个标签）：
  // 1) 封号 / 令牌隔离 / 删除挂起 / 停用 / 未绑节点冷却属于互斥终态，不堆叠降权/限流/低额等次级标签；
  // 2) 运行态按重要性排序共存（低额冷却 > 限流冷却 > 节点超时 > 低额保护 > 降权 > 模型限流 > 强行启用 > 执行中 > 正常），超过 3 个取最重要前 3 个。
  function accountPillList(a) {
    if (!a) return [{ text: '正常', tone: 's0', tip: '', healthy: true }];
    const isBanned = !!a.banned || a.s === 8;
    const isLocked = a.s === 1;
    if (isBanned) {
      const out = [{ text: '封号', tone: 's1', tip: '上游封号，无法直接恢复', healthy: false }];
      if (a.deletionPending) out.push({ text: '删除挂起', tone: 's1', tip: '正在等待清理完成', healthy: false });
      return out;
    }
    if (isLocked) {
      const out = [{ text: '令牌隔离', tone: 's1', tip: '令牌失效，需重新授权', healthy: false }];
      if (a.deletionPending) out.push({ text: '删除挂起', tone: 's1', tip: '正在等待清理完成', healthy: false });
      return out;
    }
    if (a.deletionPending) return [{ text: '删除挂起', tone: 's1', tip: '正在等待清理完成', healthy: false }];
    if (a.systemDisabled || a.s === 9) return [{ text: '系统停用', tone: 's4', tip: a.disabledReason || '系统自动停用', healthy: false }];
    if (a.disabled || a.s === 4) return [{ text: '已停用', tone: 's4', tip: '', healthy: false }];
    if (a.importCooldown || a.s === 7) return [{ text: '冷却', tone: 's5', tip: '未绑定节点', healthy: false }];

    const hardCd = !!a.hardCooldown;
    const acctRateCd = a.s === 2 || (Number(a.cooldownRemainingSec || 0) > 0 && !hardCd);
    const nodeTo = a.s === 6;
    const lowQ = isAccLowQuota(a);
    const lowProtect = lowQ && !a.forceEnabled && !hardCd;
    const isDemoted = !!a.demoted || Number(a.demotedRemainingSec || 0) > 0;
    const mcCnt = Array.isArray(a.modelCooldowns) ? a.modelCooldowns.length : 0;
    const forceOn = lowQ && !!a.forceEnabled && !hardCd;
    const running = a.s === 3;
    const healthy = !hardCd && !acctRateCd && !nodeTo && !lowProtect;

    const tags = [];
    if (hardCd) {
      tags.push({ text: '低额冷却', tone: 's6', tip: '402 余额耗尽，冷却至次日 04:00', healthy });
    }
    if (acctRateCd) {
      const tip = a.cooldownUntilCst ? `账号级临时限流冷却中（恢复：${a.cooldownUntilCst}）` : '账号级临时限流冷却中';
      tags.push({ text: '限流冷却', tone: 's2', tip, healthy });
    }
    if (nodeTo) {
      tags.push({ text: '节点超时', tone: 's7', tip: '绑定节点测速超时', healthy });
    }
    if (lowProtect) {
      tags.push({ text: '低额保护', tone: 's6', tip: '余额低于低额保护阈值', healthy });
    }
    if (isDemoted) {
      const rem = Number(a.demotedRemainingSec || 0) > 0 ? `，剩余 ${formatCooldownRemain(a.demotedRemainingSec)}` : '';
      const exp = a.demotedUntilCst ? `（恢复：${a.demotedUntilCst}）` : '';
      tags.push({ text: '降权', tone: 's8', tip: `流式中途断流触发降权（仅降权不冷却${rem}）${exp}`, healthy, clickable: true });
    }
    if (mcCnt > 0) {
      tags.push({ text: `限流 ${mcCnt}`, tone: 's2', tip: `${mcCnt} 个模型限流中，点击查看恢复时间`, healthy, clickable: true });
    }
    if (forceOn) {
      tags.push({ text: '强行启用', tone: 's0', tip: '低额保护下人工强行放行', healthy });
    } else if (running) {
      tags.push({ text: '执行中', tone: 's3', tip: '', healthy });
    } else if (healthy) {
      tags.push({ text: '正常', tone: 's0', tip: isDemoted ? '正常可用（当前处于断流降权）' : '', healthy });
    }
    if (!tags.length) {
      tags.push({ text: '正常', tone: 's0', tip: '', healthy: true });
    }
    return tags.slice(0, 3);
  }

  function renderAccountPills(a, clickable = false) {
    const list = accountPillList(a);
    return list.map(t => {
      if (clickable && t.clickable && a?.i != null) {
        return `<button type="button" class="pill ${safeTone(t.tone)}" data-acc-detail="${a.i}"${t.tip ? ` title="${esc(t.tip)}"` : ''}>${esc(t.text)}</button>`;
      }
      return pill(t.text, t.tone, t.tip);
    }).join('');
  }

  // 主状态摘要（兼容筛选、路由圆点、搜索与抽屉状态文字）
  function accountPillMeta(a) {
    const list = accountPillList(a);
    const primary = list[0] || { text: '正常', tone: 's0', tip: '', healthy: true };
    return {
      text: primary.text,
      allText: list.map(t => t.text).join(' · '),
      tone: primary.tone,
      tip: primary.tip,
      healthy: Boolean(primary.healthy)
    };
  }

  function isAccEstimated(a) {
    return Boolean(a && (a.creditsEstimated || a.source === '估算'));
  }

  function isAccLowQuota(a) {
    if (!a) return false;
    if (a.s === 5) return true;
    const th = Number(state.settings?.threshold ?? 0);
    return a.credit !== null && a.credit !== undefined && th > 0 && Number(a.credit) < th;
  }

  function fmtAccCredit(a) {
    if (!a || a.credit === null || a.credit === undefined) return '—';
    return `${isAccEstimated(a) ? '≈' : ''}${fmt(Math.round(Number(a.credit)))}`;
  }

  function anyAccEstimated() {
    return Boolean(state.creditsEstimated || state.accounts.some(a => a.credit !== null && a.credit !== undefined && isAccEstimated(a)));
  }

  function fmtTotalCredit(val) {
    return `${anyAccEstimated() ? '≈' : ''}${fmt(Math.round(Number(val || 0)))}`;
  }

  function fmtOverviewSpentPts() {
    const pts = Number(state.cache.points || 0);
    const est = Boolean(state.cache.points_estimated || anyAccEstimated() || (pts <= 0 && Number(state.cache.input_tokens || 0) > 0));
    return `${est ? '≈' : ''}${fmtPts(pts)}`;
  }

  function getOverview24hStats() {
    const ls = state.requestStats24h;
    if (ls && typeof ls === 'object' && ls.req != null) {
      const req = Number(ls.req || 0);
      const ok = Number(ls.ok || 0);
      const fail = Number(ls.fail ?? Math.max(0, req - ok));
      const rate = req > 0 ? (ok / req) * 100 : 0;
      return {
        req,
        ok,
        fail,
        rate,
        trend: Array.isArray(ls.trend) ? ls.trend : [],
        rate_trend: Array.isArray(ls.rate_trend) ? ls.rate_trend : []
      };
    }
    const u24 = USAGE_SETS['24H'] || {};
    const req = Number(u24.req || 0);
    const ok = Number(u24.ok || 0);
    const fail = Number(u24.fail || 0);
    const rate = req > 0 ? (ok / req) * 100 : 0;
    return {
      req,
      ok,
      fail,
      rate,
      trend: Array.isArray(u24.trend) ? u24.trend : [],
      rate_trend: Array.isArray(u24.rate_trend) ? u24.rate_trend : []
    };
  }

  function buildAccountPackageExpirySeries(idx) {
    const rawPacks = (PACKAGES[idx] || []).filter(p => Number(p.remain || 0) > 0);
    const buckets = [
      { label: '1天内', axis: '1D', match: p => p.days != null && p.days <= 1 },
      { label: '2-3天', axis: '3D', match: p => p.days != null && p.days > 1 && p.days <= 3 },
      { label: '4-5天', axis: '5D', match: p => p.days != null && p.days > 3 && p.days <= 5 },
      { label: '6-10天', axis: '10D', match: p => p.days != null && p.days > 5 && p.days <= 10 },
      { label: '11-20天', axis: '20D', match: p => p.days != null && p.days > 10 && p.days <= 20 },
      { label: '21-30天+', axis: '30D+', match: p => p.days == null || p.days > 20 }
    ];
    const values = buckets.map(b => Math.round(rawPacks.filter(b.match).reduce((s, p) => s + Number(p.remain || 0), 0)));
    const counts = buckets.map(b => rawPacks.filter(b.match).length);
    return {
      labels: buckets.map(b => b.label),
      axes: buckets.map(b => b.axis),
      values,
      counts,
      hasData: rawPacks.length > 0,
      packs: rawPacks.slice().sort((x, y) => (x.days ?? 9999) - (y.days ?? 9999))
    };
  }

  function refreshOverflowFades(root = document) {
    if (!root || !root.querySelectorAll) return;
    requestAnimationFrame(() => {
      root.querySelectorAll('.fade-trunc').forEach(el => {
        el.classList.toggle('is-overflowing', el.scrollWidth > el.clientWidth + 1);
      });
    });
  }

  function latencyColor(ping) {
    if (ping === null || ping === undefined) return 'var(--err)';
    return ping < 800 ? 'var(--accent)' : 'var(--warn)';
  }

  const SUB_LINKS = [];

  let syncEpoch = 0;
  async function hydrateFromRust(opts = {}) {
    const rerender = opts.rerender !== false;
    if (!window.WB_BRIDGE) return false;
    const myEpoch = ++syncEpoch;
    try {
      const snap = await window.WB_BRIDGE.syncAll();
      if (myEpoch !== syncEpoch) return false;
      const ov = snap.overview || {};
      checkStaleWebRev(ov.web_rev);
      const eg = snap.egress || {};
      const st = snap.settings || {};
      const pr = snap.pairing || {};
      const tel = snap.telemetry || {};

      if (ov.started_at) {
        const ts = Date.parse(ov.started_at);
        if (Number.isFinite(ts)) state.startedAt = ts;
      }
      if (ov.cache) {
        state.cache = {
          input_tokens: Number(ov.cache.input_tokens || 0),
          cached_tokens: Number(ov.cache.cached_tokens || 0),
          points: Number(ov.cache.points || 0),
          points_estimated: !!ov.cache.points_estimated
        };
      }
      if (ov.credits_estimated != null) {
        state.creditsEstimated = !!ov.credits_estimated;
      }
      if (snap.version) {
        state.versionInfo = snap.version;
        const rels = Array.isArray(snap.version.releases) ? snap.version.releases : [];
        if (snap.version.version && (!state.selVer || (rels.length && !rels.some(r => r.ver === state.selVer)))) {
          state.selVer = snap.version.version;
        }
      }
      if (snap.creditHistory7?.points) {
        state.creditHistory['7D'] = snap.creditHistory7.points;
      }
      if (snap.maintenance) {
        state.maintMeta = {
          server_cst_date: snap.maintenance.server_cst_date || '',
          night_window_active: !!snap.maintenance.night_window_active,
          today_credits_gained: Number(snap.maintenance.today_credits_gained || 0),
          paused: !!snap.maintenance.paused
        };
      }
      if (snap.preferences?.preferences && typeof snap.preferences.preferences === 'object') {
        const pf = snap.preferences.preferences;
        if (typeof pf.hideTimeoutNodes === 'boolean') state.hideTimeoutNodes = pf.hideTimeoutNodes;
        if (pf.accSort === 'id' || pf.accSort === 'credit') state.accSort = pf.accSort;
        if (pf.accDir === 1 || pf.accDir === -1) state.accDir = pf.accDir;
        if (pf.ovVolRange === '6H' || pf.ovVolRange === '24H') state.ovVolRange = pf.ovVolRange;
        if (pf.usageRange === '6H' || pf.usageRange === '24H') state.usageRange = pf.usageRange;
        if (pf.ptsHeroRange === '7D' || pf.ptsHeroRange === '30D') state.ptsHeroRange = pf.ptsHeroRange;
        if (pf.ptsDrawerRange === '7D' || pf.ptsDrawerRange === '30D') state.ptsDrawerRange = pf.ptsDrawerRange;
        if (typeof pf.lockSearchInputs === 'boolean') state.lockSearchInputs = pf.lockSearchInputs;
        if (typeof pf.sidebarFold === 'boolean') document.body.classList.toggle('fold', pf.sidebarFold);
      }

      if (Array.isArray(eg.subscriptions)) {
        SUB_DETAILS.length = 0;
        SUB_LINKS.length = 0;
        SUB_LINKS.push({ id: 'all', name: '全部订阅' });
        eg.subscriptions.forEach(s => {
          SUB_DETAILS.push(s);
          SUB_LINKS.push({ id: s.id, name: `${s.name} (${s.node_count ?? 0})` });
        });
        if (state.nodeSub !== 'all' && !SUB_LINKS.some(x => x.id === state.nodeSub)) {
          state.nodeSub = 'all';
        }
      }

      if (Array.isArray(eg.nodes)) {
        ALL_NODES.length = 0;
        eg.nodes.forEach(n => {
          ALL_NODES.push([
            n.name,
            n.latency_ms == null ? null : n.latency_ms,
            n.uri || '',
            n.id,
            n.subscription_id || '',
            n.region || '',
            n.protocol || '',
            Array.isArray(n.node_history) ? n.node_history : []
          ]);
        });
      }

      if (Array.isArray(ov.accounts)) {
        PACKAGES.length = 0;
        state.accounts = ov.accounts.map((a, idx) => {
          const sCode = statusFromRust(a.status);
          const hist7 = Array.isArray(a.hist7) && a.hist7.length >= 2 ? a.hist7 : [];
          const hist30 = Array.isArray(a.hist30) && a.hist30.length >= 2 ? a.hist30 : [];
          if (Array.isArray(a.packages) && a.packages.length > 0) {
            PACKAGES[idx] = a.packages
              .filter(p => Number(p.remaining ?? 0) > 0)
              .map(p => ({ name: p.name, remain: p.remaining, total: p.total, days: p.days }));
          } else {
            PACKAGES[idx] = [];
          }
          return {
            i: idx,
            uid: a.uid,
            revision: a.revision || 1,
            name: a.name || a.uid,
            realm: a.realm || 'cn_personal',
            node: a.node_name || '',
            nodeId: a.node_id || null,
            s: sCode,
            banned: !!a.banned || a.status === 'banned',
            importCooldown: !!a.import_cooldown || a.status === 'import_cooldown',
            deletionPending: !!a.deletion_pending,
            manualDisabled: !!a.manual_disabled,
            systemDisabled: !!a.system_disabled,
            disabledReason: a.disabled_reason || '',
            disabled: !!a.disabled,
            forceEnabled: !!a.force_enabled,
            credit: a.credits,
            bonus: a.today_bonus || 0,
            ok: a.ok || 0,
            bad: a.failed || 0,
            time: a.last_seen || '',
            lastSeenAt: a.last_seen_at || null,
            accountCreatedAt: a.account_created_at || null,
            credentialCreatedAt: a.credential_created_at || null,
            credentialExpiresAt: a.credential_expires_at || null,
            accountAgeSec: (a.account_age_sec === 0 || a.account_age_sec) ? Number(a.account_age_sec) : null,
            credentialAgeSec: (a.credential_age_sec === 0 || a.credential_age_sec) ? Number(a.credential_age_sec) : null,
            ping: a.latency_ms,
            source: a.source || '',
            creditsEstimated: Boolean(a.credits_estimated || a.source === '估算'),
            hist7,
            hist30,
            dailyCredits: (a.daily_credits && typeof a.daily_credits === 'object') ? a.daily_credits : {},
            hourly_24h: Array.isArray(a.hourly_24h) ? a.hourly_24h : [],
            history: a.notes || '',
            cooldownUntil: a.cooldown_until || null,
            cooldownUntilCst: a.cooldown_until_cst || '',
            cooldownRemainingSec: Number(a.cooldown_remaining_sec || 0),
            demoted: !!a.demoted,
            demotedUntil: a.demoted_until || null,
            demotedUntilCst: a.demoted_until_cst || '',
            demotedRemainingSec: Number(a.demoted_remaining_sec || 0),
            hardCooldown: !!a.hard_cooldown,
            modelCooldowns: Array.isArray(a.model_cooldowns) ? a.model_cooldowns : []
          };
        });
      }

      if (Array.isArray(snap.models?.models)) {
        MODELS.length = 0;
        snap.models.models.forEach(m => {
          MODELS.push({
            id: m.id,
            name: m.name || m.id,
            realm: m.realm || 'CN',
            tier: m.tier || 'Auto',
            ctx: m.ctx || '—',
            out: m.out || '—',
            ttft: m.ttft || 0,
            color: m.color || '#6b9bd2',
            trend: Array.isArray(m.trend) && m.trend.length ? m.trend : [m.ttft || 0],
            hourly_ttft_24h: Array.isArray(m.hourly_ttft_24h) ? m.hourly_ttft_24h : [],
            synced: m.synced || '',
            request_count: Number(m.request_count || 0),
            disabled: !!m.disabled,
            context_length_override: m.context_length_override || null,
            thinking_supported: m.thinking_supported,
            thinking_can_disable: !!m.thinking_can_disable,
            thinking_efforts: Array.isArray(m.thinking_efforts) ? m.thinking_efforts : [],
            thinking_default: m.thinking_default || '',
            thinking_source: m.thinking_source || '',
            missing_since: m.missing_since || null,
            last_seen_at: m.last_seen_at || null
          });
        });
        MODELS.sort((a, b) => (b.request_count - a.request_count) || ((b.ttft > 0) - (a.ttft > 0)));
      }

      if (Array.isArray(snap.maintenance?.tasks)) {
        const uidToIdx = new Map(state.accounts.map((a, idx) => [a.uid, idx]));
        TASKS.length = 0;
        snap.maintenance.tasks.forEach(t => {
          const slots = Array.isArray(t.schedule_slots) ? t.schedule_slots : [];
          const done = [];
          const running = [];
          const waiting = [];
          const skipped = [];
          const failed = [];
          const isolated = [];
          const disabled = [];
          slots.forEach(s => {
            const idx = uidToIdx.get(s.uid);
            if (idx == null) return;
            if (s.state === 'done') done.push(idx);
            else if (s.state === 'running') running.push(idx);
            else if (s.state === 'failed' || s.state === 'node_timeout') failed.push(idx);
            else if (s.state === 'isolated' || s.state === 'banned') isolated.push(idx);
            else if (s.state === 'disabled') disabled.push(idx);
            else if (s.state === 'skipped' || s.state === 'cooldown') skipped.push(idx);
            else if (t.key === 'travel' && (s.state === 'waiting_claim' || s.state === 'traveling')) waiting.push(idx);
          });
          if (!slots.length && t.processed > 0) {
            for (let k = 0; k < Math.min(t.processed, state.accounts.length); k++) done.push(k);
          }
          TASKS.push({
            key: t.key,
            name: t.name,
            meaning: t.meaning || '',
            offWin: t.offWin || '00:00–24:00',
            owl: t.owl ?? 0,
            oww: t.oww ?? 100,
            sysWin: t.sysWin || '05:00–22:30',
            wl: t.wl ?? 20.83,
            ww: t.ww ?? 72.92,
            owl2: t.owl2 ?? null,
            wl2: t.wl2 ?? null,
            ww2: t.ww2 ?? null,
            recWin: t.recWin,
            recWl: t.recWl,
            recWw: t.recWw,
            processed: t.processed ?? done.length,
            total: t.total ?? state.accounts.length,
            skip: t.skip ?? skipped.length,
            fail: t.fail ?? (failed.length + isolated.length),
            disabled_count: t.disabled_count ?? disabled.length,
            isolated_count: t.isolated ?? isolated.length,
            waiting_claim: t.key === 'travel' ? (t.waiting_claim ?? waiting.length) : 0,
            duration: t.duration || '—',
            state: t.state || '待执行',
            tone: t.tone || 's4',
            display_state: t.display_state || 'waiting',
            in_window: !!t.in_window,
            in_off_window: t.in_off_window !== false,
            in_sys_window: !!t.in_sys_window,
            in_rec_window: !!t.in_rec_window,
            sys_lit: !!t.sys_lit,
            rec_lit: !!t.rec_lit,
            is_active: !!t.is_active,
            done,
            running,
            skipped,
            failed,
            isolated,
            disabled,
            waiting,
            prev: t.prev || '昨日 0/0',
            schedule_slots: slots
          });
        });
      }

      if (ov.usage && ov.usage['24H'] && ov.usage['6H']) {
        USAGE_SETS['24H'] = ov.usage['24H'];
        USAGE_SETS['6H'] = ov.usage['6H'];
      }
      if (ov.request_stats_24h && typeof ov.request_stats_24h === 'object') {
        state.requestStats24h = ov.request_stats_24h;
      } else if (ov.requests_24h != null) {
        state.requestStats24h = {
          req: Number(ov.requests_24h || 0),
          ok: Number(ov.success_24h || 0),
          fail: Math.max(0, Number(ov.requests_24h || 0) - Number(ov.success_24h || 0))
        };
      }

      const routingSrc = snap.routing || ov.routing;
      if (routingSrc) {
        applyRoutingSnapshot(routingSrc, false);
      }

      if (st.threshold != null && !state.settingsDirty) {
        state.settings.threshold = st.threshold;
        state.settings.refreshHours = st.refreshHours ?? state.settings.refreshHours;
        state.settings.dailyTasks = st.dailyTasks ?? state.settings.dailyTasks;
        if (typeof st.autoAssignNode === 'boolean') state.settings.autoAssignNode = st.autoAssignNode;
        state.settings.maxBodyMb = st.maxBodyMb ?? state.settings.maxBodyMb;
        state.settings.maxConcurrent = st.maxConcurrent ?? state.settings.maxConcurrent;
        state.settings.minDiskFreeGb = st.minDiskFreeGb ?? state.settings.minDiskFreeGb;
        state.settings.queueTimeoutSec = st.queueTimeoutSec ?? state.settings.queueTimeoutSec;
        state.settings.stickySessionHours = st.stickySessionHours ?? state.settings.stickySessionHours;
        if (st.concurrencyStrategy != null) state.settings.concurrencyStrategy = String(st.concurrencyStrategy).toLowerCase() === 'sticky' ? 'sticky' : 'spread';
        if (st.autoFailoverRetries != null) state.settings.autoFailoverRetries = Math.min(8, Math.max(0, Math.round(Number(st.autoFailoverRetries) || 0)));
        if (st.queueBusyWaitSec != null) state.settings.queueBusyWaitSec = Math.min(60, Math.max(0, Math.round(Number(st.queueBusyWaitSec) || 0)));
        if (st.queueBusyMode != null) state.settings.queueBusyMode = ['wait_only', 'switch_only'].includes(String(st.queueBusyMode).toLowerCase()) ? String(st.queueBusyMode).toLowerCase() : 'wait_then_switch';
        if (st.egressJitterMinMs != null) state.settings.egressJitterMinMs = Math.min(2000, Math.max(0, Math.round(Number(st.egressJitterMinMs) || 0)));
        if (st.egressJitterExtraMaxMs != null) state.settings.egressJitterExtraMaxMs = Math.min(2000, Math.max(0, Math.round(Number(st.egressJitterExtraMaxMs) || 0)));
        if (st.midStreamDemoteThreshold != null) state.settings.midStreamDemoteThreshold = Math.min(3, Math.max(1, Math.round(Number(st.midStreamDemoteThreshold) || 2)));
        if (st.midStreamDemoteMins != null) state.settings.midStreamDemoteMins = Math.min(120, Math.max(5, Math.round(Number(st.midStreamDemoteMins) || 30)));
        if (st.consecutiveFailThreshold != null) state.settings.consecutiveFailThreshold = Math.min(10, Math.max(3, Math.round(Number(st.consecutiveFailThreshold) || 5)));
        if (st.invalidThinkingFallback != null) state.settings.invalidThinkingFallback = normThinkFallback(st.invalidThinkingFallback);
        if (st.logRetentionDays != null) state.settings.logRetentionDays = Math.min(7, Math.max(1, Math.round(Number(st.logRetentionDays) || 1)));
        if (typeof st.lockSearchInputs === 'boolean') {
          state.settings.lockSearchInputs = st.lockSearchInputs;
          state.lockSearchInputs = st.lockSearchInputs;
        } else {
          state.settings.lockSearchInputs = !!state.lockSearchInputs;
        }
        state.settings.soft_cooldown = true;
        state.settings.autoRepairContext = true;
        if (st.starvedRescue != null) state.settings.starvedRescue = !!st.starvedRescue;
        if (st.logging_enabled != null) state.settings.logging_enabled = !!st.logging_enabled;
        captureSettingsBaseline();
      }
      lastAccSig = computeAccSig();

      if (pr.spki) {
        state.settings.spki = pr.spki;
        state.settings.endpoint = pr.endpoint || state.settings.endpoint;
        state.settings.autoEndpointUrl = pr.auto_endpoint || state.settings.autoEndpointUrl;
        if (pr.pair_code !== undefined) state.settings.pairCode = pr.pair_code || '------';
        if (Array.isArray(pr.devices)) {
          state.settings.devices = pr.devices.map(d => ({
            id: d.id,
            name: d.name,
            platform: d.platform || 'Android',
            maskedIp: d.masked_ip || '127.0.*.*',
            lastSeen: d.last_seen ? new Date(d.last_seen).toLocaleString('zh-CN', { hour12: false }).slice(5, 16) : '刚刚'
          }));
        }
      }

      if (Array.isArray(snap.logs?.logs)) {
        if (snap.logs.retention_days != null) {
          state.logMeta.retentionDays = Math.min(7, Math.max(1, Math.round(Number(snap.logs.retention_days) || 1)));
        }
        if (snap.logs.min_disk_free_gb != null) state.logMeta.minDiskFreeGb = Number(snap.logs.min_disk_free_gb || 1);
        if (snap.logs.disk_free_bytes != null) state.logMeta.diskFreeBytes = Number(snap.logs.disk_free_bytes || 0);
        if (typeof snap.logs.disk_guard_ok === 'boolean') state.logMeta.diskGuardOk = snap.logs.disk_guard_ok;
        const rustLogs = snap.logs.logs.map(l => ({
          id: l.id,
          time: l.time || '—',
          level: l.level || 'INFO',
          pinned: !!l.pinned,
          type: l.type || l.category || '系统',
          msg: l.msg || l.message || '',
          status: l.status || '完成',
          tone: l.tone || 's0',
          detail: l.detail || l.msg || '',
          extra: Array.isArray(l.extra) ? l.extra : []
        }));
        LOGS.splice(0, LOGS.length, ...rustLogs);
      }

      if (ov.host && Array.isArray(ov.host.mem) && ov.host.mem.length > 0) {
        state.host.cpu = (ov.host.cpu || []).slice(-24);
        state.host.mem = ov.host.mem.slice(-24);
        state.host.memTotal = Number(ov.host.mem_total || tel.host_mem_total_mb || 2048);
        state.host.up = (ov.host.up || []).slice(-24);
        state.host.down = (ov.host.down || []).slice(-24);
      } else if (tel.rss_mb != null) {
        const memVal = Number(tel.rss_mb || 0);
        const cpuVal = Number(tel.host_cpu_percent ?? tel.cpu_percent ?? 0);
        state.host.mem = [memVal];
        state.host.cpu = [cpuVal];
        state.host.up = [Number(tel.net_up_kbps || 0)];
        state.host.down = [Number(tel.net_down_kbps || 0)];
      }

      const fmtVerLabel = v => {
        const s = String(v || '').trim();
        if (!s) return 'V4.0.2';
        return /^[vV]/.test(s) ? s : `V${s}`;
      };
      if (snap.plugins && Array.isArray(snap.plugins.plugins)) {
        state.plugins = snap.plugins.plugins;
        if (snap.plugins.revision != null) state.pluginsRevision = snap.plugins.revision;
      }
      if ($('side-ver-label')) $('side-ver-label').textContent = fmtVerLabel(state.versionInfo?.version);
      drawMenu(false);
      if (rerender) navTo(state.page);
      return true;
    } catch (err) {
      console.warn('hydrateFromRust failed:', err);
      return false;
    }
  }

  function formatRoutingRow(ev) {
    const dt = ev.time ? new Date(ev.time) : new Date();
    const cst = new Date(dt.getTime() + 8 * 3600000);
    const timeStr = cst.toISOString().slice(11, 19);
    const proto = String(ev.protocol || 'OpenAI').toLowerCase().includes('claude') ? 'Claude' : 'OpenAI';
    const isFail = Number(ev.status || 200) >= 400;
    const attempts = Array.isArray(ev.attempts) ? ev.attempts : [];
    const isFailover = !!ev.failover_from || new Set(attempts.map(a => a.uid).filter(Boolean)).size > 1;
    const resolvedAcc = ev.uid ? state.accounts.find(a => a.uid === ev.uid) : null;
    const displayAcc = resolvedAcc?.name || ev.account || ev.uid || '—';
    const accText = attempts.length > 1
      ? attempts.map(a => a.account || a.uid || '—').join(' → ')
      : (ev.failover_from ? `${ev.failover_from} → ${displayAcc}` : displayAcc);
    const mapped = ev.client_status && ev.status && ev.status !== ev.client_status;
    const statusText = mapped && ev.client_status !== 200
      ? `${ev.status}→${ev.client_status}`
      : (isFail ? `ERR ${ev.status}` : (isFailover ? '已回退' : '200 OK'));
    return {
      key: ev.request_id || `${ev.time || ''}|${ev.model || ''}|${ev.uid || ''}|${ev.status || ''}`,
      time: timeStr,
      proto,
      model: ev.model || '—',
      account: accText,
      ttft: (ev.ttft_ms || 0) + 'ms',
      status: statusText,
      tone: isFail ? 's1' : (isFailover ? 's2' : 's0'),
      event: ev
    };
  }

  const getAcc = id => state.accounts.find(a => a.i === id);

  const totals = () => {
    const ok = state.accounts.reduce((s, a) => s + a.ok, 0);
    const bad = state.accounts.reduce((s, a) => s + a.bad, 0);
    const req = ok + bad;
    const available = state.accounts.filter(a => accountPillMeta(a).healthy).length;
    const credit = state.accounts.reduce((s, a) => s + (a.credit || 0), 0);
    const bonus = state.accounts.reduce((s, a) => s + (a.bonus || 0), 0);
    const unknown = state.accounts.filter(a => a.credit === null).length;
    return { ok, bad, req, rate: req ? (ok / req) * 100 : 0, available, credit, bonus, unknown };
  };

  /* ========================================================================
     3. MOTION UTILITIES: Sonner Stack, MorphButton, CountUp, Spotlight, Charts
     ======================================================================== */
  function sonner(msg, tone = 'ok') {
    const wrap = $('sonner');
    const item = document.createElement('div');
    item.className = 'sonner-item' + (tone === 'error' ? ' err' : '');
    item.innerHTML = `<span class="${tone === 'error' ? 'red' : 'green'}">${icon(tone === 'error' ? 'alert' : 'check', 15)}</span><span>${esc(msg)}</span>`;
    wrap.appendChild(item);
    while (wrap.children.length > 3) wrap.firstElementChild.remove();
    setTimeout(() => {
      item.classList.add('out');
      setTimeout(() => item.remove(), 240);
    }, 2600);
  }

  function triggerComponentRefreshFx(viewEl) {
    if (!viewEl || reducedMotion()) return;
    const id = viewEl.id;
    const pulseCls = (els, cls, stepMs = 34, durMs = 680) => {
      els.forEach((el, idx) => {
        const d = Math.min(idx, 12) * stepMs;
        el.classList.remove(cls);
        el.style.setProperty('--ri', `${d}ms`);
        void el.offsetWidth;
        el.classList.add(cls);
        setTimeout(() => el.classList.remove(cls), durMs + d);
      });
    };

    // 仅在手动刷新与切页时触发统一从左向右扫描揭示，与卡片定向扫掠动效
    if (id === 'view-overview') {
      pulseCls(viewEl.querySelectorAll('.kpi-val, .chart-legend b'), 'fx-num-roll', 36, 520);
      pulseCls(viewEl.querySelectorAll('.kpi-card, .chart-card'), 'fx-tile-sweep', 32, 660);
      pulseCls(viewEl.querySelectorAll('#chart-sys, #chart-net'), 'fx-svg-redraw', 60, 760);
      pulseCls(viewEl.querySelectorAll('#ov-vol-tbody tr'), 'fx-log-slide', 26, 540);
    } else if (id === 'view-tasks') {
      pulseCls(viewEl.querySelectorAll('.health-box strong'), 'fx-num-roll', 42, 520);
      pulseCls(viewEl.querySelectorAll('.task-card, .task-queue-win'), 'fx-tile-sweep', 34, 660);
      pulseCls(viewEl.querySelectorAll('.timeline-track'), 'fx-timeline-sweep', 50, 740);
    } else if (id === 'view-people') {
      pulseCls(viewEl.querySelectorAll('.acc-card'), 'fx-tile-sweep', 26, 660);
      pulseCls(viewEl.querySelectorAll('.acc-card .meter > i'), 'fx-meter-rebound', 34, 660);
      pulseCls(viewEl.querySelectorAll('.acc-card .acc-bal-top b, .acc-card .acc-counts b'), 'fx-num-roll', 20, 500);
    } else if (id === 'view-exit') {
      pulseCls(viewEl.querySelectorAll('.node-card'), 'fx-tile-sweep', 22, 660);
      pulseCls(viewEl.querySelectorAll('.node-card .node-flag'), 'fx-node-ping', 32, 660);
      pulseCls(viewEl.querySelectorAll('.node-card .stacked-meter .sm-seg'), 'fx-meter-rebound', 32, 660);
      pulseCls(viewEl.querySelectorAll('.node-card b.mono'), 'fx-num-roll', 28, 500);
    } else if (id === 'view-box') {
      pulseCls(viewEl.querySelectorAll('.model-card'), 'fx-tile-sweep', 30, 660);
      pulseCls(viewEl.querySelectorAll('.model-card .model-mark'), 'fx-node-ping', 40, 660);
      pulseCls(viewEl.querySelectorAll('.model-card svg'), 'fx-svg-redraw', 50, 760);
    } else if (id === 'view-pie') {
      animateCountUps(viewEl);
      pulseCls(viewEl.querySelectorAll('#pts-hero-chart-box svg'), 'fx-svg-redraw', 0, 760);
      pulseCls(viewEl.querySelectorAll('.pts-acc-card'), 'fx-tile-sweep', 28, 660);
      pulseCls(viewEl.querySelectorAll('.stacked-meter .sm-seg'), 'fx-meter-rebound', 24, 660);
      pulseCls(viewEl.querySelectorAll('.pts-card-val'), 'fx-num-roll', 30, 500);
    } else if (id === 'view-bar') {
      animateCountUps(viewEl);
      pulseCls(viewEl.querySelectorAll('#usage-trend-chart-box svg'), 'fx-svg-redraw', 50, 760);
      pulseCls(viewEl.querySelectorAll('.meter > i, .stacked-meter .sm-seg'), 'fx-meter-rebound', 28, 660);
      pulseCls(viewEl.querySelectorAll('.kpi-val'), 'fx-num-roll', 34, 500);
    } else if (id === 'view-logs') {
      pulseCls(viewEl.querySelectorAll('.log-row'), 'fx-log-slide', 32, 560);
    } else if (id === 'view-settings') {
      pulseCls(viewEl.querySelectorAll('.limit-tile, .set-card'), 'fx-tile-sweep', 28, 660);
    }
  }

  /* 切页后对当前视图内所有折线图统一执行一次由左向右揭示动画 */
  function triggerChartSweepLTR(viewEl) {
    if (!viewEl || reducedMotion()) return;
    const targets = viewEl.querySelectorAll('#chart-sys, #chart-net, .model-card svg, #pts-hero-chart-box svg, #usage-trend-chart-box svg, .chart-scrub svg');
    targets.forEach((el, idx) => {
      if (el.classList.contains('fx-svg-redraw')) return;
      el.style.setProperty('--ri', `${Math.min(idx, 6) * 45}ms`);
      el.classList.add('fx-svg-redraw');
      setTimeout(() => el.classList.remove('fx-svg-redraw'), 820 + Math.min(idx, 6) * 45);
    });
  }

  /* 将设置项规范化为与后端 update_settings 完全一致的有效值，防止滑块抖动误报未保存 */
  function normalizeSettingsSnapshot(src) {
    const s = src || {};
    const thr = Math.min(1e9, Math.max(0, Number.isFinite(Number(s.threshold)) ? Number(s.threshold) : 100));
    const ref = Math.min(8760, Math.max(1, Math.round(Number.isFinite(Number(s.refreshHours)) ? Number(s.refreshHours) : 12)));
    const rawBody = Number(s.maxBodyMb);
    const maxBodyMb = (!Number.isFinite(rawBody) || rawBody <= 0) ? 0 : Math.min(1024, Math.max(1, Math.round(rawBody)));
    const rawCon = Number(s.maxConcurrent);
    const maxConcurrent = (!Number.isFinite(rawCon) || rawCon <= 0) ? 0 : Math.min(512, Math.max(1, Math.round(rawCon)));
    const rawDisk = Number(s.minDiskFreeGb);
    const minDiskFreeGb = Number((Math.min(512, Math.max(0.5, Number.isFinite(rawDisk) ? rawDisk : 1))).toFixed(1));
    const rawQ = Number(s.queueTimeoutSec);
    const queueTimeoutSec = (!Number.isFinite(rawQ) || rawQ <= 0) ? 0 : Math.min(3600, Math.max(5, Math.round(rawQ)));
    const rawSticky = Number(s.stickySessionHours);
    const stickySessionHours = Number.isFinite(rawSticky) ? Math.min(24, Math.max(0, Math.round(rawSticky))) : 12;
    const concurrencyStrategy = String(s.concurrencyStrategy || '').trim().toLowerCase() === 'sticky' ? 'sticky' : 'spread';
    const rawRetry = Number(s.autoFailoverRetries);
    const autoFailoverRetries = Number.isFinite(rawRetry) ? Math.min(8, Math.max(0, Math.round(rawRetry))) : 2;
    const rawBusyWait = Number(s.queueBusyWaitSec);
    const queueBusyWaitSec = Number.isFinite(rawBusyWait) ? Math.min(60, Math.max(0, Math.round(rawBusyWait))) : 20;
    const rawBusyMode = String(s.queueBusyMode || '').trim().toLowerCase();
    const queueBusyMode = (rawBusyMode === 'wait_only' || rawBusyMode === 'switch_only') ? rawBusyMode : 'wait_then_switch';
    const rawJitMin = Number(s.egressJitterMinMs);
    const egressJitterMinMs = Number.isFinite(rawJitMin) ? Math.min(2000, Math.max(0, Math.round(rawJitMin))) : 250;
    const rawJitMax = Number(s.egressJitterExtraMaxMs);
    const egressJitterExtraMaxMs = Number.isFinite(rawJitMax) ? Math.min(2000, Math.max(0, Math.round(rawJitMax))) : 150;
    const rawDemoteThr = Number(s.midStreamDemoteThreshold);
    const midStreamDemoteThreshold = Number.isFinite(rawDemoteThr) ? Math.min(3, Math.max(1, Math.round(rawDemoteThr))) : 2;
    const rawDemoteMins = Number(s.midStreamDemoteMins);
    const midStreamDemoteMins = Number.isFinite(rawDemoteMins) ? Math.min(120, Math.max(5, Math.round(rawDemoteMins))) : 30;
    const rawFailCd = Number(s.consecutiveFailThreshold);
    const consecutiveFailThreshold = Number.isFinite(rawFailCd) ? Math.min(10, Math.max(3, Math.round(rawFailCd))) : 5;
    const invalidThinkingFallback = normThinkFallback(s.invalidThinkingFallback);
    const rawRetDays = Number(s.logRetentionDays);
    const logRetentionDays = Number.isFinite(rawRetDays) ? Math.min(7, Math.max(1, Math.round(rawRetDays))) : 1;
    return {
      threshold: thr,
      refreshHours: ref,
      dailyTasks: !!s.dailyTasks,
      autoAssignNode: !!s.autoAssignNode,
      maxBodyMb,
      maxConcurrent,
      minDiskFreeGb,
      queueTimeoutSec,
      stickySessionHours,
      concurrencyStrategy,
      autoFailoverRetries,
      queueBusyWaitSec,
      queueBusyMode,
      egressJitterMinMs,
      egressJitterExtraMaxMs,
      midStreamDemoteThreshold,
      midStreamDemoteMins,
      consecutiveFailThreshold,
      invalidThinkingFallback,
      logRetentionDays,
      lockSearchInputs: !!s.lockSearchInputs,
      soft_cooldown: true,
      autoRepairContext: true,
      starvedRescue: s.starvedRescue !== false,
      logging_enabled: s.logging_enabled !== false
    };
  }

  function captureSettingsBaseline() {
    state.settingsBaseline = normalizeSettingsSnapshot(state.settings);
    state.settingsDirty = false;
  }

  function computeSettingsFormNormalized() {
    const readNum = (id, fallback) => {
      const el = $(id);
      if (!el || el.value === '') return fallback;
      const n = Number(el.value);
      return Number.isFinite(n) ? n : fallback;
    };
    return normalizeSettingsSnapshot({
      threshold: readNum('s-threshold', state.settings.threshold),
      refreshHours: readNum('s-refresh', state.settings.refreshHours),
      dailyTasks: state.settings.dailyTasks,
      autoAssignNode: !!state.settings.autoAssignNode,
      maxBodyMb: readNum('s-body', state.settings.maxBodyMb),
      maxConcurrent: readNum('s-con', state.settings.maxConcurrent),
      minDiskFreeGb: readNum('s-disk', state.settings.minDiskFreeGb),
      queueTimeoutSec: readNum('s-queue', state.settings.queueTimeoutSec),
      stickySessionHours: readNum('s-sticky', state.settings.stickySessionHours),
      concurrencyStrategy: String(state.settings.concurrencyStrategy || '').trim().toLowerCase() === 'sticky' ? 'sticky' : 'spread',
      autoFailoverRetries: readNum('s-retry', state.settings.autoFailoverRetries),
      queueBusyWaitSec: readNum('s-busy-wait', state.settings.queueBusyWaitSec),
      queueBusyMode: state.settings.queueBusyMode,
      egressJitterMinMs: readNum('s-jitter-min', state.settings.egressJitterMinMs),
      egressJitterExtraMaxMs: readNum('s-jitter-max', state.settings.egressJitterExtraMaxMs),
      midStreamDemoteThreshold: readNum('s-demote-cnt', state.settings.midStreamDemoteThreshold),
      midStreamDemoteMins: readNum('s-demote-min', state.settings.midStreamDemoteMins),
      consecutiveFailThreshold: readNum('s-fail-cd', state.settings.consecutiveFailThreshold),
      invalidThinkingFallback: (() => {
        const rng = $('s-think-fb-rng');
        if (rng) {
          const st = THINK_FALLBACK_STOPS[Math.min(THINK_FALLBACK_STOPS.length - 1, Math.max(0, Math.round(Number(rng.value) || 0)))];
          if (st) return st.key;
        }
        return normThinkFallback(state.settings.invalidThinkingFallback);
      })(),
      logRetentionDays: readNum('s-log-days', state.settings.logRetentionDays),
      lockSearchInputs: !!state.settings.lockSearchInputs,
      soft_cooldown: true,
      autoRepairContext: true,
      starvedRescue: state.settings.starvedRescue,
      logging_enabled: state.settings.logging_enabled
    });
  }

  function syncBusyConflictUi() {
    const note = $('s-busy-conflict-note');
    const waitTile = document.querySelector('[data-limit-tile="s-busy-wait"]');
    const waitInp = $('s-busy-wait');
    const bm = ['wait_only', 'switch_only'].includes(String(state.settings.queueBusyMode || '').toLowerCase())
      ? String(state.settings.queueBusyMode).toLowerCase()
      : 'wait_then_switch';
    const waitSec = waitInp && waitInp.value !== '' ? Number(waitInp.value) : Number(state.settings.queueBusyWaitSec);
    const w = Number.isFinite(waitSec) ? waitSec : 20;
    if (waitTile) waitTile.style.opacity = bm === 'switch_only' ? '0.52' : '';
    if (!note) return;
    if (bm === 'wait_only' && w <= 0) {
      note.textContent = '冲突提示：当前为「仅同号等待」但等待预算为 0 秒，遇 6020 将直接返回 429。';
    } else if (bm === 'switch_only' && w > 0) {
      note.textContent = `提示：当前为「直接换号」，已跳过等待，「6020排队等待（${w} 秒）」不会生效。`;
    } else {
      note.textContent = '';
    }
  }

  function syncSettingsDirtyUi() {
    syncBusyConflictUi();
    if (!state.settingsBaseline) captureSettingsBaseline();
    const cur = computeSettingsFormNormalized();
    const base = state.settingsBaseline;
    const dirty = JSON.stringify(cur) !== JSON.stringify(base);
    state.settingsDirty = dirty;
    const sb = $('save-settings-btn');
    if (sb) sb.textContent = dirty ? '保存设置 · 未保存' : '保存设置';
    return dirty;
  }

  function morphActionBtn(btn, msg) {
    if (btn.disabled) return;
    const orig = btn.innerHTML;
    const isRef = btn.classList.contains('btn-refresh');
    btn.disabled = true;
    btn.classList.add('is-busy');
    if (isRef) {
      btn.classList.add('spinning');
      triggerComponentRefreshFx(btn.closest('.view'));
    } else {
      btn.innerHTML = `<span class="spin-ring"></span><span>处理中…</span>`;
    }
    setTimeout(() => {
      btn.classList.remove('is-busy', 'spinning');
      btn.classList.add('is-done');
      btn.innerHTML = `${icon('check', 14)}<span>${isRef ? '已刷新' : '已完成'}</span>`;
      if (msg) sonner(msg);
      setTimeout(() => {
        btn.classList.remove('is-done');
        btn.disabled = false;
        btn.innerHTML = orig;
      }, 900);
    }, reducedMotion() ? 20 : 480);
  }

  function animateCountUps(root = document) {
    if (reducedMotion()) return;
    root.querySelectorAll('[data-count-to]').forEach(el => {
      const target = Number(el.dataset.countTo);
      const dec = Number(el.dataset.countDec || 0);
      const pfx = el.dataset.countPrefix || '';
      const start = performance.now(), dur = 420;
      const step = now => {
        const t = Math.min(1, (now - start) / dur);
        const ease = 1 - Math.pow(1 - t, 3);
        const val = target * ease;
        el.textContent = pfx + (dec ? val.toFixed(dec) : fmt(Math.round(val)));
        if (t < 1) requestAnimationFrame(step);
      };
      requestAnimationFrame(step);
    });
  }

  const tooltip = $('tooltip');
  function showTip(e, html) {
    const dlg = $('drawer');
    const host = (dlg && dlg.open) ? dlg : document.body;
    if (tooltip.parentElement !== host) host.appendChild(tooltip);
    tooltip.innerHTML = html;
    tooltip.classList.add('show');
    const pad = 12;
    let x = e.clientX + 14, y = e.clientY - 36;
    const r = tooltip.getBoundingClientRect();
    if (x + r.width > window.innerWidth - pad) x = Math.max(pad, e.clientX - r.width - 14);
    if (y < pad) y = e.clientY + 18;
    if (y + r.height > window.innerHeight - pad) y = Math.max(pad, e.clientY - r.height - 14);
    tooltip.style.left = x + 'px';
    tooltip.style.top = y + 'px';
  }
  function hideTip() { tooltip.classList.remove('show'); }

  function positionSegments(root = document) {
    root.querySelectorAll('.seg').forEach(seg => {
      const active = seg.querySelector('button.on');
      if (!active) return;
      let thumb = seg.querySelector('.seg-thumb');
      if (!thumb) { thumb = document.createElement('span'); thumb.className = 'seg-thumb'; seg.prepend(thumb); }
      thumb.style.width = active.offsetWidth + 'px';
      thumb.style.transform = `translateX(${active.offsetLeft - 2}px)`;
    });
  }

  function burstSparks(x, y, colors = ['#3fb97a', '#6b9bd2', '#b4b4bc', '#d99b38']) {
    if (reducedMotion()) return;
    for (let i = 0; i < 10; i++) {
      const d = document.createElement('span');
      d.className = 'spark-dot';
      const ang = (Math.PI * 2 * i) / 10 + Math.random() * 0.45;
      const dist = 22 + Math.random() * 28;
      d.style.left = x + 'px'; d.style.top = y + 'px';
      d.style.background = colors[i % colors.length];
      d.style.setProperty('--dx', Math.cos(ang) * dist + 'px');
      d.style.setProperty('--dy', Math.sin(ang) * dist + 'px');
      document.body.appendChild(d);
      setTimeout(() => d.remove(), 620);
    }
  }
  function sonarPing(x, y) {
    if (reducedMotion()) return;
    const r = document.createElement('span');
    r.className = 'sonar-ring';
    r.style.left = x + 'px'; r.style.top = y + 'px';
    document.body.appendChild(r);
    setTimeout(() => r.remove(), 700);
  }
  function positionSubnav(root = document, instant = false) {
    const nav = root.querySelector('.settings-subnav');
    if (!nav) return;
    const bar = nav.querySelector('.subnav-bar');
    const active = nav.querySelector('.subnav-btn.on');
    if (bar && active) {
      if (instant) bar.style.transition = 'none';
      bar.style.width = active.offsetWidth + 'px';
      bar.style.transform = `translateX(${active.offsetLeft}px)`;
      if (instant) {
        void bar.offsetWidth;
        bar.style.transition = '';
      }
    }
  }
  document.addEventListener('pointerdown', e => {
    if (reducedMotion()) return;
    const el = e.target.closest('.btn, .btn-primary, .btn-icon, .s-chip, .chip, .navitem, .d-option');
    if (!el) return;
    const r = el.getBoundingClientRect();
    const w = document.createElement('span');
    w.className = 'ripple-wave';
    const sz = Math.max(r.width, r.height) * 0.7;
    w.style.width = w.style.height = sz + 'px';
    w.style.left = (e.clientX - r.left - sz / 2) + 'px';
    w.style.top = (e.clientY - r.top - sz / 2) + 'px';
    el.appendChild(w);
    setTimeout(() => w.remove(), 540);
  });

  let drawerToken = 0;
  let drawerSavedScrollY = 0;
  let drawerScrollLocked = false;
  const drawerStack = [];
  function renderDrawerView(entry, animCls = '') {
    const d = $('drawer');
    const { title, bodyHtml, opts = {} } = entry;
    const isSub = drawerStack.length > 1;
    const pillHtml = opts.pill || '';
    const subHtml = opts.sub ? `<div class="drawer-sub">${opts.sub}</div>` : '';
    const footHtml = opts.foot ? `<div class="drawer-foot">${opts.foot}</div>` : '';
    if (tooltip.parentElement !== document.body) document.body.appendChild(tooltip);
    d.innerHTML = `
      <div class="drawer-head">
        <div class="drawer-head-left">
          <div style="min-width:0">
            <div style="display:flex;align-items:center;gap:10px;flex-wrap:nowrap;min-width:0"><h2 id="drawer-title">${esc(title)}</h2>${pillHtml}</div>
            ${subHtml}
          </div>
        </div>
        <button class="btn-icon" id="drawer-close" title="${isSub ? '返回上一级' : '关闭'}" aria-label="${isSub ? '返回上一级' : '关闭'}">${icon(isSub ? 'back' : 'close', 17)}</button>
      </div>
      <div class="drawer-scroll ${animCls}">${bodyHtml}</div>
      ${footHtml}
    `;
    if (!d.open) {
      drawerSavedScrollY = window.scrollY || document.documentElement.scrollTop || 0;
      document.body.style.position = 'fixed';
      document.body.style.top = `-${drawerSavedScrollY}px`;
      document.body.style.left = '0';
      document.body.style.right = '0';
      document.body.style.width = '100%';
      drawerScrollLocked = true;
      d.showModal();
    }
    document.body.classList.add('drawer-open');
    const sc = d.querySelector('.drawer-scroll');
    if (sc) sc.scrollTop = 0;
    $('drawer-close').onclick = isSub ? popDrawer : closeDrawer;
    positionSegments(d);
    bindInteractiveCharts(d);
    refreshOverflowFades(d);
  }
  function openDrawer(title, bodyHtml, opts = {}) {
    const d = $('drawer');
    drawerToken++;
    d.classList.remove('closing');
    const wasOpen = d.open;
    const entry = { title, bodyHtml, opts };
    let animCls = '';
    if (wasOpen && opts.replace && drawerStack.length) { drawerStack[drawerStack.length - 1] = entry; animCls = opts.animCls || 'tab-morph'; }
    else if (wasOpen) { drawerStack.push(entry); animCls = 'push-in'; }
    else { drawerStack.length = 0; drawerStack.push(entry); }
    renderDrawerView(entry, animCls);
  }
  function popDrawer() {
    if (drawerStack.length <= 1) { closeDrawer(); return; }
    drawerStack.pop();
    renderDrawerView(drawerStack[drawerStack.length - 1], 'pop-in');
  }
  function closeDrawer() {
    stopOAuthPolling();
    const d = $('drawer');
    drawerStack.length = 0;
    if (!d.open || d.classList.contains('closing')) return;
    const token = ++drawerToken;
    const done = () => {
      if (token === drawerToken) {
        hideTip();
        if (tooltip.parentElement !== document.body) document.body.appendChild(tooltip);
        d.close();
        d.classList.remove('closing');
        document.body.classList.remove('drawer-open');
        if (drawerScrollLocked) {
          drawerScrollLocked = false;
          document.body.style.position = '';
          document.body.style.top = '';
          document.body.style.left = '';
          document.body.style.right = '';
          document.body.style.width = '';
          window.scrollTo({ top: drawerSavedScrollY, behavior: 'instant' });
        }
      }
    };
    if (reducedMotion()) { done(); return; }
    d.classList.add('closing');
    setTimeout(done, 180);
  }
  $('drawer').addEventListener('cancel', e => { e.preventDefault(); closeDrawer(); });
  $('drawer').addEventListener('click', e => {
    if (e.target === $('drawer')) {
      const r = $('drawer').getBoundingClientRect();
      if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) closeDrawer();
    }
  });

  function sparkSvg(vals, color, w = 68, h = 22) {
    if (!vals || !vals.length) return '';
    const rawMin = Math.min(...vals), rawMax = Math.max(...vals);
    const min = rawMin - 2, max = Math.max(min + 4, rawMax + 2);
    const pts = vals.map((v, i) => [+(2 + i * (w - 4) / Math.max(1, vals.length - 1)).toFixed(1), +(h - 3 - ((v - min) / (max - min)) * (h - 6)).toFixed(1)]);
    const d = pts.map((p, i) => (i ? 'L' : 'M') + p[0] + ' ' + p[1]).join(' ');
    const last = pts[pts.length - 1];
    return `<svg class="kpi-spark" viewBox="0 0 ${w} ${h}" aria-hidden="true"><path d="${d}" fill="none" stroke="${color}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><circle cx="${last[0]}" cy="${last[1]}" r="2.5" fill="${color}"/></svg>`;
  }

  function sparkRateSvg(vals, color, w = 68, h = 22) {
    if (!vals || !vals.length) return '';
    const clamped = vals.map(v => Math.max(0, Math.min(100, Number(v) || 0)));
    const rawMin = Math.min(...clamped), rawMax = Math.max(...clamped);
    // 百分比折线高度受控在 [0, 100] 内并保留上下边距，避免小波动撑满或越界裁剪
    let min = Math.max(0, Math.min(rawMin - 6, 80));
    let max = Math.min(100, Math.max(rawMax + 4, min + 20));
    if (max - min < 20) min = Math.max(0, max - 20);
    const pts = clamped.map((v, i) => [+(2 + i * (w - 4) / Math.max(1, clamped.length - 1)).toFixed(1), +(h - 3 - ((v - min) / Math.max(1, max - min)) * (h - 6)).toFixed(1)]);
    const d = pts.map((p, i) => (i ? 'L' : 'M') + p[0] + ' ' + p[1]).join(' ');
    const last = pts[pts.length - 1];
    return `<svg class="kpi-spark" viewBox="0 0 ${w} ${h}" aria-hidden="true"><path d="${d}" fill="none" stroke="${color}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><circle cx="${last[0]}" cy="${last[1]}" r="2.5" fill="${color}"/></svg>`;
  }

  let chartCounter = 0;
  const chartRegistry = new Map();
  function computeLinePts(values, w, h, padX, padTop, padBot, yMinZero) {
    const nums = values.map(v => {
      const n = Number(v);
      return Number.isFinite(n) ? n : 0;
    });
    const rawMin = Math.min(...nums);
    const rawMax = Math.max(...nums);
    const avg = nums.reduce((s, v) => s + v, 0) / Math.max(1, nums.length);
    const span = rawMax - rawMin;
    let minVal, maxVal;
    if (yMinZero) {
      minVal = 0;
      maxVal = Math.max(10, Math.ceil(rawMax * 1.2));
    } else {
      const calmSpan = Math.max(span * 1.8, Math.abs(avg) * 0.28, 20);
      const mid = (rawMin + rawMax) / 2;
      minVal = Math.max(0, Math.floor(mid - calmSpan / 2));
      maxVal = Math.max(minVal + 10, Math.ceil(mid + calmSpan / 2));
    }
    return nums.map((v, i) => [
      +(padX + i * (w - padX * 2) / Math.max(1, nums.length - 1)).toFixed(1),
      +(h - padBot - ((v - minVal) / (maxVal - minVal)) * (h - padTop - padBot)).toFixed(1)
    ]);
  }

  function resamplePts(pts, count) {
    if (!pts || !pts.length) return [];
    if (pts.length === 1) return Array.from({ length: count }, () => [pts[0][0], pts[0][1]]);
    const out = [];
    for (let i = 0; i < count; i++) {
      const t = (i / Math.max(1, count - 1)) * (pts.length - 1);
      const lo = Math.floor(t);
      const hi = Math.min(pts.length - 1, lo + 1);
      const f = t - lo;
      out.push([
        pts[lo][0] + (pts[hi][0] - pts[lo][0]) * f,
        pts[lo][1] + (pts[hi][1] - pts[lo][1]) * f
      ]);
    }
    return out;
  }

  function interactiveLineChart({ values, labels, color = '#3fb97a', unit = '', dashedTail = false, w = 520, h = 136, yMinZero = false }) {
    if (!values || !values.length) {
      return '<div class="muted" style="padding:36px 0;text-align:center;font-size:12px">暂无历史轨迹</div>';
    }
    const id = 'ichart-' + (++chartCounter);
    const padX = 10, padTop = 14, padBot = 12;
    const pts = computeLinePts(values, w, h, padX, padTop, padBot, yMinZero);
    const line = pts.map((p, i) => (i ? 'L' : 'M') + p[0] + ' ' + p[1]).join(' ');
    const area = `${line} L ${pts.at(-1)[0]} ${h - padBot} L ${pts[0][0]} ${h - padBot} Z`;
    const gid = 'ig_' + chartCounter;
    const grid = [0.15, 0.5, 0.85].map(f => {
      const y = (h - padBot - f * (h - padTop - padBot)).toFixed(1);
      return `<line x1="${padX}" y1="${y}" x2="${w - padX}" y2="${y}" stroke="rgba(255,255,255,0.055)" stroke-dasharray="3 4"/>`;
    }).join('');
    const dots = values.length <= 14 ? pts.map(p => `<circle cx="${p[0]}" cy="${p[1]}" r="2.8" fill="#0d1016" stroke="${color}" stroke-width="1.8"/>`).join('') : '';
    chartRegistry.set(id, { pts, values, labels, color, unit, w, h, padX, padTop, padBot, gid });
    return `
      <div class="svg-box chart-scrub" style="height:${h}px" data-chart-id="${id}">
        <svg viewBox="0 0 ${w} ${h}" preserveAspectRatio="none">
          <defs><linearGradient id="${gid}" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="${color}" stop-opacity="0.26"/><stop offset="100%" stop-color="${color}" stop-opacity="0"/></linearGradient></defs>
          ${grid}
          <path class="ichart-area" d="${area}" fill="url(#${gid})"/>
          <path class="${dashedTail ? '' : 'ichart-line'}" d="${line}" fill="none" stroke="${color}" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" ${dashedTail ? 'stroke-dasharray="5 4"' : ''}/>
          <g class="ichart-dots">${dots}</g>
          <line class="scrub-line" x1="0" y1="${padTop}" x2="0" y2="${h - padBot}"/>
          <circle class="scrub-dot" cx="0" cy="0" r="4.5" fill="${color}" stroke="#07080b" stroke-width="2"/>
        </svg>
      </div>
    `;
  }

  function morphInteractiveLineChart(container, cfg) {
    if (!container) return;
    if (!cfg || !Array.isArray(cfg.values) || cfg.values.length < 2) {
      if (container._morphRaf) { cancelAnimationFrame(container._morphRaf); container._morphRaf = null; }
      container.innerHTML = cfg?.emptyText || '<div class="muted" style="padding:36px 0;text-align:center;font-size:12px">累计历史采样点不足两条，后续每日自动落盘形成趋势</div>';
      return;
    }
    const existingBox = container.querySelector('[data-chart-id]');
    const prevCfg = existingBox ? chartRegistry.get(existingBox.dataset.chartId) : null;
    if (!existingBox || !prevCfg || reducedMotion()) {
      container.innerHTML = interactiveLineChart(cfg);
      bindInteractiveCharts(container);
      return;
    }
    const w = prevCfg.w || cfg.w || 520;
    const h = prevCfg.h || cfg.h || 136;
    const padX = prevCfg.padX ?? 10;
    const padTop = prevCfg.padTop ?? 14;
    const padBot = prevCfg.padBot ?? 12;
    const color = cfg.color || prevCfg.color || '#3fb97a';
    const nextPts = computeLinePts(cfg.values, w, h, padX, padTop, padBot, !!cfg.yMinZero);

    const lineEl = existingBox.querySelector('.ichart-line');
    const areaEl = existingBox.querySelector('.ichart-area');
    const dotsEl = existingBox.querySelector('.ichart-dots');
    const scrubDot = existingBox.querySelector('.scrub-dot');
    const gradStops = existingBox.querySelectorAll(`#${prevCfg.gid} stop`);
    if (!lineEl || !areaEl) {
      container.innerHTML = interactiveLineChart(cfg);
      bindInteractiveCharts(container);
      return;
    }

    if (container._morphRaf) cancelAnimationFrame(container._morphRaf);
    existingBox.classList.add('ichart-morphing');
    lineEl.setAttribute('stroke', color);
    if (scrubDot) scrubDot.setAttribute('fill', color);
    gradStops.forEach(st => st.setAttribute('stop-color', color));
    if (dotsEl) dotsEl.innerHTML = '';

    const n = Math.max(prevCfg.pts.length, nextPts.length, 32);
    const fromPts = resamplePts(prevCfg.pts, n);
    const toPts = resamplePts(nextPts, n);
    const start = performance.now();
    const dur = 420;

    // Update registry immediately so pointer hover matches the target data once morphed
    chartRegistry.set(existingBox.dataset.chartId, {
      ...prevCfg,
      pts: nextPts,
      values: cfg.values,
      labels: cfg.labels,
      color,
      unit: cfg.unit ?? prevCfg.unit
    });

    const step = now => {
      const rawT = Math.min(1, (now - start) / dur);
      const ease = 1 - Math.pow(1 - rawT, 3);
      let d = '';
      for (let i = 0; i < n; i++) {
        const x = (fromPts[i][0] + (toPts[i][0] - fromPts[i][0]) * ease).toFixed(1);
        const y = (fromPts[i][1] + (toPts[i][1] - fromPts[i][1]) * ease).toFixed(1);
        d += (i ? 'L' : 'M') + x + ' ' + y + ' ';
      }
      const lastX = (fromPts[n - 1][0] + (toPts[n - 1][0] - fromPts[n - 1][0]) * ease).toFixed(1);
      const firstX = (fromPts[0][0] + (toPts[0][0] - fromPts[0][0]) * ease).toFixed(1);
      lineEl.setAttribute('d', d.trim());
      areaEl.setAttribute('d', `${d}L ${lastX} ${h - padBot} L ${firstX} ${h - padBot} Z`);
      if (rawT < 1) {
        container._morphRaf = requestAnimationFrame(step);
      } else {
        container._morphRaf = null;
        if (dotsEl) {
          dotsEl.innerHTML = cfg.values.length <= 14
            ? nextPts.map(p => `<circle cx="${p[0]}" cy="${p[1]}" r="2.8" fill="#0d1016" stroke="${color}" stroke-width="1.8"/>`).join('')
            : '';
        }
      }
    };
    container._morphRaf = requestAnimationFrame(step);
  }

  function pruneDetachedCharts() {
    if (chartRegistry.size <= 32) return;
    for (const key of chartRegistry.keys()) {
      if (!document.querySelector(`[data-chart-id="${CSS.escape(key)}"]`)) {
        chartRegistry.delete(key);
      }
    }
  }

  function bindInteractiveCharts(root = document) {
    pruneDetachedCharts();
    root.querySelectorAll('[data-chart-id]').forEach(box => {
      if (!chartRegistry.has(box.dataset.chartId) || box._bound) return;
      box._bound = true;
      const line = box.querySelector('.scrub-line'), dot = box.querySelector('.scrub-dot');
      box.addEventListener('pointermove', e => {
        const cfg = chartRegistry.get(box.dataset.chartId);
        if (!cfg || !cfg.pts || !cfg.pts.length) return;
        const r = box.getBoundingClientRect();
        const ratio = Math.min(1, Math.max(0, (e.clientX - r.left) / Math.max(1, r.width)));
        const idx = Math.round(ratio * (cfg.pts.length - 1));
        const p = cfg.pts[idx];
        box.classList.add('hovering');
        if (line) { line.setAttribute('x1', p[0]); line.setAttribute('x2', p[0]); }
        if (dot) { dot.setAttribute('cx', p[0]); dot.setAttribute('cy', p[1]); }
        showTip(e, `<span class="muted">${esc(cfg.labels?.[idx] || '#' + (idx + 1))}</span> · <b class="mono">${fmt(cfg.values[idx])}${cfg.unit}</b>`);
      });
      box.addEventListener('pointerleave', () => { box.classList.remove('hovering'); hideTip(); });
    });
  }

  function niceCeiling(peak, floor, steps, headroom = 0.68) {
    const p = Math.max(0, Number(peak) || 0);
    if (p <= floor * headroom) return floor;
    for (const s of steps) {
      if (p <= s * headroom) return s;
    }
    return Math.ceil((p / headroom) / 10) * 10;
  }

  function smoothBezierPath(pts) {
    if (!pts.length) return '';
    if (pts.length === 1) return `M ${pts[0][0]} ${pts[0][1]}`;
    if (pts.length === 2) return `M ${pts[0][0]} ${pts[0][1]} L ${pts[1][0]} ${pts[1][1]}`;
    let d = `M ${pts[0][0]} ${pts[0][1]}`;
    for (let i = 0; i < pts.length - 1; i++) {
      const p0 = pts[Math.max(0, i - 1)];
      const p1 = pts[i];
      const p2 = pts[i + 1];
      const p3 = pts[Math.min(pts.length - 1, i + 2)];
      const minY = Math.min(p1[1], p2[1]);
      const maxY = Math.max(p1[1], p2[1]);
      const cp1x = +(p1[0] + (p2[0] - p0[0]) / 6).toFixed(1);
      const cp1y = +Math.max(minY, Math.min(maxY, p1[1] + (p2[1] - p0[1]) / 6)).toFixed(1);
      const cp2x = +(p2[0] - (p3[0] - p1[0]) / 6).toFixed(1);
      const cp2y = +Math.max(minY, Math.min(maxY, p2[1] - (p3[1] - p1[1]) / 6)).toFixed(1);
      d += ` C ${cp1x} ${cp1y}, ${cp2x} ${cp2y}, ${p2[0]} ${p2[1]}`;
    }
    return d;
  }

  /* 将不足 24 点的遥测序列左侧补齐为固定 24 点，保证 SVG 贝塞尔段数恒定、CSS transition: d 全程丝滑 */
  function padSeriesFixed(values, targetLen = 24) {
    if (!Array.isArray(values) || !values.length) return [];
    if (values.length >= targetLen) return values.slice(-targetLen);
    const pad = Array(targetLen - values.length).fill(values[0]);
    return pad.concat(values);
  }

  function dualAreaSvg(seriesList, w = 520, h = 142, yMax = 100, opts = {}) {
    const valid = seriesList.filter(s => Array.isArray(s.values) && s.values.length > 0);
    if (!valid.length) return '<div class="muted" style="padding:36px 0;text-align:center;font-size:12px">暂无遥测采样</div>';
    const plotTop = 24, plotBot = h - 8, plotH = plotBot - plotTop;
    const grid = [0.25, 0.5, 0.75, 1].map(f => {
      const y = (plotBot - f * plotH).toFixed(1);
      return `<line x1="0" y1="${y}" x2="${w}" y2="${y}" stroke="rgba(255,255,255,${f === 1 ? '0.075' : '0.055'})" stroke-dasharray="${f === 0.5 ? '4 4' : (f === 1 ? '2 4' : '2 5')}"/>`;
    }).join('') + `<line x1="0" y1="${plotBot}" x2="${w}" y2="${plotBot}" stroke="rgba(255,255,255,0.09)"/>`;
    let defs = '<defs>', paths = '';
    const gidBase = opts.idPrefix || 'dg';
    valid.forEach((s, i) => {
      const gid = `${gidBase}_${i}`;
      defs += `<linearGradient id="${gid}" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="${s.color}" stop-opacity="0.18"/><stop offset="75%" stop-color="${s.color}" stop-opacity="0.03"/><stop offset="100%" stop-color="${s.color}" stop-opacity="0"/></linearGradient>`;
      const maxV = Math.max(1, Number(s.max || yMax));
      const fixedVals = padSeriesFixed(s.values, 24);
      const pts = fixedVals.map((v, idx) => [
        +(idx * w / Math.max(1, fixedVals.length - 1)).toFixed(1),
        +(plotBot - (Math.min(maxV, Math.max(0, Number(v) || 0)) / maxV) * plotH).toFixed(1)
      ]);
      const line = smoothBezierPath(pts);
      const last = pts.at(-1);
      paths += `<path d="${line} L ${last[0]} ${plotBot} L ${pts[0][0]} ${plotBot} Z" fill="url(#${gid})"/>`;
      paths += `<path d="${line}" fill="none" stroke="${s.color}" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" vector-effect="non-scaling-stroke"/>`;
      paths += `<circle cx="${last[0]}" cy="${last[1]}" r="5.5" fill="${s.color}" fill-opacity="0.18"/>`;
      paths += `<circle cx="${last[0]}" cy="${last[1]}" r="2.6" fill="${s.color}"/>`;
    });
    const scaleTag = opts.scaleLabel ? `<span class="svg-scale-tag">${esc(opts.scaleLabel)}</span>` : '';
    const scrub = `<line class="scrub-line" x1="0" y1="${plotTop}" x2="0" y2="${plotBot}"/>`;
    return `<svg viewBox="0 0 ${w} ${h}" preserveAspectRatio="none">${defs}</defs>${grid}${paths}${scrub}</svg>${scaleTag}`;
  }

  /* ========================================================================
     4. REAL-TIME SSE ROUTING TOPOLOGY (IDLE ALL-HIDDEN / LIVE FIXED-SLOT EXPAND)
     ======================================================================== */
  const MAX_RT_COL_ITEMS = 8;
  const MAX_RT_CACHE_ROWS = 4;
  const RT_SLOT_PITCH = 50;
  const RT_SLOT_ORDER = [3, 4, 2, 5, 1, 6, 0, 7];
  const RT_FEED_PITCH = 38;
  const LIVE_ROUTE_TTL_MS = 20 * 1000;
  const RT_ENTITY_IDLE_MS = 2400;
  const RT_ENTITY_STALE_SAFETY_MS = 120 * 1000;
  let rtIdleTimer = null;
  const clearRtEntityTimers = () => {
    if (rtEngine.accIdleTimers) {
      rtEngine.accIdleTimers.forEach(t => clearTimeout(t));
      rtEngine.accIdleTimers.clear();
    }
    if (rtEngine.modelIdleTimers) {
      rtEngine.modelIdleTimers.forEach(t => clearTimeout(t));
      rtEngine.modelIdleTimers.clear();
    }
    if (rtEngine.accInFlight) rtEngine.accInFlight.clear();
    if (rtEngine.modelInFlight) rtEngine.modelInFlight.clear();
    if (rtEngine.accSlots) rtEngine.accSlots.clear();
    if (rtEngine.modelSlots) rtEngine.modelSlots.clear();
    if (rtEngine.accLastUsed) rtEngine.accLastUsed.clear();
    if (rtEngine.modelLastUsed) rtEngine.modelLastUsed.clear();
  };
  // 严格实时显示：上方拓扑仅保留近 20 秒内真实调用（不再因 activeStreams > 0 拉出几小时前的历史账号）
  const filterFreshLiveRoutingEvents = (events) => {
    if (!Array.isArray(events)) return [];
    const nowMs = Date.now();
    return events.filter(ev => {
      if (!ev || ev.live !== true) return false;
      const ts = ev.time ? Date.parse(ev.time) : NaN;
      return Number.isFinite(ts) && (nowMs - ts) <= LIVE_ROUTE_TTL_MS;
    }).slice(0, MAX_RT_COL_ITEMS);
  };
  const syncRoutingCache = (events) => {
    if (!Array.isArray(events)) return;
    const rows = events.slice(0, MAX_RT_CACHE_ROWS).map(formatRoutingRow);
    const sig = rows.map(r => `${r.key}:${r.time}:${r.model}:${r.account}:${r.status}:${r.ttft}`).join('|');
    if (sig === state.rtCacheSig) return;
    state.rtCacheSig = sig;
    state.rtCache = rows;
    const feed = $('rt-feed');
    if (feed && !feed.dataset.animating) {
      feed.innerHTML = renderStreamRows();
    }
  };
  const clearRoutingStageIfIdle = () => {
    const stage = $('rt-stage');
    const gwEl = $('rt-gw');
    const mEls = [...document.querySelectorAll('#rt-models-list .rt-node:not([data-eroding="1"])')];
    const aEls = [...document.querySelectorAll('#rt-accounts-list .rt-node:not([data-eroding="1"])')];
    const hasGw = !!(gwEl && gwEl.dataset.eroding !== '1');
    const hasVisibleDom = !!(stage && !stage.classList.contains('is-idle') && (hasGw || mEls.length || aEls.length));

    clearTimeout(rtIdleTimer);
    clearRtEntityTimers();
    state.rtFeed = [];
    state.rtFeedSig = '';
    state.rtModelIds = [];
    state.rtAccUids = [];
    state.rtModelMeta.clear();
    state.rtAccMeta.clear();
    if (rtEngine.rafId) {
      cancelAnimationFrame(rtEngine.rafId);
      rtEngine.rafId = null;
    }
    rtEngine.beams.forEach(b => { b.bloom?.remove(); b.line?.remove(); b.head?.remove(); });
    rtEngine.beams = [];

    if (!hasVisibleDom || reducedMotion() || typeof disintegrateElement !== 'function') {
      if ($('rt-models-list')) $('rt-models-list').innerHTML = '';
      if ($('rt-accounts-list')) $('rt-accounts-list').innerHTML = '';
      if (stage) stage.classList.add('is-idle');
      state.rtDissolving = false;
      return;
    }
    if (state.rtDissolving) return;
    state.rtDissolving = true;
    const targets = [];
    // 空闲时将网关方块、模型列与账号列全部粒子消散隐藏，外框保持每列 8 项固定高度不压缩；下方缓存框保留
    if (hasGw) targets.push({ el: gwEl, mode: 'row', accent: '#6b9bd2', remove: false });
    mEls.forEach(el => targets.push({ el, mode: 'row', accent: '#6b9bd2', remove: true }));
    aEls.forEach(el => targets.push({ el, mode: 'row', accent: '#3fb97a', remove: true }));

    let pending = targets.length;
    const finishOne = (el, shouldRemove) => {
      el.classList.remove('tg-eroding');
      if (shouldRemove) el.remove();
      else { delete el.dataset.eroding; el.style.opacity = ''; el.style.maskImage = ''; el.style.webkitMaskImage = ''; }
      pending -= 1;
      if (pending <= 0) {
        if (!hasLiveRouting()) {
          state.rtDissolving = false;
          if ($('rt-models-list')) $('rt-models-list').innerHTML = '';
          if ($('rt-accounts-list')) $('rt-accounts-list').innerHTML = '';
          if ($('rt-stage')) $('rt-stage').classList.add('is-idle');
        }
      }
    };
    const stripIdsForErode = (root) => {
      if (!root) return;
      if (root.id) root.removeAttribute('id');
      root.querySelectorAll?.('[id]').forEach(node => node.removeAttribute('id'));
    };
    targets.forEach(({ el, mode, accent, remove }) => {
      el.dataset.eroding = '1';
      if (remove) stripIdsForErode(el);
      disintegrateElement(el, {
        mode,
        direction: 'down-right',
        accent,
        erodeDur: 340,
        particleLife: 480,
        onEroded: () => finishOne(el, remove)
      });
    });
  };
  const rtEngine = {
    rafId: null,
    es: null,
    beams: [],
    beamResizeDirty: false,
    resizeObs: null,
    flashTimers: new Map(),
    accInFlight: new Map(),
    modelInFlight: new Map(),
    accIdleTimers: new Map(),
    modelIdleTimers: new Map(),
    accSlots: new Map(),
    modelSlots: new Map(),
    accLastUsed: new Map(),
    modelLastUsed: new Map(),
    active: new Map(),
    sequence: -1,
    epoch: null
  };
  function updateRtHiddenCounter() {
    const el = $('rt-hidden');
    if (!el) return;
    const activeVals = [...rtEngine.active.values()];
    const activeModels = new Set(activeVals.map(ev => ev.model).filter(Boolean));
    const activeAccounts = new Set(activeVals.map(ev => ev.uid || ev.account).filter(Boolean));
    const pending = Math.max(0, state.rtActiveCount - rtEngine.active.size);
    const parts = [];
    if (pending > 0) parts.push(`等待派发 ${pending}`);
    if (activeModels.size > MAX_RT_COL_ITEMS) parts.push(`另有 ${activeModels.size - MAX_RT_COL_ITEMS} 个模型`);
    if (activeAccounts.size > MAX_RT_COL_ITEMS) parts.push(`另有 ${activeAccounts.size - MAX_RT_COL_ITEMS} 个账号`);
    el.textContent = parts.join(' · ');
  }
  function applyRoutingSnapshot(snap, allowStageAnim = true) {
    if (!snap) return;
    const epoch = snap.epoch || null;
    if (epoch && rtEngine.epoch && epoch !== rtEngine.epoch) {
      rtEngine.sequence = -1;
      rtEngine.active.clear();
      clearRtEntityTimers();
    }
    const hasSeq = snap.sequence != null;
    const seq = hasSeq ? Number(snap.sequence) : rtEngine.sequence;
    if (hasSeq && rtEngine.epoch === epoch && seq < rtEngine.sequence) return;
    if (epoch) rtEngine.epoch = epoch;
    if (hasSeq) rtEngine.sequence = seq;
    state.rtActiveCount = Math.max(0, Number(snap.active_streams || 0));
    state.rtQps = Number(snap.qps || 0);
    if ($('rt-active-num')) $('rt-active-num').textContent = state.rtActiveCount;
    if ($('rt-qps-num')) $('rt-qps-num').textContent = state.rtQps;
    if (Array.isArray(snap.active_routes)) {
      rtEngine.active = new Map(
        snap.active_routes.filter(e => e && e.request_id).map(e => [e.request_id, e])
      );
    }
    if (Array.isArray(snap.cached_recent)) {
      syncRoutingCache(snap.cached_recent);
    }
    const activeList = [...rtEngine.active.values()];
    const recentLive = Array.isArray(snap.recent)
      ? filterFreshLiveRoutingEvents(snap.recent, state.rtActiveCount)
      : [];
    const mergedLive = [...activeList, ...recentLive.filter(e => !e.request_id || !rtEngine.active.has(e.request_id))];
    if (!mergedLive.length && state.rtActiveCount === 0) {
      clearRoutingStageIfIdle();
    } else if (activeList.length || state.rtActiveCount === 0 || state.rtFeed.length === 0) {
      state.rtFeed = mergedLive.slice(0, MAX_RT_COL_ITEMS).map(formatRoutingRow);
      syncRoutingEntitiesFromEvents(mergedLive, allowStageAnim && state.page === 'overview' && state.ovTab === 'core');
      syncRoutingIdleState();
    } else {
      syncRoutingIdleState();
    }
    updateRtHiddenCounter();
  }
  const routingAccounts = () => state.accounts.filter(a => a.s !== 4);
  const hasLiveRouting = () => state.rtActiveCount > 0 || state.rtFeed.length > 0 || state.rtAccUids.length > 0 || state.rtModelIds.length > 0;

  function dissolveRoutingEntity(kind, key, accentColor) {
    const inFlightMap = kind === 'acc' ? rtEngine.accInFlight : rtEngine.modelInFlight;
    const timerMap = kind === 'acc' ? rtEngine.accIdleTimers : rtEngine.modelIdleTimers;
    const slotMap = kind === 'acc' ? rtEngine.accSlots : rtEngine.modelSlots;
    const usedMap = kind === 'acc' ? rtEngine.accLastUsed : rtEngine.modelLastUsed;
    timerMap.delete(key);
    if ((inFlightMap.get(key) || 0) > 0) return;

    const listEl = $(kind === 'acc' ? 'rt-accounts-list' : 'rt-models-list');
    const keyAttr = kind === 'acc' ? 'data-rt-acc-key' : 'data-rt-model-key';
    if (kind === 'acc') {
      state.rtAccUids = state.rtAccUids.filter(k => k !== key);
      state.rtAccMeta.delete(key);
    } else {
      state.rtModelIds = state.rtModelIds.filter(k => k !== key);
      state.rtModelMeta.delete(key);
    }
    slotMap.delete(key);
    usedMap.delete(key);

    const maybeFinishStage = () => {
      syncSvgViewBox();
      const remAcc = document.querySelectorAll('#rt-accounts-list .rt-node:not([data-eroding="1"])').length;
      const remMod = document.querySelectorAll('#rt-models-list .rt-node:not([data-eroding="1"])').length;
      if (remAcc === 0 && remMod === 0 && state.rtActiveCount === 0) {
        clearRoutingStageIfIdle();
      }
    };

    const el = listEl?.querySelector(`[${keyAttr}="${CSS.escape(String(key))}"]:not([data-eroding="1"])`);
    if (!el) {
      maybeFinishStage();
      return;
    }
    el.dataset.eroding = '1';
    if (el.id) el.removeAttribute('id');
    el.querySelectorAll?.('[id]').forEach(node => node.removeAttribute('id'));
    if (reducedMotion() || typeof disintegrateElement !== 'function') {
      el.remove();
      maybeFinishStage();
      return;
    }
    disintegrateElement(el, {
      mode: 'row',
      direction: 'down-right',
      accent: accentColor || (kind === 'acc' ? '#3fb97a' : '#6b9bd2'),
      erodeDur: 320,
      particleLife: 460,
      onEroded: () => {
        el.remove();
        maybeFinishStage();
      }
    });
  }

  function scheduleRoutingEntityDissolve(kind, key, accentColor, delayMs = RT_ENTITY_IDLE_MS) {
    const timerMap = kind === 'acc' ? rtEngine.accIdleTimers : rtEngine.modelIdleTimers;
    const prev = timerMap.get(key);
    if (prev) clearTimeout(prev);
    timerMap.set(key, setTimeout(() => dissolveRoutingEntity(kind, key, accentColor), delayMs));
  }

  function resolveRoutingModel(rawModel, ev = null) {
    const raw = String(rawModel || ev?.model || 'unknown').trim();
    const stripped = raw.replace(/^(cn|global|intl):/i, '');
    const hit = MODELS.find(m => m.id === raw || m.name === raw || m.id === stripped || m.name === stripped);
    if (hit) return hit;
    return { id: stripped || raw || 'unknown', name: stripped || raw || '未知模型', color: '#6b9bd2', tier: 'Auto', ttft: Number(ev?.ttft_ms || 0) };
  }

  function resolveRoutingAccount(ev) {
    const pool = routingAccounts();
    const byUid = ev?.uid ? (pool.find(a => a.uid === ev.uid) || state.accounts.find(a => a.uid === ev.uid)) : null;
    if (byUid) return byUid;
    return {
      i: -1,
      uid: ev?.uid || ev?.account || 'ext',
      name: ev?.account || ev?.uid || '上游账号',
      s: Number(ev?.status || 200) >= 400 ? 1 : 0,
      ping: ev?.ttft_ms ?? null
    };
  }

  // 仅从近 20 秒内真实活跃（live=true）的实时路由事件提取模型与账号（去重、最新在前、上限 8 项，无调用时清空）
  function syncRoutingEntitiesFromEvents(events, animate = false) {
    if (!Array.isArray(events)) return;
    const liveEvs = filterFreshLiveRoutingEvents(events, state.rtActiveCount);
    if (!liveEvs.length) {
      if (state.rtActiveCount === 0) clearRoutingStageIfIdle();
      return;
    }
    const modelsList = $('rt-models-list');
    const accsList = $('rt-accounts-list');
    const nextModelIds = [];
    const nextAccUids = [];
    liveEvs.forEach(ev => {
      const m = resolveRoutingModel(ev.model, ev);
      state.rtModelMeta.set(m.id, m);
      if (!nextModelIds.includes(m.id) && nextModelIds.length < MAX_RT_COL_ITEMS) nextModelIds.push(m.id);
      const a = resolveRoutingAccount(ev);
      const aKey = a.uid || a.name;
      state.rtAccMeta.set(aKey, a);
      if (!nextAccUids.includes(aKey) && nextAccUids.length < MAX_RT_COL_ITEMS) nextAccUids.push(aKey);
    });
    if (!animate) {
      state.rtModelIds = nextModelIds;
      state.rtAccUids = nextAccUids;
      nextModelIds.forEach(id => ensureRoutingSlot('model', id));
      nextAccUids.forEach(uid => ensureRoutingSlot('acc', uid));
      return;
    }
    const addedModels = nextModelIds.filter(id => !state.rtModelIds.includes(id));
    const addedAccs = nextAccUids.filter(uid => !state.rtAccUids.includes(uid));
    state.rtModelIds = [...state.rtModelIds, ...addedModels].slice(0, MAX_RT_COL_ITEMS);
    state.rtAccUids = [...state.rtAccUids, ...addedAccs].slice(0, MAX_RT_COL_ITEMS);
    addedModels.forEach(id => {
      const m = state.rtModelMeta.get(id) || resolveRoutingModel(id);
      if (modelsList) upsertRoutingSlotItem('model', modelsList, 'data-rt-model-key', m.id, makeRtModelNodeHtml(m), m.color || '#6b9bd2', m);
    });
    addedAccs.forEach(uid => {
      const a = state.rtAccMeta.get(uid) || state.accounts.find(x => x.uid === uid);
      if (a && accsList) upsertRoutingSlotItem('acc', accsList, 'data-rt-acc-key', a.uid || a.name, makeRtAccNodeHtml(a), a.s === 1 ? '#d65a62' : '#3fb97a', a);
    });
  }

  // Reversible codepoint encoding keeps dots, underscores, Unicode and realm prefixes distinct.
  const rtKeySafe = s => Array.from(String(s || ''), c => c.codePointAt(0).toString(16)).join('-');

  function ensureRoutingSlot(kind, key) {
    const slotMap = kind === 'acc' ? rtEngine.accSlots : rtEngine.modelSlots;
    const usedMap = kind === 'acc' ? rtEngine.accLastUsed : rtEngine.modelLastUsed;
    usedMap.set(key, performance.now());
    if (slotMap.has(key)) return slotMap.get(key);
    const taken = new Set(slotMap.values());
    for (const s of RT_SLOT_ORDER) {
      if (!taken.has(s)) {
        slotMap.set(key, s);
        return s;
      }
    }
    return null;
  }

  function evictVictimKey(kind) {
    const slotMap = kind === 'acc' ? rtEngine.accSlots : rtEngine.modelSlots;
    const usedMap = kind === 'acc' ? rtEngine.accLastUsed : rtEngine.modelLastUsed;
    const inFlightMap = kind === 'acc' ? rtEngine.accInFlight : rtEngine.modelInFlight;
    let victim = null;
    let victimScore = Infinity;
    for (const key of slotMap.keys()) {
      const busy = (inFlightMap.get(key) || 0) > 0 ? 1 : 0;
      const last = usedMap.get(key) || 0;
      const score = busy * 1e15 + last;
      if (score < victimScore) {
        victimScore = score;
        victim = key;
      }
    }
    return victim;
  }

  function makeRtModelNodeHtml(m, slotIdx = null) {
    const mk = rtKeySafe(m.id);
    const topStyle = slotIdx != null ? ` style="top:${slotIdx * RT_SLOT_PITCH}px"` : '';
    return `
      <div class="rt-node clickable" id="rt-m-${mk}" data-rt-model-key="${esc(m.id)}" data-model="${esc(m.id)}" data-rt-slot="${slotIdx ?? ''}"${topStyle} tabindex="0">
        <span class="port port-l" id="port-m-in-${mk}"></span>
        <div class="rt-model-top">
          <div class="rt-model-name"><i class="rt-model-dot" style="background:${safeColor(m.color)}"></i><b>${esc(m.name || m.id)}</b></div>
          <span class="tier-tag">${esc(m.ttft ? m.ttft + 'ms' : (m.tier || 'Auto'))}</span>
        </div>
        <span class="port port-r" id="port-m-out-${mk}"></span>
      </div>
    `;
  }

  function makeRtAccNodeHtml(a, slotIdx = null) {
    const ak = rtKeySafe(a.uid || a.name);
    const hasIdx = a.i != null && a.i >= 0;
    const topStyle = slotIdx != null ? ` style="top:${slotIdx * RT_SLOT_PITCH}px"` : '';
    const pm = accountPillMeta(a);
    return `
      <div class="rt-node rt-acc${hasIdx ? ' clickable' : ''}" id="rt-a-${ak}" data-rt-acc-key="${esc(a.uid || a.name)}"${hasIdx ? ` data-acc-detail="${a.i}"` : ''} data-rt-slot="${slotIdx ?? ''}"${topStyle} tabindex="0">
        <span class="port port-l" id="port-a-in-${ak}"></span>
        <div class="rt-acc-left">
          <i class="rt-acc-dot ${safeTone(pm.tone)}" title="${esc(pm.text)}"></i>
          <div class="rt-acc-copy"><b>${esc(a.name || a.uid)}</b></div>
        </div>
        <div class="rt-acc-right">
          <span class="rt-acc-ping" style="color:${latencyColor(a.ping ?? null)}">${a.ping == null ? '超时' : a.ping + ' ms'}</span>
        </div>
      </div>
    `;
  }

  function patchRtNodeInPlace(kind, el, meta) {
    if (!el || !meta) return;
    if (kind === 'acc') {
      const dot = el.querySelector('.rt-acc-dot');
      if (dot) {
        const pm = accountPillMeta(meta);
        dot.className = `rt-acc-dot ${safeTone(pm.tone)}`;
        dot.title = pm.text;
      }
      const pingEl = el.querySelector('.rt-acc-ping');
      if (pingEl) {
        pingEl.style.color = latencyColor(meta.ping ?? null);
        pingEl.textContent = meta.ping == null ? '超时' : `${meta.ping} ms`;
      }
      const nameEl = el.querySelector('.rt-acc-copy b');
      if (nameEl && meta.name && nameEl.textContent !== meta.name) nameEl.textContent = meta.name;
    } else {
      const tag = el.querySelector('.tier-tag');
      if (tag) tag.textContent = meta.ttft ? `${meta.ttft}ms` : (meta.tier || 'Auto');
    }
  }

  // 固定 8 槽位池（居中向外分配 [3,4,2,5,1,6,0,7]）：
  // - 已有节点原地更新状态，绝不 prepend 抢占顶部，彻底消除整列抖动与光束追顶；
  // - 新节点落入最近空槽位；满槽时仅原地替换最久空闲槽位，其余节点 0px 位移。
  function upsertRoutingSlotItem(kind, listEl, keyAttr, itemKey, html, accentColor = '#6b9bd2', meta = null) {
    if (!listEl || !itemKey) return;
    const slotMap = kind === 'acc' ? rtEngine.accSlots : rtEngine.modelSlots;
    const usedMap = kind === 'acc' ? rtEngine.accLastUsed : rtEngine.modelLastUsed;
    const timerMap = kind === 'acc' ? rtEngine.accIdleTimers : rtEngine.modelIdleTimers;
    const inFlightMap = kind === 'acc' ? rtEngine.accInFlight : rtEngine.modelInFlight;

    const selector = `[${keyAttr}="${CSS.escape(String(itemKey))}"]:not([data-eroding="1"])`;
    const existing = listEl.querySelector(selector);
    if (existing) {
      usedMap.set(itemKey, performance.now());
      patchRtNodeInPlace(kind, existing, meta);
      return;
    }

    let slotIdx = ensureRoutingSlot(kind, itemKey);
    if (slotIdx === null) {
      const victimKey = evictVictimKey(kind);
      if (victimKey != null) {
        slotIdx = slotMap.get(victimKey) ?? RT_SLOT_ORDER[0];
        slotMap.delete(victimKey);
        usedMap.delete(victimKey);
        inFlightMap.delete(victimKey);
        const vt = timerMap.get(victimKey);
        if (vt) { clearTimeout(vt); timerMap.delete(victimKey); }
        if (kind === 'acc') {
          state.rtAccUids = state.rtAccUids.filter(k => k !== victimKey);
          state.rtAccMeta.delete(victimKey);
        } else {
          state.rtModelIds = state.rtModelIds.filter(k => k !== victimKey);
          state.rtModelMeta.delete(victimKey);
        }
        const victimEl = listEl.querySelector(`[${keyAttr}="${CSS.escape(String(victimKey))}"]:not([data-eroding="1"])`);
        if (victimEl) {
          victimEl.dataset.eroding = '1';
          if (victimEl.id) victimEl.removeAttribute('id');
          victimEl.querySelectorAll?.('[id]').forEach(node => node.removeAttribute('id'));
          if (reducedMotion() || typeof disintegrateElement !== 'function') {
            victimEl.remove();
          } else {
            disintegrateElement(victimEl, {
              mode: 'row',
              direction: 'down-right',
              accent: accentColor,
              erodeDur: 280,
              particleLife: 420,
              onEroded: () => victimEl.remove()
            });
          }
        }
      } else {
        slotIdx = RT_SLOT_ORDER[0];
      }
      slotMap.set(itemKey, slotIdx);
      usedMap.set(itemKey, performance.now());
    }

    // 阻止退场粒子覆盖刚分配到同一槽位的新活跃卡片
    listEl.querySelectorAll(`[data-eroding="1"][data-rt-slot="${slotIdx}"]`).forEach(el => {
      if (typeof cancelDisintegrate === 'function') cancelDisintegrate(el);
      el.remove();
    });
    // 空列首个节点入场：先清残留退场幽灵节点，保证严格落在 slot 3 与网关水平同轴
    if (!listEl.querySelector('.rt-node:not([data-eroding="1"])')) {
      listEl.querySelectorAll('.rt-node[data-eroding="1"]').forEach(el => {
        if (typeof cancelDisintegrate === 'function') cancelDisintegrate(el);
        el.remove();
      });
    }

    const wrap = document.createElement('div');
    wrap.innerHTML = html.trim();
    const newEl = wrap.firstElementChild;
    if (!newEl) return;
    newEl.style.top = `${slotIdx * RT_SLOT_PITCH}px`;
    newEl.dataset.rtSlot = String(slotIdx);

    if (!reducedMotion()) {
      newEl.classList.add('rt-enter');
      listEl.appendChild(newEl);
      requestAnimationFrame(() => {
        if (!newEl.isConnected || newEl.dataset.eroding === '1') return;
        newEl.classList.add('rt-entered');
        newEl.classList.remove('rt-enter');
        setTimeout(() => newEl.classList.remove('rt-entered'), 280);
      });
    } else {
      listEl.appendChild(newEl);
    }
    syncSvgViewBox();
  }

  function syncRoutingIdleState() {
    const idle = !hasLiveRouting();
    if (idle) {
      clearRoutingStageIfIdle();
      return;
    }
    state.rtDissolving = false;
    const stage = $('rt-stage');
    const dock = document.querySelector('#view-overview .route-dock');
    const gwEl = $('rt-gw');
    if (gwEl) cancelDisintegrate(gwEl);
    document.querySelectorAll('#rt-models-list .rt-node[data-eroding="1"], #rt-accounts-list .rt-node[data-eroding="1"]').forEach(el => {
      cancelDisintegrate(el);
      el.remove();
    });
    if (stage) stage.classList.remove('is-idle');
    requestAnimationFrame(syncSvgViewBox);
  }

  function renderRoutingTopology() {
    const stage = $('rt-stage');
    if (!stage) return;
    // 仅展示实际执行过的模型与账号（每列最多 8 项，固定空间防晃动，空闲时整框内容实时消散）
    const rModels = state.rtModelIds
      .map(id => MODELS.find(x => x.id === id) || state.rtModelMeta.get(id))
      .filter(Boolean)
      .slice(0, MAX_RT_COL_ITEMS);
    state.rtModelIds = rModels.map(m => m.id);

    const rAccs = state.rtAccUids
      .map(uid => state.accounts.find(x => x.uid === uid) || state.rtAccMeta.get(uid))
      .filter(Boolean)
      .slice(0, MAX_RT_COL_ITEMS);
    state.rtAccUids = rAccs.map(a => a.uid || a.name);

    const idle = !hasLiveRouting();
    stage.classList.toggle('is-idle', idle);

    stage.innerHTML = `
      <svg class="route-svg-layer" id="rt-svg" preserveAspectRatio="none"></svg>
      <div class="rt-col rt-col-gateway">
        <div class="rt-col-list rt-gw-slot">
          <div class="rt-node" id="rt-gw">
            <div class="rt-gw-head">
              <b>WorkBuddy 网关</b>
            </div>
            <span class="port port-r" id="port-gw-out"></span>
          </div>
        </div>
      </div>

      <div class="rt-col rt-col-models">
        <div class="rt-col-list" id="rt-models-list">${rModels.map(m => makeRtModelNodeHtml(m, ensureRoutingSlot('model', m.id) ?? 3)).join('')}</div>
      </div>

      <div class="rt-col rt-col-accounts">
        <div class="rt-col-list" id="rt-accounts-list">${rAccs.map(a => makeRtAccNodeHtml(a, ensureRoutingSlot('acc', a.uid || a.name) ?? 3)).join('')}</div>
      </div>
    `;

    if (!idle) requestAnimationFrame(syncSvgViewBox);
    if (!rtEngine.resizeObs && typeof ResizeObserver !== 'undefined') {
      rtEngine.resizeObs = new ResizeObserver(() => {
        rtEngine.beamResizeDirty = true;
        if (state.page === 'overview' && state.ovTab === 'core' && hasLiveRouting()) syncSvgViewBox();
      });
    }
    rtEngine.resizeObs?.disconnect();
    rtEngine.resizeObs?.observe(stage);
  }

  function syncSvgViewBox() {
    const svg = $('rt-svg');
    if (!svg) return;
    const sr = svg.getBoundingClientRect();
    if (sr.width && sr.height && (svg._vbW !== sr.width || svg._vbH !== sr.height)) {
      svg._vbW = sr.width;
      svg._vbH = sr.height;
      svg.setAttribute('viewBox', `0 0 ${sr.width} ${sr.height}`);
    }
  }

  function resolveLivePortEl(portId) {
    if (!portId) return null;
    const el = $(portId);
    if (!el || el.closest('[data-eroding="1"]')) return null;
    return el;
  }

  function buildBezierFromRects(sr, ra, rb) {
    if (!sr || !ra || !rb || !sr.width || !sr.height) return null;
    const x1 = ra.left - sr.left + ra.width / 2;
    let y1 = ra.top - sr.top + ra.height / 2;
    const x2 = rb.left - sr.left + rb.width / 2;
    let y2 = rb.top - sr.top + rb.height / 2;
    if (Math.abs(y2 - y1) <= 1.0) {
      const my = (y1 + y2) / 2;
      y1 = my;
      y2 = my;
    }
    const dx = Math.max(28, Math.abs(x2 - x1) * 0.48);
    const dir = x2 >= x1 ? 1 : -1;
    return {
      d: `M ${x1.toFixed(1)} ${y1.toFixed(1)} C ${(x1 + dx * dir).toFixed(1)} ${y1.toFixed(1)}, ${(x2 - dx * dir).toFixed(1)} ${y2.toFixed(1)}, ${x2.toFixed(1)} ${y2.toFixed(1)}`,
      x1, y1, x2, y2
    };
  }

  function getBezierBetween(fromId, toId) {
    const svg = $('rt-svg'), aEl = resolveLivePortEl(fromId), bEl = resolveLivePortEl(toId);
    if (!svg || !aEl || !bEl) return null;
    syncSvgViewBox();
    const geo = buildBezierFromRects(svg.getBoundingClientRect(), aEl.getBoundingClientRect(), bEl.getBoundingClientRect());
    return geo ? geo.d : null;
  }

  function ensureBeamLoop() {
    if (!rtEngine.rafId && rtEngine.beams.length > 0 && state.page === 'overview' && state.ovTab === 'core') {
      rtEngine.rafId = requestAnimationFrame(tickBeams);
    }
  }

  function flashNode(elId, cls, ms = 680) {
    const el = $(elId);
    if (!el) return;
    el.classList.remove('st-call', 'st-ok', 'st-warn', 'st-fail');
    el.classList.add(cls);
    clearTimeout(rtEngine.flashTimers.get(elId));
    rtEngine.flashTimers.set(elId, setTimeout(() => {
      el.classList.remove('st-call', 'st-ok', 'st-warn', 'st-fail');
      rtEngine.flashTimers.delete(elId);
    }, ms));
  }

  function fireBeam(fromPort, toPort, color, duration = 520, dashed = false) {
    const svg = $('rt-svg');
    const aEl = resolveLivePortEl(fromPort), bEl = resolveLivePortEl(toPort);
    if (!svg || !aEl || !bEl) return;
    const sr = svg.getBoundingClientRect();
    const geo = buildBezierFromRects(sr, aEl.getBoundingClientRect(), bEl.getBoundingClientRect());
    if (!geo) return;
    if (svg._vbW !== sr.width || svg._vbH !== sr.height) {
      svg._vbW = sr.width;
      svg._vbH = sr.height;
      svg.setAttribute('viewBox', `0 0 ${sr.width} ${sr.height}`);
    }
    const d = geo.d;
    const ns = 'http://www.w3.org/2000/svg';

    const bloom = document.createElementNS(ns, 'path');
    bloom.setAttribute('d', d);
    bloom.setAttribute('fill', 'none');
    bloom.setAttribute('stroke', color);
    bloom.setAttribute('stroke-width', '2.8');
    bloom.setAttribute('stroke-linecap', 'round');
    bloom.style.opacity = '0.14';
    bloom.style.filter = 'blur(2px)';

    const line = document.createElementNS(ns, 'path');
    line.setAttribute('d', d);
    line.setAttribute('fill', 'none');
    line.setAttribute('stroke', color);
    line.setAttribute('stroke-width', '1.25');
    line.setAttribute('stroke-opacity', '0.9');
    line.setAttribute('stroke-linecap', 'round');
    if (dashed) line.setAttribute('stroke-dasharray', '4 4');

    const head = document.createElementNS(ns, 'circle');
    head.setAttribute('r', '2.3');
    head.setAttribute('fill', '#ffffff');
    head.setAttribute('stroke', color);
    head.setAttribute('stroke-width', '1.1');
    head.style.filter = `drop-shadow(0 0 5px ${color})`;

    svg.appendChild(bloom);
    svg.appendChild(line);
    if (!reducedMotion()) svg.appendChild(head);

    const len = line.getTotalLength();
    if (!dashed) {
      line.style.strokeDasharray = `${len}`;
      line.style.strokeDashoffset = `${len}`;
      bloom.style.strokeDasharray = `${len}`;
      bloom.style.strokeDashoffset = `${len}`;
    }

    rtEngine.beams.push({
      bloom, line, head, len, dashed,
      fromPort, toPort,
      lastCoords: [geo.x1, geo.y1, geo.x2, geo.y2],
      start: performance.now(),
      drawDur: reducedMotion() ? 160 : duration,
      fadeDur: 440
    });
    ensureBeamLoop();
  }

  function tickBeams(now) {
    if (state.page !== 'overview' || state.ovTab !== 'core' || rtEngine.beams.length === 0) {
      rtEngine.rafId = null;
      return;
    }
    const svg = $('rt-svg');
    const resizeDirty = rtEngine.beamResizeDirty;
    rtEngine.beamResizeDirty = false;
    const sr = resizeDirty && svg ? svg.getBoundingClientRect() : null;
    if (svg && sr && sr.width && sr.height && (svg._vbW !== sr.width || svg._vbH !== sr.height)) {
      svg._vbW = sr.width;
      svg._vbH = sr.height;
      svg.setAttribute('viewBox', `0 0 ${sr.width} ${sr.height}`);
    }
    for (let i = rtEngine.beams.length - 1; i >= 0; i--) {
      const b = rtEngine.beams[i];
      let moved = false;
      if (resizeDirty && sr && sr.width && sr.height) {
        const aEl = resolveLivePortEl(b.fromPort);
        const bEl = resolveLivePortEl(b.toPort);
        if (aEl && bEl) {
          const geo = buildBezierFromRects(sr, aEl.getBoundingClientRect(), bEl.getBoundingClientRect());
          if (geo) {
            const lc = b.lastCoords || [NaN, NaN, NaN, NaN];
            if (Math.abs(geo.x1 - lc[0]) > 0.25 || Math.abs(geo.y1 - lc[1]) > 0.25 || Math.abs(geo.x2 - lc[2]) > 0.25 || Math.abs(geo.y2 - lc[3]) > 0.25) {
              b.bloom.setAttribute('d', geo.d);
              b.line.setAttribute('d', geo.d);
              b.len = b.line.getTotalLength();
              b.lastCoords = [geo.x1, geo.y1, geo.x2, geo.y2];
              if (!b.dashed) {
                b.line.style.strokeDasharray = `${b.len}`;
                b.bloom.style.strokeDasharray = `${b.len}`;
              }
              moved = true;
            }
          }
        }
      }
      const elapsed = now - b.start;
      if (elapsed <= b.drawDur) {
        const t = Math.min(1, elapsed / b.drawDur);
        const ease = 1 - Math.pow(1 - t, 3);
        if (!b.dashed) {
          const off = b.len * (1 - ease);
          b.line.style.strokeDashoffset = off.toFixed(1);
          b.bloom.style.strokeDashoffset = off.toFixed(1);
        }
        const pt = b.line.getPointAtLength(ease * b.len);
        b.head.setAttribute('cx', pt.x.toFixed(1));
        b.head.setAttribute('cy', pt.y.toFixed(1));
      } else {
        if (moved && !b.dashed) {
          b.line.style.strokeDashoffset = '0';
          b.bloom.style.strokeDashoffset = '0';
        }
        if (moved && b.head.isConnected) {
          const endPt = b.line.getPointAtLength(b.len);
          b.head.setAttribute('cx', endPt.x.toFixed(1));
          b.head.setAttribute('cy', endPt.y.toFixed(1));
        }
        const ft = Math.min(1, (elapsed - b.drawDur) / b.fadeDur);
        const alpha = Math.pow(1 - ft, 1.35);
        b.line.style.opacity = alpha.toFixed(2);
        b.bloom.style.opacity = (alpha * 0.14).toFixed(2);
        b.head.setAttribute('opacity', Math.max(0, alpha * 0.78).toFixed(2));
        if (ft >= 1) {
          b.bloom.remove(); b.line.remove(); b.head.remove();
          rtEngine.beams.splice(i, 1);
        }
      }
    }
    if (rtEngine.beams.length > 0) {
      rtEngine.rafId = requestAnimationFrame(tickBeams);
    } else {
      rtEngine.rafId = null;
    }
  }

  function makeStreamRowHtml(r, idx = 0) {
    return `
      <div class="stream-row clickable" tabindex="0" role="button" data-route-key="${esc(r.key || '')}" title="${esc(r.account)} · 点击查看路由详情" data-tone="${safeTone(r.tone)}" style="transform:translate3d(0,${idx * RT_FEED_PITCH}px,0)">
        <time>${esc(r.time)}</time>
        <span class="stream-proto">${esc(r.proto)}</span>
        <span style="font-weight:500;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(r.model)}</span>
        <span class="muted" style="font-size:12px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(r.account)}</span>
        <span class="mono hide-md" style="font-size:12px;text-align:right">${esc(r.ttft)}</span>
        <span style="justify-self:end">${pill(r.status, r.tone)}</span>
      </div>
    `;
  }

  function showRouteDetails(el) {
    const key = el?.dataset?.routeKey;
    if (!key) return;
    const row = state.rtCache.find(r => r.key === key);
    if (!row || !row.event) return;
    const ev = row.event;
    const attempts = Array.isArray(ev.attempts) ? ev.attempts : [];
    const txt = v => esc(v ?? '—');
    const ms = v => (v == null || v === '') ? '—' : `${txt(v)} ms`;
    const cliStatus = ev.client_status === 200 && Number(ev.status) >= 400
      ? 'HTTP 200（流内失败）'
      : txt(ev.client_status ?? ev.status);
    openDrawer('路由详情', `
      <div class="d-section" style="overflow-wrap:anywhere">
        <div class="kv-row"><span>模型</span><b>${txt(ev.model)}</b></div>
        <div class="kv-row"><span>请求 ID</span><b class="mono">${txt(ev.request_id || '—')}</b></div>
        <div class="kv-row"><span>结果</span><b>${pill(row.status, row.tone)}</b></div>
        <div class="kv-row"><span>上游 / 对外</span><b>${txt(ev.upstream_status ?? ev.status)} / ${cliStatus}</b></div>
        <div class="kv-row"><span>首字 / 总耗时</span><b class="mono">${ms(ev.ttft_ms || null)} / ${ms(ev.duration_ms)}</b></div>
      </div>
      <div class="d-section">
        <h3 style="margin-bottom:8px">上游尝试（${attempts.length}）</h3>
        ${attempts.length
          ? attempts.map(a => `<div class="d-stat" style="margin-top:8px">
              <b>#${txt(a.attempt_id)} · ${txt(a.account)} · ${txt(a.status)}</b>
              <p class="muted">${txt(a.node)} · 出口排队 ${ms(a.queue_ms)} · 耗时 ${ms(a.duration_ms)}</p>
            </div>`).join('')
          : '<p class="muted">此记录无逐跳尝试明细</p>'}
      </div>
    `);
  }
  document.addEventListener('click', e => {
    const el = e.target.closest?.('[data-route-key]');
    if (el) showRouteDetails(el);
  });
  document.addEventListener('keydown', e => {
    const el = e.target.closest?.('[data-route-key]');
    if (el && (e.key === 'Enter' || e.key === ' ')) {
      e.preventDefault();
      showRouteDetails(el);
    }
  });

  const renderStreamRows = () => state.rtCache.length
    ? state.rtCache.slice(0, MAX_RT_CACHE_ROWS).map((r, i) => makeStreamRowHtml(r, i)).join('')
    : '<div class="stream-empty">暂无最近调用</div>';

  // 固定坐标 translate3d 轮换（0 网格塌缩）+ 仅对被挤出的第 5 行执行轻量 dpr=1 粒子消散（防堆积、后台标签超时兜底回收）
  const activeFeedDust = [];
  function pushRoutingFeedRowAnimated(row) {
    const feed = $('rt-feed');
    if (!feed) return;
    feed.querySelector('.stream-empty')?.remove();
    const animToken = (feed._animToken = (feed._animToken || 0) + 1);
    feed.dataset.animating = '1';
    if (feed._pendingRaf) {
      cancelAnimationFrame(feed._pendingRaf);
      feed._pendingRaf = null;
    }

    const wrap = document.createElement('div');
    wrap.innerHTML = makeStreamRowHtml(row, -1).trim();
    const newEl = wrap.firstElementChild;
    if (!newEl) return;

    if (reducedMotion()) {
      feed.prepend(newEl);
      const rows = [...feed.querySelectorAll('.stream-row:not([data-leaving="1"])')];
      rows.forEach((el, i) => {
        if (i >= MAX_RT_CACHE_ROWS) el.remove();
        else el.style.transform = `translate3d(0,${i * RT_FEED_PITCH}px,0)`;
      });
      delete feed.dataset.animating;
      return;
    }

    newEl.style.opacity = '0';
    newEl.style.transform = `translate3d(0,-${RT_FEED_PITCH}px,0)`;
    feed.prepend(newEl);

    const overflow = [];
    feed._pendingRaf = requestAnimationFrame(() => {
      feed._pendingRaf = null;
      const rows = [...feed.querySelectorAll('.stream-row:not([data-leaving="1"])')];
      rows.forEach((el, i) => {
        if (i >= MAX_RT_CACHE_ROWS) {
          el.dataset.leaving = '1';
          // 锚定在末行可见位置原地粒子消散，避免移出 overflow:hidden 被截断
          el.style.transform = `translate3d(0,${(MAX_RT_CACHE_ROWS - 1) * RT_FEED_PITCH}px,0)`;
          overflow.push(el);
        } else {
          el.style.transform = `translate3d(0,${i * RT_FEED_PITCH}px,0)`;
          el.style.opacity = '1';
        }
      });

      overflow.forEach(el => {
        const isErr = el.classList.contains('is-err') || el.textContent.includes('502') || el.textContent.includes('503') || el.textContent.includes('429') || el.textContent.includes('异常');
        const isWarn = !isErr && (el.classList.contains('is-warn') || el.textContent.includes('→'));
        const accent = isErr ? '#d65a62' : (isWarn ? '#e09145' : '#3fb97a');
        if (typeof disintegrateElement === 'function' && !document.hidden) {
          while (activeFeedDust.length >= 2) {
            const old = activeFeedDust.shift();
            if (old) {
              old._erodeToken = (old._erodeToken || 0) + 1;
              if (old._dustCanvas) { try { old._dustCanvas.remove(); } catch {} old._dustCanvas = null; }
              old.remove();
            }
          }
          activeFeedDust.push(el);
          const done = () => {
            const idx = activeFeedDust.indexOf(el);
            if (idx >= 0) activeFeedDust.splice(idx, 1);
            if (el.isConnected) el.remove();
          };
          disintegrateElement(el, {
            mode: 'row',
            direction: 'down-right',
            accent,
            count: 140,
            dprCap: 1,
            erodeDur: 280,
            particleLife: 420,
            onEroded: done
          });
          setTimeout(done, 820);
        } else {
          el.style.opacity = '0';
          setTimeout(() => { if (el.isConnected) el.remove(); }, 280);
        }
      });
    });

    setTimeout(() => {
      if (feed._animToken === animToken) delete feed.dataset.animating;
    }, 340);
  }

  function renderRoutingEvent(ev) {
    if (!ev) return;
    if (ev.sequence != null && Number(ev.sequence) > 0) {
      const seq = Number(ev.sequence);
      if (seq <= rtEngine.sequence) return;
      rtEngine.sequence = seq;
    }
    state.rtActiveCount = Math.max(0, Number(ev.active || 0));
    state.rtQps = Number(ev.qps || 0);
    if ($('rt-active-num')) $('rt-active-num').textContent = state.rtActiveCount;
    if ($('rt-qps-num')) $('rt-qps-num').textContent = state.rtQps;

    const isRelease = ev.phase === 'release';
    const isDispatch = !isRelease && (ev.phase === 'dispatch' || Number(ev.status || 0) === 0);
    const isAttemptFail = ev.phase === 'attempt_fail';
    if (ev.request_id) {
      if (isDispatch) rtEngine.active.set(ev.request_id, ev);
      else rtEngine.active.delete(ev.request_id);
    }
    updateRtHiddenCounter();
    const targetAcc = resolveRoutingAccount(ev);
    const targetModel = resolveRoutingModel(ev.model, ev);
    const accKey = targetAcc.uid || targetAcc.name;
    const mk = rtKeySafe(targetModel.id);
    const ak = rtKeySafe(accKey);
    const isFail = !isDispatch && !isRelease && Number(ev.status || 200) >= 400;
    const isFailover = !!ev.failover_from;
    const accColor = isDispatch ? (isFailover ? '#e09145' : '#6b9bd2') : (isFail ? '#d65a62' : isFailover ? '#e09145' : '#3fb97a');

    if (isDispatch) {
      const prevAccT = rtEngine.accIdleTimers.get(accKey);
      if (prevAccT) { clearTimeout(prevAccT); rtEngine.accIdleTimers.delete(accKey); }
      const prevModT = rtEngine.modelIdleTimers.get(targetModel.id);
      if (prevModT) { clearTimeout(prevModT); rtEngine.modelIdleTimers.delete(targetModel.id); }
      rtEngine.accInFlight.set(accKey, (rtEngine.accInFlight.get(accKey) || 0) + 1);
      rtEngine.modelInFlight.set(targetModel.id, (rtEngine.modelInFlight.get(targetModel.id) || 0) + 1);
    } else {
      const nextAccCnt = state.rtActiveCount === 0 ? 0 : Math.max(0, (rtEngine.accInFlight.get(accKey) || 1) - 1);
      const nextModCnt = state.rtActiveCount === 0 ? 0 : Math.max(0, (rtEngine.modelInFlight.get(targetModel.id) || 1) - 1);
      if (nextAccCnt === 0) {
        rtEngine.accInFlight.delete(accKey);
        scheduleRoutingEntityDissolve('acc', accKey, accColor, isRelease ? 400 : RT_ENTITY_IDLE_MS);
      } else {
        rtEngine.accInFlight.set(accKey, nextAccCnt);
      }
      if (nextModCnt === 0) {
        rtEngine.modelInFlight.delete(targetModel.id);
        scheduleRoutingEntityDissolve('model', targetModel.id, targetModel.color || '#6b9bd2', isRelease ? 400 : RT_ENTITY_IDLE_MS);
      } else {
        rtEngine.modelInFlight.set(targetModel.id, nextModCnt);
      }
      if (state.rtActiveCount === 0) {
        rtEngine.accInFlight.forEach((_cnt, k) => {
          rtEngine.accInFlight.delete(k);
          scheduleRoutingEntityDissolve('acc', k, '#3fb97a', RT_ENTITY_IDLE_MS);
        });
        rtEngine.modelInFlight.forEach((_cnt, k) => {
          rtEngine.modelInFlight.delete(k);
          scheduleRoutingEntityDissolve('model', k, '#6b9bd2', RT_ENTITY_IDLE_MS);
        });
      }
    }

    if (isRelease) {
      return;
    }

    const wasIdle = !hasLiveRouting() || !!$('rt-stage')?.classList.contains('is-idle');
    const row = formatRoutingRow(ev);
    state.rtFeed.unshift(row);
    if (state.rtFeed.length > MAX_RT_COL_ITEMS) state.rtFeed.length = MAX_RT_COL_ITEMS;
    if (!isDispatch && !isAttemptFail) {
      state.rtCache.unshift(row);
      if (state.rtCache.length > MAX_RT_CACHE_ROWS) state.rtCache.length = MAX_RT_CACHE_ROWS;
      state.rtCacheSig = state.rtCache.map(r => `${r.key}:${r.time}:${r.model}:${r.account}:${r.status}:${r.ttft}`).join('|');
    }
    clearTimeout(rtIdleTimer);
    rtIdleTimer = setTimeout(() => {
      if (state.rtActiveCount === 0) clearRoutingStageIfIdle();
    }, LIVE_ROUTE_TTL_MS + 400);

    if (state.page !== 'overview' || state.ovTab !== 'core') return;
    syncRoutingIdleState();
    // 与 state.rtCache 严格同口径（排除 attempt_fail），防止 2s 轮询覆盖闪烁
    if (!isDispatch && !isAttemptFail) pushRoutingFeedRowAnimated(row);

    state.rtModelMeta.set(targetModel.id, targetModel);
    state.rtAccMeta.set(accKey, targetAcc);
    upsertRoutingSlotItem('model', $('rt-models-list'), 'data-rt-model-key', targetModel.id, makeRtModelNodeHtml(targetModel), targetModel.color || '#6b9bd2', targetModel);
    if (!state.rtModelIds.includes(targetModel.id)) state.rtModelIds.push(targetModel.id);
    upsertRoutingSlotItem('acc', $('rt-accounts-list'), 'data-rt-acc-key', accKey, makeRtAccNodeHtml(targetAcc), accColor, targetAcc);
    if (!state.rtAccUids.includes(accKey)) state.rtAccUids.push(accKey);

    const launchBeams = () => {
      if (state.page !== 'overview' || state.ovTab !== 'core') return;
      if (isDispatch) {
        // 请求发出瞬间：立即触发 网关 → 模型 → 账号 正向光束，不等响应结束
        const fwdColor = isFailover ? '#e09145' : '#6b9bd2';
        flashNode('rt-gw', 'st-call', 760);
        fireBeam('port-gw-out', `port-m-in-${mk}`, '#6b9bd2', 360, false);
        setTimeout(() => {
          if (state.page !== 'overview' || state.ovTab !== 'core') return;
          flashNode(`rt-m-${mk}`, isFailover ? 'st-warn' : 'st-call', 760);
          fireBeam(`port-m-out-${mk}`, `port-a-in-${ak}`, fwdColor, 360, isFailover);
          setTimeout(() => {
            if (state.page !== 'overview' || state.ovTab !== 'core') return;
            flashNode(`rt-a-${ak}`, isFailover ? 'st-warn' : 'st-call', 1200);
          }, 260);
        }, 220);
        return;
      }
      // 响应/失败返回瞬间：直接触发 账号 → 模型 → 网关 回程光束（成功绿 / 失败红）
      const retColor = isFail ? '#d65a62' : '#3fb97a';
      flashNode(`rt-a-${ak}`, isFail ? 'st-fail' : 'st-ok', 760);
      fireBeam(`port-a-in-${ak}`, `port-m-out-${mk}`, retColor, 360, false);
      setTimeout(() => {
        if (state.page !== 'overview' || state.ovTab !== 'core') return;
        flashNode(`rt-m-${mk}`, isFail ? 'st-fail' : 'st-ok', 700);
        fireBeam(`port-m-in-${mk}`, 'port-gw-out', retColor, 360, false);
        flashNode('rt-gw', isFail ? 'st-fail' : 'st-ok', 700);
      }, 220);
    };
    if (wasIdle) requestAnimationFrame(() => requestAnimationFrame(launchBeams));
    else launchBeams();
  }

  function setRoutingPillState(text, paused = false) {
    const lp = $('rt-live-pill');
    if (!lp) return;
    lp.classList.toggle('paused', !!paused);
    const sp = lp.querySelector('span:last-child');
    if (sp && sp.textContent !== text) sp.textContent = text;
  }

  function startRoutingEngine() {
    stopRoutingEngine(false);
    if (rtEngine.reconnectTimer) {
      clearTimeout(rtEngine.reconnectTimer);
      rtEngine.reconnectTimer = null;
    }
    if (document.hidden || state.page !== 'overview' || state.ovTab !== 'core') return;
    ensureBeamLoop();
    if (window.WB_BRIDGE?.isLive && !rtEngine.es) {
      setRoutingPillState('按需建连', false);
      rtEngine.es = window.WB_BRIDGE.connectRoutingEvents({
        onSnapshot: snap => {
          if (!snap) return;
          rtEngine.reconnectAttempts = 0;
          setRoutingPillState('实时已连', false);
          applyRoutingSnapshot(snap, true);
        },
        onRouting: ev => {
          rtEngine.reconnectAttempts = 0;
          setRoutingPillState('实时已连', false);
          renderRoutingEvent(ev);
        },
        onError: () => {
          setRoutingPillState('重连中', true);
          if (rtEngine.es && typeof EventSource !== 'undefined' && rtEngine.es.readyState === EventSource.CLOSED) {
            try { rtEngine.es.close(); } catch {}
            rtEngine.es = null;
            if (!document.hidden && state.page === 'overview' && state.ovTab === 'core' && !rtEngine.reconnectTimer) {
              const step = Math.min(rtEngine.reconnectAttempts || 0, 5);
              rtEngine.reconnectAttempts = step + 1;
              const waitMs = Math.min(30000, 1000 * Math.pow(2, step));
              rtEngine.reconnectTimer = setTimeout(() => {
                rtEngine.reconnectTimer = null;
                startRoutingEngine();
              }, waitMs);
            }
          }
        }
      });
    }
  }

  function stopRoutingEngine(clear = true) {
    if (rtEngine.reconnectTimer) {
      clearTimeout(rtEngine.reconnectTimer);
      rtEngine.reconnectTimer = null;
    }
    if (rtEngine.es && clear) {
      try { rtEngine.es.close(); } catch {}
      rtEngine.es = null;
    }
    if (clear) {
      clearTimeout(rtIdleTimer);
      clearRtEntityTimers();
      if (rtEngine.rafId) {
        cancelAnimationFrame(rtEngine.rafId);
        rtEngine.rafId = null;
      }
      rtEngine.beams.forEach(b => { b.bloom.remove(); b.line.remove(); b.head.remove(); });
      rtEngine.beams = [];
      rtEngine.flashTimers.forEach(t => clearTimeout(t));
      rtEngine.flashTimers.clear();
    }
  }

  /* ========================================================================
     5. PAGE RENDERERS
     ======================================================================== */
  const fmtTok = n => {
    const v = Math.max(0, Number(n || 0));
    if (v >= 1e12) return (v / 1e12).toFixed(2) + 'T';
    if (v >= 1e9) return (v / 1e9).toFixed(2) + 'G';
    if (v >= 1e6) return (v / 1e6).toFixed(2) + 'M';
    if (v >= 1e3) return (v / 1e3).toFixed(2) + 'K';
    return String(Math.round(v));
  };
  const fmtUptime = startedAt => {
    const sec = Math.max(0, Math.floor((Date.now() - startedAt) / 1000));
    const d = String(Math.floor(sec / 86400)).padStart(2, '0');
    const h = String(Math.floor((sec % 86400) / 3600)).padStart(2, '0');
    const m = String(Math.floor((sec % 3600) / 60)).padStart(2, '0');
    const s = String(sec % 60).padStart(2, '0');
    return `${d}d ${h}:${m}:${s}`;
  };

  function renderOverview() {
    const t = totals();
    const inpTok = state.cache.input_tokens || 0;
    const hitTok = state.cache.cached_tokens || 0;
    const cacheRate = inpTok > 0 ? +((hitTok / inpTok) * 100).toFixed(1) : 0;
    const ringCirc = 2 * Math.PI * 36;
    const ringOff = ringCirc * (1 - Math.min(100, cacheRate) / 100);
    const vol = USAGE_SETS[state.ovVolRange] || USAGE_SETS['24H'];
    const buckets = Array.isArray(vol.buckets) ? vol.buckets : [];
    const maxB = Math.max(1, ...buckets.map(b => b[1] || 0));
    const availPct = state.accounts.length ? Math.round((t.available / state.accounts.length) * 100) : 0;
    const ov24 = getOverview24hStats();
    const reqSpark = ov24.trend.length >= 2
      ? ov24.trend.slice(-24)
      : (Array.isArray(USAGE_SETS['24H']?.trend) && USAGE_SETS['24H'].trend.length >= 2
        ? USAGE_SETS['24H'].trend.slice(-24)
        : [ov24.req || 0]);
    const rateSpark = ov24.rate_trend.length >= 2
      ? ov24.rate_trend.slice(-24)
      : (Array.isArray(USAGE_SETS['24H']?.rate_trend) && USAGE_SETS['24H'].rate_trend.length >= 2
        ? USAGE_SETS['24H'].rate_trend.slice(-24)
        : [ov24.rate || 0]);
    const rateColor = ov24.rate >= 95 ? '#3fb97a' : ov24.rate >= 80 ? '#d99b38' : '#d65a62';
    const ovSrcConfirmed = state.accounts.filter(a => a.credit !== null && a.credit !== undefined && !isAccEstimated(a)).length;
    const ovSrcPending = Math.max(0, state.accounts.length - ovSrcConfirmed);
    const totCreditPrefix = anyAccEstimated() ? '≈' : '';

    $('view-overview').innerHTML = `
      <div class="page-head">
        <h1>运行概览</h1>
        <div class="head-actions">
          <button class="btn btn-refresh" data-action="refresh-ov">${icon('reset', 14)}<span>刷新</span></button>
        </div>
      </div>

      <div class="kpi-grid">
        <article class="panel spotlight kpi-card stagger" style="--i:0">
          <div class="kpi-top"><span class="kpi-label">可用账号</span><span class="trend-chip up" id="ov-avail-pct">${availPct}% 在线</span></div>
          <div class="kpi-val"><span id="ov-avail-num" data-count-to="${t.available}">${t.available}</span><small id="ov-avail-tot">/ ${state.accounts.length}</small></div>
        </article>
        <article class="panel spotlight kpi-card stagger" style="--i:1">
          <div class="kpi-top"><span class="kpi-label">处理请求 24h</span><span id="ov-req-spark" data-sig="${reqSpark.join(',')}">${sparkSvg(reqSpark, '#6b9bd2')}</span></div>
          <div class="kpi-val"><span id="ov-req-num" data-count-to="${ov24.req}">${fmt(ov24.req)}</span></div>
        </article>
        <article class="panel spotlight kpi-card stagger" style="--i:2">
          <div class="kpi-top"><span class="kpi-label">成功率 24h</span><span id="ov-rate-spark" data-tip="成功 ${fmt(ov24.ok)} / 总计 ${fmt(ov24.req)}" data-sig="${rateSpark.join(',')}:${rateColor}">${sparkRateSvg(rateSpark, rateColor)}</span></div>
          <div class="kpi-val"><span id="ov-rate-num" data-count-to="${ov24.rate.toFixed(1)}" data-count-dec="1">${ov24.rate.toFixed(1)}</span><small>%</small></div>
        </article>
        <article class="panel spotlight kpi-card stagger" style="--i:3">
          <div class="kpi-top"><span class="kpi-label">运行时间</span>${pill('正常', 's0')}</div>
          <div class="kpi-val mono" id="ov-uptime" style="font-size:24px">${fmtUptime(state.startedAt)}</div>
        </article>
      </div>

      <section class="panel route-hero stagger" style="--i:4">
        <div class="route-header">
          <div class="route-title-wrap">
            <h2>实时路由</h2>
            <span class="live-pill" id="rt-live-pill">
              <span class="beacon"></span>
              <span>按需建连</span>
            </span>
            <div class="route-metrics-inline">
              <span>并发 <b id="rt-active-num">${state.rtActiveCount}</b></span>
              <span>速率 <b id="rt-qps-num">${state.rtQps}</b> req/s</span>
              <span class="muted" id="rt-hidden"></span>
            </div>
          </div>
        </div>
        <div class="route-stage-wrap"><div class="route-stage${hasLiveRouting() ? '' : ' is-idle'}" id="rt-stage"></div></div>
        <div class="route-dock">
          <div class="route-dock-head"><span>最近调用</span></div>
          <div class="stream-feed" id="rt-feed">${renderStreamRows()}</div>
        </div>
      </section>

      <div class="ov-row-2">
        <article class="panel spotlight chart-card stagger" style="--i:5">
          <div class="card-head">
            <h3>账号额度</h3>
            <button class="btn btn-sm" data-nav="pie">积分构成 ${icon('chev', 13)}</button>
          </div>
          <div style="display:flex;align-items:baseline;justify-content:space-between;margin-bottom:14px">
            <b class="mono" id="ov-credit-num" style="font-size:28px" data-count-to="${Math.round(t.credit)}" data-count-prefix="${totCreditPrefix}">${fmtTotalCredit(t.credit)}</b>
            <span class="trend-chip up" id="ov-bonus-chip">今日 +${fmt(t.bonus)}</span>
          </div>
          <div class="kv-inline"><span>已确认 / 估算待校准</span><b id="ov-src-pair">${ovSrcConfirmed} / ${ovSrcPending}</b></div>
        </article>
        <article class="panel spotlight chart-card stagger" style="--i:6">
          <div class="card-head"><h3>缓存命中</h3>${pill('24h 复用', 's5')}</div>
          <div class="cache-wrap">
            <div class="cache-ring">
              <svg viewBox="0 0 92 92">
                <circle cx="46" cy="46" r="36" fill="none" stroke="rgba(255,255,255,0.07)" stroke-width="8"/>
                <circle id="ov-cache-arc" cx="46" cy="46" r="36" fill="none" stroke="var(--sky)" stroke-width="8" stroke-linecap="round" stroke-dasharray="${ringCirc.toFixed(1)}" stroke-dashoffset="${ringOff.toFixed(1)}"/>
              </svg>
              <div class="cache-ring-val" id="ov-cache-rate">${cacheRate}%</div>
            </div>
            <div style="flex:1">
              <div class="kv-inline"><span>24h 输入</span><b id="ov-inp-tok">${fmtTok(inpTok)}</b></div>
              <div class="kv-inline"><span>缓存命中</span><b id="ov-hit-tok" style="color:var(--sky)">${fmtTok(hitTok)}</b></div>
              <div class="kv-inline"><span>消耗积分</span><b id="ov-cache-pts" class="green">${fmtOverviewSpentPts()}</b></div>
            </div>
          </div>
        </article>
      </div>

      <div class="ov-row-2" style="margin-top:14px">
        <article class="panel spotlight chart-card stagger" style="--i:7">
          <div class="card-head">
            <h3>系统资源</h3>
            <div class="chart-legend">
              <span><i style="background:var(--accent)"></i>CPU <b id="h-cpu">${state.host.cpu.length ? state.host.cpu.at(-1) + '%' : '—'}</b></span>
              <span><i style="background:var(--sky)"></i>内存 <b id="h-mem">${state.host.mem.length ? fmtMem(state.host.mem.at(-1)) : '—'}</b></span>
            </div>
          </div>
          <div class="svg-box" id="chart-sys"></div>
          <div class="chart-axis"><span>-24样本</span><span>-16</span><span>-8</span><span>现在</span></div>
        </article>
        <article class="panel spotlight chart-card stagger" style="--i:8">
          <div class="card-head">
            <div style="display:flex;align-items:center;gap:8px;min-width:0"><h3>网络速率</h3><span class="mono muted" style="font-size:11px">仅限本项目</span></div>
            <div class="chart-legend">
              <span><i style="background:var(--accent)"></i>上行 <b id="h-up">${state.host.up.length ? fmtRate(state.host.up.at(-1)) : '—'}</b></span>
              <span><i style="background:var(--violet)"></i>下行 <b id="h-down">${state.host.down.length ? fmtRate(state.host.down.at(-1)) : '—'}</b></span>
            </div>
          </div>
          <div class="svg-box" id="chart-net"></div>
          <div class="chart-axis"><span>-24样本</span><span>-16</span><span>-8</span><span>现在</span></div>
        </article>
      </div>

      <section class="panel chart-card stagger" style="--i:9;margin-top:14px">
        <div class="card-head">
          <h3>请求量分布</h3>
          <div class="seg" id="ov-vol-seg">
            <button type="button" class="${state.ovVolRange === '6H' ? 'on' : ''}" data-ov-vol="6H">6 小时</button>
            <button type="button" class="${state.ovVolRange === '24H' ? 'on' : ''}" data-ov-vol="24H">24 小时</button>
          </div>
        </div>
        <table class="data-table">
          <thead><tr><th>时间段</th><th style="width:36%">占比</th><th>总量</th><th>成功</th><th>失败</th></tr></thead>
          <tbody id="ov-vol-tbody" class="vol-tbody">
            ${buckets.length ? buckets.map(([slot, sum, ok, fail]) => `
              <tr>
                <td class="mono muted">${esc(slot)}</td>
                <td><div class="stacked-meter thin"><span class="sm-seg" style="width:${(ok / maxB * 100).toFixed(1)}%;background:var(--accent)"></span>${fail ? `<span class="sm-seg" style="width:${(fail / maxB * 100).toFixed(1)}%;background:var(--err)"></span>` : ''}</div></td>
                <td class="mono"><b>${sum}</b></td>
                <td class="mono green">${ok}</td>
                <td class="mono ${fail ? 'red' : 'muted'}">${fail}</td>
              </tr>
            `).join('') : '<tr><td colspan="5" class="muted" style="text-align:center;padding:18px 0">暂无分布统计</td></tr>'}
          </tbody>
        </table>
      </section>
    `;

    positionSegments($('view-overview'));
    animateCountUps($('view-overview'));
    renderRoutingTopology();
    startRoutingEngine();
    renderHostCharts();
    const cArc = $('ov-cache-arc');
    if (cArc && !reducedMotion()) {
      const targetOff = cArc.getAttribute('stroke-dashoffset');
      cArc.style.transition = 'none';
      cArc.setAttribute('stroke-dashoffset', ringCirc.toFixed(1));
      void cArc.getBoundingClientRect();
      requestAnimationFrame(() => {
        cArc.style.transition = '';
        cArc.setAttribute('stroke-dashoffset', targetOff);
      });
    }
  }

  /* 后台 2 秒轮询平滑更新遥测 SVG 路径与圆点坐标（避免 innerHTML 重绘硬切） */
  function morphHostSvg(hostEl, seriesList, w = 520, h = 142, yMax = 100, scaleLabel = '') {
    const svg = hostEl?.querySelector('svg');
    if (!svg) return false;
    const valid = seriesList.filter(s => Array.isArray(s.values) && s.values.length > 0);
    const areaPaths = svg.querySelectorAll('path:not([fill="none"])');
    const linePaths = svg.querySelectorAll('path[fill="none"]');
    const circles = svg.querySelectorAll('circle');
    if (!valid.length || linePaths.length !== valid.length || areaPaths.length !== valid.length) return false;
    const plotTop = 24, plotBot = h - 8, plotH = plotBot - plotTop;
    valid.forEach((s, i) => {
      const maxV = Math.max(1, Number(s.max || yMax));
      const fixedVals = padSeriesFixed(s.values, 24);
      const pts = fixedVals.map((v, idx) => [
        +(idx * w / Math.max(1, fixedVals.length - 1)).toFixed(1),
        +(plotBot - (Math.min(maxV, Math.max(0, Number(v) || 0)) / maxV) * plotH).toFixed(1)
      ]);
      const line = smoothBezierPath(pts);
      const last = pts.at(-1);
      areaPaths[i].setAttribute('d', `${line} L ${last[0]} ${plotBot} L ${pts[0][0]} ${plotBot} Z`);
      linePaths[i].setAttribute('d', line);
      const cHalo = circles[i * 2], cDot = circles[i * 2 + 1];
      if (cHalo) { cHalo.setAttribute('cx', last[0]); cHalo.setAttribute('cy', last[1]); }
      if (cDot) { cDot.setAttribute('cx', last[0]); cDot.setAttribute('cy', last[1]); }
    });
    const tag = hostEl.querySelector('.svg-scale-tag');
    if (scaleLabel) {
      if (tag) tag.textContent = scaleLabel;
    } else if (tag) {
      tag.remove();
    }
    return true;
  }

  function bindHostDualTooltip(el, kind) {
    if (!el || el._dualBound) return;
    el._dualBound = true;
    el.classList.add('chart-scrub');
    el.addEventListener('pointermove', e => {
      const sA = padSeriesFixed(kind === 'sys' ? state.host.cpu : state.host.up, 24);
      const sB = padSeriesFixed(kind === 'sys' ? state.host.mem : state.host.down, 24);
      if (!sA.length && !sB.length) return;
      const n = Math.max(sA.length, sB.length);
      const r = el.getBoundingClientRect();
      const ratio = Math.min(1, Math.max(0, (e.clientX - r.left) / Math.max(1, r.width)));
      const idx = Math.round(ratio * (n - 1));
      const x = +(idx * 520 / Math.max(1, n - 1)).toFixed(1);
      const scrub = el.querySelector('.scrub-line');
      if (scrub) { scrub.setAttribute('x1', x); scrub.setAttribute('x2', x); }
      el.classList.add('hovering');
      const age = n - 1 - idx;
      const label = age === 0 ? '最新采样' : `${age * 2} 秒前`;
      if (kind === 'sys') {
        showTip(e, `<span class="muted">${label}</span> · CPU <b class="mono green">${sA[idx] ?? 0}%</b> · 内存 <b class="mono sky">${fmtMem(sB[idx] ?? 0)}</b>`);
      } else {
        showTip(e, `<span class="muted">${label}</span> · 上行 <b class="mono green">${fmtRate(sA[idx] ?? 0)}</b> · 下行 <b class="mono">${fmtRate(sB[idx] ?? 0)}</b>`);
      }
    });
    el.addEventListener('pointerleave', () => { el.classList.remove('hovering'); hideTip(); });
  }

  function buildAccountCreditTrend(a, range) {
    const is30 = range === '30D';
    const dc = (a && a.dailyCredits && typeof a.dailyCredits === 'object') ? a.dailyCredits : {};
    const keys = Object.keys(dc).sort();
    let values = [], labels = [];
    if (keys.length >= 2) {
      if (is30) {
        const sliced = keys.slice(-30);
        values = sliced.map(k => Number(dc[k] ?? 0));
        labels = sliced.map((k, idx) => idx === sliced.length - 1 ? '今日' : k.slice(5));
      } else {
        const sliced = keys.slice(-7);
        values = sliced.map(k => Number(dc[k] ?? 0));
        labels = sliced.map((k, idx) => idx === sliced.length - 1 ? '今日' : k.slice(5));
      }
    } else {
      const fallback = is30
        ? (Array.isArray(a?.hist30) && a.hist30.length >= 2 ? a.hist30 : a?.hist7)
        : a?.hist7;
      if (Array.isArray(fallback) && fallback.length >= 2) {
        values = fallback.map(v => Number(v || 0));
        labels = values.map((_, k) => k === values.length - 1 ? '今日' : `D-${values.length - 1 - k}`);
      }
    }
    const hasHist = values.length >= 2;
    const axisLabels = hasHist
      ? (is30
        ? (() => {
            const cnt = Math.min(6, labels.length);
            const idxs = [];
            for (let k = 0; k < cnt; k++) {
              const idx = cnt === 1 ? 0 : Math.round((k * (labels.length - 1)) / (cnt - 1));
              if (!idxs.includes(idx)) idxs.push(idx);
            }
            return idxs.map(i => labels[i]);
          })()
        : [labels[0], labels[Math.floor(labels.length / 2)], labels.at(-1)])
      : [];
    const color = a?.credit === null ? '#7a8396' : (!hasHist || values.at(-1) >= values[0]) ? '#3fb97a' : '#e09145';
    return { values, labels, axisLabels, hasHist, color };
  }

  /* 统一单卡片方块滑移引擎：
     - 无论是「全部 → 需关注」「升序 ↔ 降序」还是零重叠切换（「需关注 ↔ 正常」「订阅 A ↔ 订阅 B」），
       统一采用逐卡片独立 FLIP / 短距横向滑入（translate3d + 微错峰，绝无整页轮播与透明度闪烁）。 */
  function flipReorderGrid(hostEl, itemSelector, keyAttr, nextHtml, silent = false, slideDir = 0) {
    if (!hostEl) return;
    const token = (hostEl._flipToken = (hostEl._flipToken || 0) + 1);
    const dir = slideDir < 0 ? -1 : 1;
    const vpTop = -140;
    const vpBot = (window.innerHeight || 900) + 140;
    const oldEls = [...hostEl.querySelectorAll(`:scope > ${itemSelector}`)];
    const firstRects = new Map();
    oldEls.forEach(el => {
      const k = el.getAttribute(keyAttr);
      if (k != null) firstRects.set(k, el.getBoundingClientRect());
      if (el._flipAnim) { try { el._flipAnim.cancel(); } catch {} el._flipAnim = null; }
      el.style.transition = '';
      el.style.transform = '';
    });

    const tpl = document.createElement('div');
    tpl.innerHTML = nextHtml;
    const nextNodes = [...tpl.children];
    const hasKeyedNext = nextNodes.some(el => el.getAttribute(keyAttr) != null);
    if (!hasKeyedNext || silent || reducedMotion()) {
      hostEl.innerHTML = nextHtml;
      return;
    }
    const parentView = hostEl.closest('.view');
    if (parentView) parentView.classList.remove('entering');

    const oldMap = new Map(oldEls.map(el => [el.getAttribute(keyAttr), el]));
    const nextSet = new Set();
    const enteringSet = new Set();
    nextNodes.forEach(nEl => {
      nEl.classList.remove('stagger', 'morph-item');
      const k = nEl.getAttribute(keyAttr);
      if (k == null) { hostEl.appendChild(nEl); return; }
      nextSet.add(k);
      const prev = oldMap.get(k);
      if (prev) {
        prev.classList.remove('stagger', 'morph-item');
        if (prev.className !== nEl.className) prev.className = nEl.className;
        if (prev.innerHTML !== nEl.innerHTML) prev.innerHTML = nEl.innerHTML;
        hostEl.appendChild(prev);
      } else {
        enteringSet.add(k);
        hostEl.appendChild(nEl);
      }
    });
    oldEls.forEach(el => {
      const k = el.getAttribute(keyAttr);
      if (!nextSet.has(k)) {
        if (el._flipAnim) { try { el._flipAnim.cancel(); } catch {} el._flipAnim = null; }
        el.remove();
      }
    });
    [...hostEl.children].forEach(ch => {
      if (ch.getAttribute(keyAttr) == null && !nextNodes.includes(ch)) ch.remove();
    });

    const liveEls = [...hostEl.querySelectorAll(`:scope > ${itemSelector}`)];
    const DUR = 320;
    const EASE = 'cubic-bezier(0.22, 1, 0.36, 1)';
    const moves = [];
    let enterRank = 0;
    for (let i = 0; i < liveEls.length && moves.length < 24; i++) {
      const el = liveEls[i];
      if (typeof el.animate !== 'function') continue;
      const k = el.getAttribute(keyAttr);
      const l = el.getBoundingClientRect();
      if (l.width === 0 || l.height === 0) continue;
      if (l.bottom < vpTop || l.top > vpBot) continue;
      if (enteringSet.has(k)) {
        const enterX = dir * Math.min(240, Math.max(120, Math.round(l.width * 0.68)));
        const delay = Math.min(enterRank, 11) * 18;
        enterRank += 1;
        moves.push({ el, dx: enterX, dy: 0, delay });
        continue;
      }
      const f = firstRects.get(k);
      if (!f) continue;
      const dx = f.left - l.left;
      const dy = f.top - l.top;
      if (Math.abs(dx) > 0.5 || Math.abs(dy) > 0.5) {
        moves.push({ el, dx, dy, delay: 0 });
      }
    }
    if (!moves.length) return;
    moves.forEach(m => {
      m.el.style.transform = `translate3d(${m.dx.toFixed(1)}px, ${m.dy.toFixed(1)}px, 0)`;
    });
    void hostEl.offsetHeight;
    requestAnimationFrame(() => {
      if (hostEl._flipToken !== token) return;
      moves.forEach(({ el, dx, dy, delay }) => {
        const anim = el.animate(
          [
            { transform: `translate3d(${dx.toFixed(1)}px, ${dy.toFixed(1)}px, 0)` },
            { transform: 'translate3d(0, 0, 0)' }
          ],
          { duration: DUR, delay, easing: EASE, fill: delay > 0 ? 'backwards' : 'none' }
        );
        el._flipAnim = anim;
        el.style.transform = '';
        anim.onfinish = () => { if (el._flipAnim === anim) el._flipAnim = null; };
        anim.oncancel = () => { if (el._flipAnim === anim) el._flipAnim = null; };
      });
    });
  }

  function flipReorderTableRows(tbodyEl, keyAttr, nextHtml) {
    if (!tbodyEl) return;
    const oldRows = [...tbodyEl.querySelectorAll(`tr[${keyAttr}]`)];
    if (!oldRows.length || reducedMotion()) {
      tbodyEl.innerHTML = nextHtml;
      return;
    }
    const firstTops = new Map();
    oldRows.forEach(r => {
      firstTops.set(r.getAttribute(keyAttr), r.getBoundingClientRect().top);
      if (r._flipAnim) { try { r._flipAnim.cancel(); } catch {} r._flipAnim = null; }
      r.style.transition = '';
      r.style.transform = '';
    });
    const tmp = document.createElement('tbody');
    tmp.innerHTML = nextHtml;
    const nextRows = [...tmp.children];
    if (!nextRows.some(r => r.getAttribute(keyAttr) != null)) {
      tbodyEl.innerHTML = nextHtml;
      return;
    }
    const oldMap = new Map(oldRows.map(r => [r.getAttribute(keyAttr), r]));
    const seen = new Set();
    const entering = new Set();
    nextRows.forEach(nr => {
      const k = nr.getAttribute(keyAttr);
      if (k == null) { tbodyEl.appendChild(nr); return; }
      seen.add(k);
      const prev = oldMap.get(k);
      if (prev) {
        if (prev.innerHTML !== nr.innerHTML) prev.innerHTML = nr.innerHTML;
        tbodyEl.appendChild(prev);
      } else {
        entering.add(k);
        tbodyEl.appendChild(nr);
      }
    });
    oldRows.forEach(r => {
      if (!seen.has(r.getAttribute(keyAttr))) {
        if (r._flipAnim) { try { r._flipAnim.cancel(); } catch {} r._flipAnim = null; }
        r.remove();
      }
    });
    const liveRows = [...tbodyEl.querySelectorAll(`tr[${keyAttr}]`)];
    liveRows.forEach((r, idx) => {
      if (typeof r.animate !== 'function') return;
      const k = r.getAttribute(keyAttr);
      if (entering.has(k)) {
        r._flipAnim = r.animate(
          [
            { transform: 'translate3d(0, 10px, 0)', opacity: 0.72 },
            { transform: 'translate3d(0, 0, 0)', opacity: 1 }
          ],
          { duration: 280, delay: Math.min(idx, 6) * 14, easing: 'cubic-bezier(0.22, 1, 0.36, 1)', fill: 'backwards' }
        );
        r._flipAnim.onfinish = () => { r._flipAnim = null; };
        r._flipAnim.oncancel = () => { r._flipAnim = null; };
        return;
      }
      const ft = firstTops.get(k);
      if (ft == null) return;
      const dy = ft - r.getBoundingClientRect().top;
      if (Math.abs(dy) > 0.5) {
        r._flipAnim = r.animate(
          [
            { transform: `translate3d(0, ${dy.toFixed(1)}px, 0)` },
            { transform: 'translate3d(0, 0, 0)' }
          ],
          { duration: 340, easing: 'cubic-bezier(0.22, 1, 0.36, 1)' }
        );
        r._flipAnim.onfinish = () => { r._flipAnim = null; };
        r._flipAnim.oncancel = () => { r._flipAnim = null; };
      }
    });
  }

  function renderHostCharts(force = false, silent = false) {
    const nextHostSig = computeHostSig();
    if (!force && nextHostSig === lastHostSig && $('chart-sys')?.querySelector('svg')) return;
    lastHostSig = nextHostSig;
    const cpuPeak = state.host.cpu.length ? Math.max(...state.host.cpu.map(v => Math.max(0, Number(v) || 0)), 0) : 0;
    const memPeak = state.host.mem.length ? Math.max(...state.host.mem.map(v => Math.max(0, Number(v) || 0)), 0) : 0;
    // 预留约 30%+ 顶部余量：内存与网络均动态抬升顶尺，防止高并发时曲线贴顶导致看不到波动。
    const cpuMax = Math.max(100, Math.ceil((cpuPeak / 0.85) / 10) * 10);
    const memMax = niceCeiling(memPeak, 48, [48, 64, 80, 96, 128, 160, 192, 256, 384, 512, 768, 1024, 1536, 2048], 0.68);
    const netAll = [...state.host.up, ...state.host.down].map(v => Math.max(0, Number(v) || 0));
    const netPeak = netAll.length ? Math.max(...netAll, 0) : 0;
    const netMax = niceCeiling(netPeak, 16, [16, 32, 64, 128, 256, 512, 1024, 2048, 3072, 4096, 6144, 8192, 12288, 16384], 0.68);
    const sysSeries = [
      { values: state.host.cpu, color: '#3fb97a', max: cpuMax },
      { values: state.host.mem, color: '#6b9bd2', max: memMax }
    ];
    const netSeries = [
      { values: state.host.up, color: '#3fb97a', max: netMax },
      { values: state.host.down, color: '#b4b4bc', max: netMax }
    ];
    const sysLabel = '';
    const netLabel = '';
    const sysEl = $('chart-sys');
    if (sysEl) {
      if (!silent || force || !morphHostSvg(sysEl, sysSeries, 520, 142, 100, sysLabel)) {
        sysEl.innerHTML = dualAreaSvg(sysSeries, 520, 142, 100, { idPrefix: 'dg_sys', scaleLabel: sysLabel });
      }
      bindHostDualTooltip(sysEl, 'sys');
    }
    const netEl = $('chart-net');
    if (netEl) {
      if (!silent || force || !morphHostSvg(netEl, netSeries, 520, 142, netMax, netLabel)) {
        netEl.innerHTML = dualAreaSvg(netSeries, 520, 142, netMax, { idPrefix: 'dg_net', scaleLabel: netLabel });
      }
      bindHostDualTooltip(netEl, 'net');
    }
    const setLegendDiff = (id, text) => {
      const el = $(id);
      if (!el || el.textContent === text) return;
      el.textContent = text;
      if (silent && !reducedMotion()) {
        el.classList.remove('live-val-tick');
        void el.offsetWidth;
        el.classList.add('live-val-tick');
        setTimeout(() => el.classList.remove('live-val-tick'), 380);
      }
    };
    setLegendDiff('h-cpu', state.host.cpu.length ? state.host.cpu.at(-1) + '%' : '—');
    setLegendDiff('h-mem', state.host.mem.length ? fmtMem(state.host.mem.at(-1)) : '—');
    setLegendDiff('h-up', state.host.up.length ? fmtRate(state.host.up.at(-1)) : '—');
    setLegendDiff('h-down', state.host.down.length ? fmtRate(state.host.down.at(-1)) : '—');
  }

  function slotStatusMeta(st, taskKey = '') {
    const isTravel = taskKey === 'travel';
    if (st === 'done') return { label: '成功', tone: 's0', cat: 'done', cls: 'is-done', rank: 30 };
    if (st === 'running') return { label: '执行中', tone: 's3', cat: 'running', cls: 'is-now', rank: 10 };
    if (isTravel && (st === 'waiting_claim' || st === 'traveling' || st === 'waiting')) {
      return { label: '待回收', tone: 's5', cat: 'waiting', cls: 'is-wait', rank: 15 };
    }
    if (st === 'cooldown') return { label: '冷却', tone: 's2', cat: 'skip', cls: 'is-skip', rank: 40 };
    if (st === 'retry_wait') return { label: '待重试', tone: 's2', cat: 'pending', cls: 'is-wait', rank: 22 };
    if (st === 'skipped') return { label: '跳过', tone: 's2', cat: 'skip', cls: 'is-skip', rank: 42 };
    if (st === 'node_timeout') return { label: '节点超时', tone: 's1', cat: 'fail', cls: 'is-fail', rank: 50 };
    if (st === 'failed') return { label: '报错', tone: 's1', cat: 'fail', cls: 'is-fail', rank: 52 };
    if (st === 'banned') return { label: '封号', tone: 's1', cat: 'isolated', cls: 'is-fail', rank: 60 };
    if (st === 'isolated') return { label: '令牌隔离', tone: 's1', cat: 'isolated', cls: 'is-fail', rank: 62 };
    if (st === 'disabled') return { label: '已停用', tone: 's4', cat: 'disabled', cls: 'is-disabled', rank: 90 };
    return { label: '待执行', tone: 's4', cat: 'pending', cls: '', rank: 20 };
  }

  function getTaskScheduleList(t) {
    const uidMap = new Map(state.accounts.map(a => [a.uid, a]));
    if (Array.isArray(t.schedule_slots) && t.schedule_slots.length) {
      return t.schedule_slots.map(s => {
        const acc = uidMap.get(s.uid) || state.accounts.find(a => a.name === s.name) || { i: -1, uid: s.uid, name: s.name || s.uid };
        const meta = slotStatusMeta(s.state, t.key);
        let recTime = '';
        if (t.key === 'travel' && s.second_at) {
          const dt = new Date(s.second_at);
          if (!isNaN(dt.getTime())) {
            recTime = new Date(dt.getTime() + 8 * 3600000).toISOString().slice(11, 16);
          }
        }
        return { acc, time: s.time || '--:--', recTime, rawState: s.state, reason: s.reason || '', credits_delta: (s.credits_delta != null ? Number(s.credits_delta) : null), st: meta.label, tone: meta.tone, cat: meta.cat, cls: meta.cls, rank: meta.rank };
      });
    }
    return state.accounts.map(a => {
      let rawState = 'planned';
      if (a.disabled || a.s === 4) rawState = 'disabled';
      else if (a.s === 1) rawState = 'isolated';
      else if ((t.failed || []).includes(a.i)) rawState = 'failed';
      else if ((t.skipped || []).includes(a.i)) rawState = 'skipped';
      else if ((t.running || []).includes(a.i)) rawState = 'running';
      else if (t.key === 'travel' && (t.waiting || []).includes(a.i)) rawState = 'waiting_claim';
      else if ((t.done || []).includes(a.i)) rawState = 'done';
      const meta = slotStatusMeta(rawState, t.key);
      return { acc: a, time: '--:--', recTime: '', rawState, reason: '', credits_delta: null, st: meta.label, tone: meta.tone, cat: meta.cat, cls: meta.cls, rank: meta.rank };
    });
  }

  function getEffectiveTravelWin(t) {
    if (!t || t.key !== 'travel') return 'exec';
    if (state.travelWinMode === 'exec' || state.travelWinMode === 'rec') return state.travelWinMode;
    return (t.rec_lit || t.in_rec_window) ? 'rec' : 'exec';
  }

  function getTaskHomepageQueue(t, mode = null) {
    const list = getTaskScheduleList(t);
    if (!list.length) return [];
    const effMode = (t.key === 'travel') ? (mode || getEffectiveTravelWin(t)) : 'exec';
    // 首页右侧执行窗不展示令牌隔离/封号/停用账号（点击进入全部排程抽屉可查看）
    const runnable = list.filter(x => x.cat !== 'isolated' && x.cat !== 'disabled');
    if (!runnable.length) return [];
    const slotTimeKey = x => (t.key === 'travel' && effMode === 'rec' && x.recTime) ? x.recTime : (x.time || '99:99');
    const byTime = (a, b) => slotTimeKey(a).localeCompare(slotTimeKey(b));

    let executed, upcoming;
    if (t.key === 'travel' && effMode === 'rec') {
      executed = runnable.filter(x => x.cat === 'done' || x.cat === 'fail' || x.cat === 'skip').sort(byTime);
      upcoming = runnable.filter(x => x.cat === 'waiting' || x.cat === 'running' || x.cat === 'pending').sort(byTime);
    } else {
      executed = runnable.filter(x => x.cat === 'done' || x.cat === 'skip' || x.cat === 'fail').sort(byTime);
      upcoming = runnable.filter(x => x.cat === 'running' || x.cat === 'waiting' || x.cat === 'pending').sort(byTime);
    }

    const prevItem = executed.length ? executed[executed.length - 1] : null;
    const row1 = prevItem
      ? {
          ...prevItem,
          _mode: effMode,
          cls: prevItem.cat === 'fail' ? 'is-last-fail' : prevItem.cat === 'skip' ? 'is-last-skip' : 'is-last-done'
        }
      : null;

    const allowRowGlow = !!(t.in_off_window && ((effMode === 'rec' ? t.rec_lit : t.sys_lit) || upcoming.some(x => x.cat === 'running')));
    const nextIdx = upcoming.findIndex(x => x.cat === 'running');
    const highlightIdx = nextIdx >= 0 ? nextIdx : 0;
    const upRows = upcoming.map((r, idx) => {
      if (idx === highlightIdx && allowRowGlow) {
        const curCls = r.cat === 'running' ? 'is-cur-running' : 'is-cur-waiting';
        return { ...r, _mode: effMode, isNext: true, cls: curCls };
      }
      return { ...r, _mode: effMode, cls: 'is-plain' };
    });

    const out = row1 ? [row1, ...upRows] : upRows;
    return out.slice(0, 6);
  }

  function getTaskNowAcc(t) {
    const list = getTaskScheduleList(t);
    const hit = list.find(x => x.cat === 'running')
      || list.find(x => x.cat === 'waiting')
      || list.find(x => x.cat === 'pending')
      || list[0];
    return hit ? hit.acc : state.accounts[0] || null;
  }

  function makeTqRowHtml(i, row) {
    if (row.isPlaceholder) {
      return `<div class="tq-row is-last-empty" data-slot-uid="${esc(row.acc.uid)}"><time>${esc(row.time)}</time><span>${esc(row.acc.name)}</span></div>`;
    }
    const timeText = (row._mode === 'rec' && row.recTime) ? row.recTime : (row.recTime && row.cat === 'waiting' ? row.recTime : row.time);
    return `<button type="button" class="tq-row${row.cls ? ' ' + row.cls : ''}" data-slot-uid="${esc(row.acc.uid || '')}" data-task-sched="${i}:${row.acc.i}"><time>${esc(timeText)}</time><span class="fade-trunc">${esc(row.acc.name || '—')}</span></button>`;
  }

  function renderTaskQueueRows(t, i) {
    const slice = getTaskHomepageQueue(t);
    if (!slice.length) return '<div class="muted" style="padding:12px;font-size:12px;text-align:center">暂无账号排程</div>';
    return slice.map(row => makeTqRowHtml(i, row)).join('');
  }

  function updateTaskQueueFlip(i, t, silent = false) {
    const container = $(`tq-list-${i}`);
    if (!container) return;
    const prevRows = [...container.querySelectorAll('.tq-row')];
    const prevTops = new Map(prevRows.map(el => [el.dataset.slotUid, el.getBoundingClientRect().top]));
    const nextHtml = renderTaskQueueRows(t, i);
    const prevSig = prevRows.map(el => `${el.dataset.slotUid}:${el.className}:${el.textContent}`).join('|');
    const tmp = document.createElement('div');
    tmp.innerHTML = nextHtml;
    const nextSig = [...tmp.querySelectorAll('.tq-row')].map(el => `${el.dataset.slotUid}:${el.className}:${el.textContent}`).join('|');
    if (prevSig === nextSig) return;
    const prevRow0 = prevRows[0];
    const nextRow0 = tmp.querySelector('.tq-row');
    const row0Evicted = prevRow0 && nextRow0
      && prevRow0.dataset.slotUid !== nextRow0.dataset.slotUid
      && !prevRow0.classList.contains('is-last-empty')
      && prevRows.length >= 2;
    const applyNext = () => {
      container.innerHTML = nextHtml;
      if (!reducedMotion()) {
        const newRows = [...container.querySelectorAll('.tq-row')];
        newRows.forEach(el => {
          const oldTop = prevTops.get(el.dataset.slotUid);
          if (oldTop == null) {
            el.classList.add('tq-enter');
          } else {
            const dy = oldTop - el.getBoundingClientRect().top;
            if (Math.abs(dy) > 0.5) {
              el.style.transition = 'none';
              el.style.transform = `translate3d(0, ${dy}px, 0)`;
            }
          }
        });
        void container.offsetHeight;
        requestAnimationFrame(() => {
          newRows.forEach(el => {
            if (el.classList.contains('tq-enter')) {
              el.classList.remove('tq-enter');
              return;
            }
            if (!el.style.transform) return;
            el.style.transition = 'transform 0.42s cubic-bezier(0.22, 1, 0.36, 1)';
            el.style.transform = 'translate3d(0, 0, 0)';
            setTimeout(() => { el.style.transition = ''; el.style.transform = ''; }, 460);
          });
        });
      }
    };
    if (row0Evicted && !reducedMotion() && typeof disintegrateElement === 'function') {
      disintegrateElement(prevRow0, { mode: 'row', direction: 'up-right', accent: '#6b9bd2', erodeDur: 340, particleLife: 480, onEroded: applyNext });
      return;
    }
    applyNext();
  }

  function computeTaskSummaryCounts() {
    const active = TASKS.filter(t => t.key !== 'token');
    const runningAccs = active.reduce((s, t) => s + (t.running?.length || 0), 0);
    const pendingAccs = active.reduce((s, t) => s + Math.max(0, t.total - (t.done?.length || 0) - (t.running?.length || 0) - (t.skipped?.length || 0) - (t.failed?.length || 0) - (t.isolated?.length || 0) - (t.disabled?.length || 0) - (t.waiting?.length || 0)), 0);
    const waitingAccs = active.filter(t => t.key === 'travel').reduce((s, t) => s + (t.waiting_claim ?? t.waiting?.length ?? 0), 0);
    const retryAccs = active.reduce((s, t) => s + (t.failed?.length || 0) + (t.isolated?.length || 0), 0);
    const doneAccs = active.reduce((s, t) => s + (t.done?.length || 0), 0);
    return { runningAccs, pendingAccs, waitingAccs, retryAccs, doneAccs };
  }

  function buildTaskSegsAndMeta(t) {
    const denom = Math.max(1, t.total);
    const doneN = t.done?.length || 0;
    const runN = t.running?.length || 0;
    const waitN = t.key === 'travel' ? (t.waiting?.length || 0) : 0;
    const skipN = t.skipped?.length || 0;
    const failN = t.failed?.length || 0;
    const isoN = t.isolated?.length || 0;
    const disN = t.disabled?.length || 0;
    const segs = [
      doneN ? `<span class="sm-seg" style="width:${(doneN / denom) * 100}%;background:var(--accent)" data-tip="成功 ${doneN}"></span>` : '',
      runN ? `<span class="sm-seg" style="width:${(runN / denom) * 100}%;background:var(--task-run)" data-tip="执行中 ${runN}"></span>` : '',
      waitN ? `<span class="sm-seg" style="width:${(waitN / denom) * 100}%;background:var(--sky)" data-tip="待回收 ${waitN}"></span>` : '',
      skipN ? `<span class="sm-seg" style="width:${(skipN / denom) * 100}%;background:var(--task-skip)" data-tip="跳过 ${skipN}"></span>` : '',
      failN ? `<span class="sm-seg" style="width:${(failN / denom) * 100}%;background:var(--err)" data-tip="报错 ${failN}"></span>` : '',
      isoN ? `<span class="sm-seg" style="width:${(isoN / denom) * 100}%;background:var(--err)" data-tip="令牌隔离 ${isoN}"></span>` : '',
      disN ? `<span class="sm-seg" style="width:${(disN / denom) * 100}%;background:var(--task-disabled)" data-tip="停用 ${disN}"></span>` : ''
    ].join('');
    const metaTags = [
      doneN ? `<span><i style="background:var(--accent)"></i>成功 ${doneN}</span>` : '',
      runN ? `<span><i style="background:var(--task-run)"></i>执行中 ${runN}</span>` : '',
      waitN ? `<span><i style="background:var(--sky)"></i>待回收 ${waitN}</span>` : '',
      skipN ? `<span><i style="background:var(--task-skip)"></i>跳过 ${skipN}</span>` : '',
      failN ? `<span class="red"><i style="background:var(--err)"></i>报错 ${failN}</span>` : '',
      isoN ? `<span class="red"><i style="background:var(--err)"></i>隔离 ${isoN}</span>` : '',
      disN ? `<span><i style="background:var(--task-disabled)"></i>停用 ${disN}</span>` : ''
    ].filter(Boolean).join('') || '<span>等待执行窗</span>';
    return { segs, metaTags };
  }

  function updateTasksLiveInPlace(silent = false) {
    if (state.page !== 'tasks') return;
    const cstNow = new Date(Date.now() + 8 * 3600000);
    const nowPct = (((cstNow.getUTCHours() * 60) + cstNow.getUTCMinutes()) / 14.4).toFixed(1);
    const c = computeTaskSummaryCounts();
    const setTxt = (id, val) => {
      const el = $(id);
      if (!el) return;
      const s = String(val);
      if (el.textContent !== s) el.textContent = s;
      if (el.dataset.countTo != null && el.dataset.countTo !== s) el.dataset.countTo = s;
    };
    const todayBonus = Math.round(totals().bonus || state.maintMeta.today_credits_gained || 0);
    setTxt('ts-bonus', `+${fmt(todayBonus)}`);
    setTxt('ts-pending', c.pendingAccs);
    setTxt('ts-waiting', c.waitingAccs);
    if ($('ts-retry')) {
      setTxt('ts-retry', c.retryAccs);
      const cls = c.retryAccs ? 'red' : '';
      if ($('ts-retry').className !== cls) $('ts-retry').className = cls;
    }
    setTxt('ts-done', c.doneAccs);

    TASKS.forEach((t, i) => {
      const unit = document.querySelector(`.task-row-unit[data-task-unit="${i}"]`);
      if (!unit) return;
      const pillHost = unit.querySelector('.task-title-line .pill');
      const nextPillCls = `pill ${safeTone(t.tone)}`;
      if (pillHost && (pillHost.className !== nextPillCls || pillHost.textContent !== t.state)) {
        pillHost.className = nextPillCls;
        pillHost.textContent = t.state;
      }
      const ratio = unit.querySelector('.task-ratio');
      const nextRatio = `${t.processed}/${t.total}`;
      if (ratio && ratio.textContent !== nextRatio) ratio.textContent = nextRatio;
      const track = unit.querySelector('.timeline-track');
      if (track && track.style.getPropertyValue('--now') !== `${nowPct}%`) {
        track.style.setProperty('--now', `${nowPct}%`);
      }
      const isWrapLeft = !!(t.ww2 > 0 && t.wl <= 0.01);
      const fill = unit.querySelector('.timeline-fill:not(.is-wrap)');
      if (fill) {
        const fillCls = `timeline-fill${isWrapLeft ? ' is-wrap-left' : ''} ${taskTimelineFillCls(t)}`;
        if (fill.className !== fillCls) fill.className = fillCls;
      }
      const isWrapRight = !!(t.ww2 > 0 && (t.wl2 + t.ww2) >= 99.5);
      const fill2 = unit.querySelector('.timeline-fill.is-wrap');
      if (fill2) {
        const fillCls2 = `timeline-fill is-wrap${isWrapRight ? ' is-wrap-right' : ''} ${taskTimelineFillCls(t)}`;
        if (fill2.className !== fillCls2) fill2.className = fillCls2;
      }
      const rec = unit.querySelector('.timeline-recover');
      if (rec) {
        const recCls = `timeline-recover${t.rec_lit ? ' active' : ''}`;
        if (rec.className !== recCls) rec.className = recCls;
      }
      const durEl = unit.querySelector('.task-duration');
      if (durEl && durEl.textContent !== String(t.duration || '—')) {
        durEl.textContent = String(t.duration || '—');
      }
      const liveInfo = getTaskLiveStripState(t);
      const dot = unit.querySelector('.task-pulse-dot');
      if (dot && dot.className !== liveInfo.dotCls) dot.className = liveInfo.dotCls;
      const accTxt = unit.querySelector('.task-live-acc');
      if (accTxt) {
        const nowAcc = liveInfo.showLive ? getTaskNowAcc(t) : null;
        const nextAccHtml = liveInfo.showLive
          ? `${liveInfo.desc} · <b class="fade-trunc">${esc(nowAcc?.name || '—')}</b>`
          : liveInfo.desc;
        if (accTxt.dataset.liveSig !== nextAccHtml) {
          accTxt.dataset.liveSig = nextAccHtml;
          accTxt.innerHTML = nextAccHtml;
          refreshOverflowFades(accTxt);
        }
      }
      const qActions = unit.querySelector('.task-quick-actions');
      if (qActions) {
        const holdingNow = !!qActions.querySelector('.holding, .is-busy, .done, [data-holding="1"], .is-holding');
        if (!holdingNow) {
          const nextActHtml = buildTaskLiveActionsHtml(t, i, liveInfo.canManualRun);
          if (qActions.dataset.actSig !== nextActHtml) {
            qActions.dataset.actSig = nextActHtml;
            qActions.innerHTML = nextActHtml;
            if (liveInfo.canManualRun && typeof syncHoldBtnUi === 'function') syncHoldBtnUi(`run-task:${i}`);
          }
        }
      }
      const { segs, metaTags } = buildTaskSegsAndMeta(t);
      const meter = unit.querySelector('.stacked-meter');
      if (meter) {
        if (meter.dataset.segSig == null) meter.dataset.segSig = meter.innerHTML;
        if (meter.dataset.segSig !== segs) {
          meter.dataset.segSig = segs;
          meter.innerHTML = segs;
        }
      }
      const legend = unit.querySelector('.task-seg-legend');
      if (legend) {
        if (legend.dataset.legSig == null) legend.dataset.legSig = legend.innerHTML;
        if (legend.dataset.legSig !== metaTags) {
          legend.dataset.legSig = metaTags;
          legend.innerHTML = metaTags;
        }
      }
      const qWin = unit.querySelector('.task-queue-win');
      if (qWin) {
        // 整个右侧执行窗外框永远不亮起；仅在官方执行窗且系统/回收窗点亮时保留小圆点指示
        qWin.classList.remove('is-active', 'is-rec-active');
        if (t.key === 'travel') {
          const effWin = getEffectiveTravelWin(t);
          qWin.querySelectorAll('[data-travel-win]').forEach(b => b.classList.toggle('on', b.dataset.travelWin === effWin));
          const execDot = qWin.querySelector('[data-travel-win="exec"] .tq-live-dot');
          const recDot = qWin.querySelector('[data-travel-win="rec"] .tq-live-dot');
          if (execDot) execDot.style.background = (t.in_off_window && t.sys_lit) ? 'var(--task-run)' : 'var(--dim)';
          if (recDot) recDot.style.background = (t.in_off_window && t.rec_lit) ? 'var(--sky)' : 'var(--dim)';
        } else {
          const dot = qWin.querySelector('.tq-live-dot');
          if (dot) {
            dot.style.background = (t.in_off_window && t.rec_lit && !t.sys_lit) ? 'var(--sky)' : (t.in_off_window && t.sys_lit) ? 'var(--task-run)' : 'var(--dim)';
          }
        }
      }
      updateTaskQueueFlip(i, t, silent);
    });
  }

  function taskTimelineFillCls(t) {
    // 系统执行窗始终为白色系（到点点亮为高亮斜纹白，未点亮为柔和暗白）
    return (t.sys_lit && t.in_off_window) ? 'active' : 'base';
  }

  function buildTimelineMarksHtml(t, withTips = true, clampDrawer = false) {
    const offEnd = Math.min(100, +(t.owl + t.oww).toFixed(2));
    const isWrap = t.owl2 != null && t.owl <= 0.01;
    const isFullDay = !isWrap && t.owl <= 0.01 && offEnd >= 99.9;
    if (isFullDay) return '';
    const parts = String(t.offWin || '').split('–');
    const pos = v => clampDrawer ? Math.max(0.8, Math.min(99.2, v)) : v;
    if (isWrap) {
      // 跨零点连续窗（如夜猫子 23:00–次日 08:00）：00:00 是连接点而非起止线，不画分割线
      return [
        `<span class="timeline-off-mark" style="left:${pos(offEnd)}%"${withTips ? ` data-tip="官方窗终点 ${esc(parts[1] || '')}"` : ''}></span>`,
        `<span class="timeline-off-mark" style="left:${pos(t.owl2)}%"${withTips ? ` data-tip="官方窗起点 ${esc(parts[0] || '')}"` : ''}></span>`,
      ].join('');
    }
    return [
      `<span class="timeline-off-mark" style="left:${pos(t.owl)}%"${withTips ? ` data-tip="官方窗起点 ${esc(parts[0] || '')}"` : ''}></span>`,
      `<span class="timeline-off-mark" style="left:${pos(offEnd)}%"${withTips ? ` data-tip="官方窗终点 ${esc(parts[1] || '')}"` : ''}></span>`,
      t.owl2 != null ? `<span class="timeline-off-mark" style="left:${pos(t.owl2)}%"${withTips ? ` data-tip="官方窗起点 ${esc(parts[0] || '')}"` : ''}></span>` : '',
    ].join('');
  }

  function getTaskLiveStripState(t) {
    const inOff = !!t.in_off_window;
    const atPoint = inOff && !!(t.sys_lit || t.rec_lit);
    const allDone = t.display_state === 'done'
      || t.display_state === 'skipped'
      || t.display_state === 'disabled';
    const isPaused = t.display_state === 'paused';
    const desc = !inOff
      ? '非官方执行窗'
      : t.display_state === 'done'
        ? '今日已完成'
        : t.display_state === 'skipped'
          ? '今日已跳过'
          : t.display_state === 'disabled'
            ? '全部停用'
            : isPaused
              ? '任务已暂停'
              : (t.rec_lit && !t.sys_lit)
                ? '回收窗已点亮'
                : t.sys_lit
                  ? '执行窗已点亮'
                  : '未到自动窗';
    const showLive = atPoint && !allDone && !isPaused;
    const canManualRun = inOff && !allDone;
    const dotCls = `task-pulse-dot${showLive ? ((t.rec_lit && !t.sys_lit) ? ' is-rec' : '') : ' idle'}`;
    return { desc, showLive, canManualRun, dotCls };
  }

  function buildTaskLiveActionsHtml(t, i, canManualRun) {
    if (!canManualRun || t.key === 'token') return '';
    const retryBtn = (t.failed?.length || 0) > 0
      ? `<button type="button" class="task-quick-btn warn" data-quick-retry="${i}">${icon('reset', 12)}重试 ${t.failed.length}</button>`
      : '';
    const runBtn = `<button type="button" class="hold-btn hold-btn-sm" data-hold-action="run-task:${i}"><svg class="hold-ring" viewBox="0 0 18 18"><circle class="bg" cx="9" cy="9" r="6.5"/><circle class="fg" cx="9" cy="9" r="6.5"/></svg><span>长按执行</span></button>`;
    return `${retryBtn}${runBtn}`;
  }

  function renderTasks() {
    const { pendingAccs, waitingAccs, retryAccs, doneAccs } = computeTaskSummaryCounts();
    const todayBonus = Math.round(totals().bonus || state.maintMeta.today_credits_gained || 0);
    const cstNow = new Date(Date.now() + 8 * 3600000);
    const nowPct = (((cstNow.getUTCHours() * 60) + cstNow.getUTCMinutes()) / 14.4).toFixed(1);

    $('view-tasks').innerHTML = `
      <div class="page-head">
        <div><h1>任务管理</h1></div>
        <div class="head-actions">
          <div class="hold-group">
            <button type="button" class="hold-btn" data-hold-action="run-all-tasks">
              <svg class="hold-ring" viewBox="0 0 18 18"><circle class="bg" cx="9" cy="9" r="6.5"/><circle class="fg" cx="9" cy="9" r="6.5"/></svg>
              <span>长按全量执行</span>
            </button>
          </div>
          <button class="btn btn-refresh" data-action="refresh-tasks">${icon('reset', 14)}<span>刷新</span></button>
        </div>
      </div>

      <div class="health-strip">
        <div class="panel health-box stagger" style="--i:0"><div class="health-box-top"><span>今日获得积分</span></div><strong id="ts-bonus" style="color:var(--task-run)">+${fmt(todayBonus)}</strong></div>
        <div class="panel health-box stagger" style="--i:1"><div class="health-box-top"><span>待执行</span></div><strong id="ts-pending" data-count-to="${pendingAccs}">${pendingAccs}</strong></div>
        <div class="panel health-box stagger" style="--i:2"><div class="health-box-top"><span>待回收</span></div><strong id="ts-waiting" class="sky" data-count-to="${waitingAccs}">${waitingAccs}</strong></div>
        <div class="panel health-box stagger" style="--i:3"><div class="health-box-top"><span>报错 / 隔离</span></div><strong id="ts-retry" class="${retryAccs ? 'red' : ''}" data-count-to="${retryAccs}">${retryAccs}</strong></div>
        <div class="panel health-box stagger" style="--i:4"><div class="health-box-top"><span>正常</span></div><strong id="ts-done" class="green" data-count-to="${doneAccs}">${doneAccs}</strong></div>
      </div>

      <div class="task-list-stack">
        ${TASKS.map((t, i) => {
          const fillCls = taskTimelineFillCls(t);
          const isWrapLeft = !!(t.ww2 > 0 && t.wl <= 0.01);
          const isWrapRight = !!(t.ww2 > 0 && (t.wl2 + t.ww2) >= 99.5);
          const wrapStyle = isWrapRight ? `left:auto;right:0;width:${t.ww2}%` : `left:${t.wl2}%;width:${t.ww2}%`;
          const liveInfo = getTaskLiveStripState(t);
          const nowAcc = liveInfo.showLive ? getTaskNowAcc(t) : null;
          const liveAccHtml = liveInfo.showLive
            ? `${liveInfo.desc} · <b class="fade-trunc">${esc(nowAcc?.name || '—')}</b>`
            : liveInfo.desc;
          const liveActHtml = buildTaskLiveActionsHtml(t, i, liveInfo.canManualRun);
          const { segs, metaTags } = buildTaskSegsAndMeta(t);
          return `
            <div class="task-row-unit stagger" data-task-unit="${i}" style="--i:${i + 2}">
              <article class="panel spotlight task-card" data-task-idx="${i}" role="button" tabindex="0">
                <div class="task-card-top">
                  <div class="task-title-line"><h3>${esc(t.name)}</h3>${pill(t.state, t.tone)}</div>
                  <span class="task-ratio">${t.processed}/${t.total}</span>
                </div>

                <div class="task-time-box">
                  <div class="task-win-row">
                    <span class="task-win-pill"><em>官方</em> ${esc(t.offWin)}</span>
                    <span class="task-win-pill"><em>系统</em> ${esc(t.sysWin)}${t.recWin ? ` · <em>回收</em> ${esc(t.recWin)}` : ''}</span>
                  </div>
                  <div class="timeline-track" style="--wl:${Number(t.wl) || 0}%;--ww:${Number(t.ww) || 0}%;${t.recWin ? `--rwl:${Number(t.recWl) || 0}%;--rww:${Number(t.recWw) || 0}%;` : ''}--now:${Number(nowPct) || 0}%">
                    ${buildTimelineMarksHtml(t, true, false)}
                    <span class="timeline-fill${isWrapLeft ? ' is-wrap-left' : ''} ${fillCls}" data-tip="系统执行窗 ${esc(t.sysWin)}"></span>
                    ${t.ww2 > 0 ? `<span class="timeline-fill is-wrap${isWrapRight ? ' is-wrap-right' : ''} ${fillCls}" style="${wrapStyle}" data-tip="系统执行窗 ${esc(t.sysWin)}"></span>` : ''}
                    ${t.recWin ? `<span class="timeline-recover${t.rec_lit ? ' active' : ''}" data-tip="二段回收窗 ${esc(t.recWin)}"></span>` : ''}
                    <span class="timeline-now" data-tip="当前 CST"></span>
                  </div>
                  <div class="timeline-axis"><span>00:00</span><span>06:00</span><span>12:00</span><span>18:00</span><span>24:00</span></div>
                </div>

                <div class="task-live-strip">
                  <div class="task-live-left">
                    <span class="${liveInfo.dotCls}"></span>
                    <span class="task-live-acc" data-live-sig="${esc(liveAccHtml)}">${liveAccHtml}</span>
                  </div>
                  <div class="task-quick-actions" data-act-sig="${esc(liveActHtml)}">${liveActHtml}</div>
                </div>

                <div style="display:grid;gap:8px">
                  <div class="stacked-meter">${segs}</div>
                  <div class="task-foot-meta">
                    <div class="task-seg-legend">${metaTags}</div>
                    <span class="mono task-duration" style="font-size:12px">${t.duration}</span>
                  </div>
                </div>
              </article>

              <aside class="panel task-queue-win" aria-label="${esc(t.name)}执行队列">
                ${t.key === 'travel' ? (() => {
                  const tw = getEffectiveTravelWin(t);
                  return `<div class="tq-head">
                    <div class="tq-win-tabs">
                      <button type="button" class="tq-win-tab is-exec${tw === 'exec' ? ' on' : ''}" data-travel-win="exec"><span class="tq-live-dot" style="background:${(t.in_off_window && t.sys_lit) ? 'var(--task-run)' : 'var(--dim)'}"></span>执行窗</button>
                      <button type="button" class="tq-win-tab is-rec${tw === 'rec' ? ' on' : ''}" data-travel-win="rec"><span class="tq-live-dot" style="background:${(t.in_off_window && t.rec_lit) ? 'var(--sky)' : 'var(--dim)'}"></span>回收窗</button>
                    </div>
                    <button type="button" class="muted" style="font-size:12px;white-space:nowrap" data-task-sched="${i}:-1">排程 ↗</button>
                  </div>`;
                })() : `<div class="tq-head" style="cursor:pointer" data-task-sched="${i}:-1" title="查看今日全部账号排程"><div style="display:inline-flex;align-items:center;gap:6px"><span class="tq-live-dot" style="background:${(t.in_off_window && t.rec_lit && !t.sys_lit) ? 'var(--sky)' : (t.in_off_window && t.sys_lit) ? 'var(--task-run)' : 'var(--dim)'}"></span><b>执行窗</b></div><span>今日排程 ↗</span></div>`}
                <div class="tq-list" id="tq-list-${i}">${renderTaskQueueRows(t, i)}</div>
              </aside>
            </div>
          `;
        }).join('')}
      </div>
    `;
    animateCountUps($('view-tasks'));
    if (typeof syncHoldBtnUi === 'function') syncHoldBtnUi('run-all-tasks');
  }

  function renderPeople(gridOnly = false, silent = false, slideDir = 0) {
    lastAccSig = computeAccSig();
    const t = totals();
    const list = state.accounts
      .filter(a => {
        const pm = accountPillMeta(a);
        if (state.accFilter === 'issue' && pm.healthy) return false;
        if (state.accFilter === 'ok' && !pm.healthy) return false;
        const q = state.accQuery.trim().toLowerCase();
        return !q || [a.name, a.node, a.uid, pm.allText || pm.text].join(' ').toLowerCase().includes(q);
      })
      .sort((a, b) => state.accDir * (state.accSort === 'credit' ? (a.credit ?? -1) - (b.credit ?? -1) : a.i - b.i));
    const cardsHtml = list.map((a, idx) => {
      const hm = buildAccountHeatmapHtml(a, true);
      const pct = Math.min(100, Math.round((a.credit || 0) / 100));
      const lowQ = isAccLowQuota(a);
      const pillsHtml = renderAccountPills(a, true);
      const showLowForceBtn = lowQ && !a.disabled && !a.importCooldown && a.s !== 1 && a.s !== 2 && a.s !== 6 && a.s !== 8 && a.s !== 9 && !a.hardCooldown && !(a.cooldownRemainingSec > 0);
      const forceBtnHtml = showLowForceBtn
        ? `<button type="button" class="btn btn-sm${a.forceEnabled ? '' : ' btn-primary'}" data-action="force-enable-account" data-acc-id="${a.i}" data-enable="${a.forceEnabled ? '0' : '1'}">${a.forceEnabled ? '关闭' : '启用'}</button>`
        : '';
      const animCls = silent ? '' : (gridOnly ? 'morph-item' : 'stagger');
      return `
        <article class="panel spotlight acc-card ${animCls} ${a.s === 4 ? 'is-off' : ''}" data-acc-card="${a.i}" data-status="${a.s}" style="--i:${idx}">
          <div class="acc-head">
            <button type="button" class="acc-name" data-acc-detail="${a.i}"><b class="fade-trunc">${esc(a.name)}</b></button>
            <span class="acc-pills" data-acc-pill="${a.i}">${pillsHtml}</span>
          </div>
          <div class="acc-counts">
            <span>成功 <b>${a.ok}</b> · 失败 <b class="${a.bad ? 'red' : ''}">${a.bad}</b></span>
            <span${a.lastSeenAt ? ` title="最近调用：${esc(new Date(a.lastSeenAt).toLocaleString('zh-CN', { hour12: false }))}"` : ''}>${esc(a.time || '—')}</span>
          </div>
          <div class="heatmap" aria-label="24小时请求成功方块进度条">${hm}</div>
          <div class="acc-node-row">
            <span style="display:inline-flex;align-items:center;gap:6px;min-width:0;flex:1;overflow:hidden">${icon('node', 14)}<span class="fade-trunc${a.nodeId ? '' : ' muted'}">${esc(a.nodeId ? (a.node || '—') : '未绑定')}</span></span>
            <span class="mono" style="font-size:12px;flex:none;white-space:nowrap;color:${a.nodeId ? latencyColor(a.ping) : 'var(--muted)'}">${a.nodeId ? (a.ping === null ? '超时' : a.ping + ' ms') : '—'}</span>
          </div>
          <div class="acc-balance">
            <div class="acc-bal-top"><small class="muted">剩余积分</small><b class="${lowQ ? 'amber' : ''}">${fmtAccCredit(a)}</b></div>
            <div class="meter"><i class="${lowQ ? 'is-low' : ''}" style="width:${pct}%"></i></div>
            <div style="display:flex;justify-content:space-between;font-size:12px;color:var(--muted)">
              <span>今日奖励</span>
              <span class="${a.bonus ? 'green mono' : ''}">${a.bonus ? '+' + a.bonus : '—'}</span>
            </div>
          </div>
          <div class="acc-foot">
            <div style="display:inline-flex;align-items:center;gap:6px">
              <button class="btn btn-sm" data-acc-detail="${a.i}">详情</button>
              ${forceBtnHtml}
            </div>
            <button type="button" role="switch" aria-checked="${!a.disabled && a.s !== 4 && a.s !== 1 && a.s !== 8 && a.s !== 9}" class="switch-ui" data-acc-toggle="${a.i}" aria-label="启用 ${esc(a.name)}"><i></i></button>
          </div>
        </article>
      `;
    }).join('') || '<div class="panel morph-item" style="grid-column:1/-1;padding:44px;text-align:center;color:var(--muted)">没有匹配的账号</div>';

    if (gridOnly && $('acc-grid-host')) {
      flipReorderGrid($('acc-grid-host'), '.acc-card[data-acc-card]', 'data-acc-card', cardsHtml, silent, slideDir);
      const sortBtn = $('acc-sort-btn');
      if (sortBtn) {
        const lbl = $('acc-sort-label');
        const nextTxt = state.accSort === 'credit' ? (state.accDir === 1 ? '积分升序' : '积分降序') : '按积分';
        if (lbl) lbl.textContent = nextTxt;
        else sortBtn.innerHTML = `${icon('sort', 14)}<span id="acc-sort-label">${nextTxt}</span>`;
        sortBtn.classList.toggle('sort-ico-rev', state.accSort === 'credit' && state.accDir === 1);
      }
      $('view-people').querySelectorAll('[data-acc-filter]').forEach(b => b.classList.toggle('on', b.dataset.accFilter === state.accFilter));
      positionSegments($('view-people'));
      refreshOverflowFades($('view-people'));
      return;
    }

    $('view-people').innerHTML = `
      <div class="page-head">
        <h1>账号池 <span class="count-chip" id="people-avail-chip">${t.available}/${state.accounts.length}</span></h1>
        <div class="head-actions">
          <span class="count-chip" id="people-credit-chip">已知积分 ${fmtTotalCredit(t.credit)}</span>
          <button class="btn-primary" data-action="open-acc-add">账号管理</button>
          <button class="btn btn-refresh" data-action="refresh-people">${icon('reset', 14)}<span>刷新</span></button>
        </div>
      </div>

      <div class="toolbar">
        <div class="seg">
          <button type="button" class="${state.accFilter === 'all' ? 'on' : ''}" data-acc-filter="all" id="people-all-btn">全部 ${state.accounts.length}</button>
          <button type="button" class="${state.accFilter === 'issue' ? 'on' : ''}" data-acc-filter="issue" id="people-issue-btn">需关注 ${state.accounts.length - t.available}</button>
          <button type="button" class="${state.accFilter === 'ok' ? 'on' : ''}" data-acc-filter="ok" id="people-ok-btn">正常 ${t.available}</button>
        </div>
        <div class="toolbar-right">
          ${state.lockSearchInputs ? '' : `<label class="search-box">${icon('find', 14)}<input id="acc-search" type="search" autocomplete="off" data-lpignore="true" data-1p-ignore="true" value="${esc(state.accQuery)}" placeholder="搜索账号或节点"></label>`}
          <button class="btn${state.accSort === 'credit' && state.accDir === 1 ? ' sort-ico-rev' : ''}" id="acc-sort-btn" data-action="acc-sort">${icon('sort', 14)}<span id="acc-sort-label">${state.accSort === 'credit' ? (state.accDir === 1 ? '积分升序' : '积分降序') : '按积分'}</span></button>
        </div>
      </div>

      <div class="acc-grid" id="acc-grid-host">${cardsHtml}</div>
    `;
    positionSegments($('view-people'));
    const inp = $('acc-search');
    if (inp) inp.oninput = e => { state.accQuery = e.target.value; renderPeople(true); };
  }

  function renderExit(gridOnly = false, silent = false, slideDir = 0) {
    lastExitSig = computeExitSig();
    const nodes = ALL_NODES.map(([name, basePing, _uri, id, subId, region, protocol], idx) => {
      const bound = state.accounts.find(a => (a.nodeId && id) ? a.nodeId === id : (!a.nodeId && a.node === name));
      const st = bound ? 'occupied' : 'free';
      const ping = bound && bound.ping != null ? bound.ping : basePing;
      const sub = subId || '';
      const regLabel = region || (protocol ? String(protocol).toUpperCase() : '');
      return { idx, id, name, bound, st, ping, sub, regLabel };
    });
    const curSub = state.nodeSub || 'all';
    const filtered = nodes.filter(n => {
      if (curSub !== 'all' && n.sub !== curSub) return false;
      const q = state.nodeQuery.trim().toLowerCase();
      return !q || (n.name + ' ' + n.regLabel + ' ' + (n.bound?.name || '空闲')).toLowerCase().includes(q);
    });
    const visibleCount = filtered.filter(n => !(state.hideTimeoutNodes && n.ping === null)).length;
    const cardsHtml = (visibleCount > 0 ? filtered : []).map((n, i) => {
      const isTimeout = n.ping === null;
      const hiddenCls = (state.hideTimeoutNodes && isTimeout) ? 'is-hidden-node' : '';
      const latPct = isTimeout ? 0 : Math.min(100, Math.max(8, Math.round((n.ping / 1200) * 100)));
      const latColor = latencyColor(n.ping);
      const enterCls = silent ? '' : (gridOnly ? 'morph-item' : 'stagger');
      return `
        <article class="panel spotlight node-card ${enterCls} ${n.st === 'free' ? 'is-free' : ''} ${isTimeout ? 'is-timeout' : ''} ${hiddenCls}" style="--i:${Math.min(i, 24)}" data-node-idx="${n.idx}" tabindex="0">
          <div style="display:flex;align-items:center;gap:10px;min-width:0">
            <div class="node-flag">${icon('node', 16)}</div>
            <div style="min-width:0;flex:1"><h3 class="fade-trunc" style="font-size:15px;font-weight:600">${esc(n.name)}</h3></div>
          </div>
          <div style="display:grid;gap:6px">
            <div style="display:flex;justify-content:space-between;align-items:center;font-size:12px"><span class="muted">延迟</span><b class="mono" style="color:${latColor};min-width:56px;text-align:right;white-space:nowrap">${isTimeout ? '超时' : n.ping + ' ms'}</b></div>
            <div class="node-meter-slot">${isTimeout ? '' : `<div class="stacked-meter thin" style="width:100%"><span class="sm-seg" style="width:${latPct}%;background:${latColor}"></span></div>`}</div>
          </div>
          <div class="node-owner-bar">
            <span class="fade-trunc" style="color:${n.bound ? 'var(--ink)' : 'var(--dim)'};font-weight:${n.bound ? '560' : '400'}">${n.bound ? esc(n.bound.name) : '未分配'}</span>
          </div>
        </article>
      `;
    }).join('') || '<div class="panel" style="grid-column:1/-1;padding:42px;text-align:center;color:var(--muted)">当前订阅下无匹配节点</div>';

    if (gridOnly && $('node-grid-host')) {
      flipReorderGrid($('node-grid-host'), '.node-card[data-node-idx]', 'data-node-idx', cardsHtml, silent, slideDir);
      $('view-exit').querySelectorAll('[data-node-sub]').forEach(b => b.classList.toggle('on', b.dataset.nodeSub === curSub));
      if (typeof syncHoldBtnUi === 'function') syncHoldBtnUi('scan-nodes');
      refreshOverflowFades($('view-exit'));
      return;
    }

    $('view-exit').innerHTML = `
      <div class="page-head">
        <h1>账号出口</h1>
        <div class="head-actions">
          <label style="display:flex;align-items:center;gap:8px;font-size:13px;color:var(--ink-2);cursor:pointer;margin-right:4px">
            <span>隐藏超时</span>
            <button type="button" role="switch" aria-checked="${state.hideTimeoutNodes}" class="switch-ui" data-action="toggle-hide-timeout"><i></i></button>
          </label>
          <div class="hold-group">
            <button type="button" class="hold-btn" data-hold-action="scan-nodes">
              <svg class="hold-ring" viewBox="0 0 18 18"><circle class="bg" cx="9" cy="9" r="6.5"/><circle class="fg" cx="9" cy="9" r="6.5"/></svg>
              <span>长按扫描节点</span>
            </button>
          </div>
          <button class="btn-primary" data-action="open-sub-manage">${icon('link', 14)}管理订阅</button>
        </div>
      </div>

      <div class="sub-link-bar">
        <div class="sub-link-pills">
          ${SUB_LINKS.map(s => `<button type="button" class="s-chip ${curSub === s.id ? 'on' : ''}" data-node-sub="${esc(s.id)}">${icon('link', 13)}${esc(s.name)}</button>`).join('')}
        </div>
        ${state.lockSearchInputs ? '' : `<label class="search-box">${icon('find', 14)}<input id="node-search" type="search" autocomplete="off" data-lpignore="true" data-1p-ignore="true" value="${esc(state.nodeQuery)}" placeholder="搜索节点或账号"></label>`}
      </div>

      <div class="node-grid" id="node-grid-host">${cardsHtml}</div>
    `;
    const inp = $('node-search');
    if (inp) inp.oninput = e => { state.nodeQuery = e.target.value; renderExit(true); };
    if (typeof syncHoldBtnUi === 'function') syncHoldBtnUi('scan-nodes');
  }

  function renderModels(gridOnly = false, silent = false, slideDir = 0) {
    lastModelSig = computeModelSig();
    const filtered = MODELS
      .filter(m => state.modelRealm === 'ALL' || String(m.realm || '').toUpperCase() === String(state.modelRealm || '').toUpperCase())
      .slice()
      .sort((a, b) => (b.request_count - a.request_count) || ((b.ttft > 0) - (a.ttft > 0)));
    const animCls = silent ? '' : (gridOnly ? 'morph-item' : 'stagger');
    const cardsHtml = filtered.map((m, i) => `
      <article class="panel spotlight model-card ${animCls}" style="--i:${Math.min(i, 20)}" data-model-key="${esc(modelKey(m))}" data-model="${esc(m.id)}" data-model-realm-item="${esc(m.realm || 'CN')}" tabindex="0">
        <div style="display:flex;justify-content:space-between;align-items:flex-start;gap:10px">
          <div style="display:flex;align-items:center;gap:10px;min-width:0">
            <div class="model-mark" style="color:${safeColor(m.color)}">${esc((m.name || m.id || 'M')[0])}</div>
            <div style="min-width:0"><h3 class="fade-trunc" style="font-size:16px;font-weight:600">${esc(m.name)}</h3></div>
          </div>
          ${m.disabled ? pill('已禁用', 's4') : ''}
        </div>
        <div class="model-specs">
          <div class="spec-box"><span>上下文</span><b>${esc(m.ctx && m.ctx !== '0' ? m.ctx : '—')}</b></div>
          <div class="spec-box"><span>最大输出</span><b>${esc(m.out && m.out !== '0' ? m.out : '—')}</b></div>
          <div class="spec-box"><span>调用次数</span><b class="mono">${fmt(m.request_count)} 次</b></div>
        </div>
        <div style="display:flex;align-items:flex-end;justify-content:space-between;margin-top:auto">
          <div><div class="muted" style="font-size:11px">首字延迟</div><div class="mono" style="font-size:20px;font-weight:500">${m.ttft ? m.ttft + ' ms' : '—'}</div></div>
          ${sparkSvg(m.trend, safeColor(m.color), 110, 32)}
        </div>
      </article>
    `).join('') || '<div class="panel morph-item" style="grid-column:1/-1;padding:42px;text-align:center;color:var(--muted)">暂无模型目录</div>';
    if (gridOnly && $('model-grid-host')) {
      flipReorderGrid($('model-grid-host'), '.model-card[data-model-key]', 'data-model-key', cardsHtml, silent, slideDir);
      if ($('model-count-chip')) $('model-count-chip').textContent = filtered.length;
      $('view-box').querySelectorAll('[data-model-realm]').forEach(b => b.classList.toggle('on', b.dataset.modelRealm === state.modelRealm));
      positionSegments($('view-box'));
      refreshOverflowFades($('view-box'));
      return;
    }
    $('view-box').innerHTML = `
      <div class="page-head">
        <h1>模型查看 <span class="count-chip" id="model-count-chip">${filtered.length}</span></h1>
        <div class="head-actions">
          <div class="seg">
            <button type="button" class="${state.modelRealm === 'ALL' ? 'on' : ''}" data-model-realm="ALL">全部</button>
            <button type="button" class="${state.modelRealm === 'GLOBAL' ? 'on' : ''}" data-model-realm="GLOBAL">GLOBAL</button>
            <button type="button" class="${state.modelRealm === 'CN' ? 'on' : ''}" data-model-realm="CN">CN</button>
          </div>
          <div class="hold-group">
            <button type="button" class="hold-btn" data-hold-action="pull-models">
              <svg class="hold-ring" viewBox="0 0 18 18"><circle class="bg" cx="9" cy="9" r="6.5"/><circle class="fg" cx="9" cy="9" r="6.5"/></svg>
              <span>长按拉取模型</span>
            </button>
          </div>
        </div>
      </div>
      <div class="model-grid" id="model-grid-host">${cardsHtml}</div>
    `;
    positionSegments($('view-box'));
    if (typeof syncHoldBtnUi === 'function') syncHoldBtnUi('pull-models');
  }

  function getPtsHeroData(range) {
    const serverPts = state.creditHistory?.[range];
    if (Array.isArray(serverPts) && serverPts.length >= 2) {
      const vals = serverPts.map(p => Number(p.balance ?? p.credits ?? p.value ?? 0));
      const labels = serverPts.map(p => String(p.date || p.label || ''));
      const delta = vals[0] > 0 ? ((vals.at(-1) - vals[0]) / vals[0] * 100).toFixed(1) : '0.0';
      return { values: vals, labels, delta };
    }
    const is30 = range === '30D';
    const totalNow = Math.round(state.accounts.reduce((s, a) => s + (a.credit || 0), 0));
    const labels = is30 ? ['30天', '20天', '14天', '7天', '3天', '1天'] : ['6日前', '5日前', '4日前', '3日前', '前日', '昨日', '今日'];
    const vals = labels.map(() => totalNow);
    return { values: vals, labels, delta: '0.0' };
  }

  function renderPoints(gridOnly = false, slideDir = 0) {
    const t = totals();
    let expUrgent = 0, expSoon = 0, expSafe = 0;
    PACKAGES.flat().forEach(p => { if (p.days <= 3) expUrgent += p.remain; else if (p.days <= 7) expSoon += p.remain; else expSafe += p.remain; });
    const expSum = Math.max(1, expUrgent + expSoon + expSafe);
    const is30 = state.ptsHeroRange === '30D';
    const hero = getPtsHeroData(state.ptsHeroRange);

    const accounts = state.accounts.filter((a, i) => {
      const packs = (PACKAGES[i] || []).filter(p => Number(p.remain || 0) > 0);
      const minD = packs.length ? Math.min(...packs.map(p => p.days)) : 999;
      if (state.ptsFilter === 'urgent') return minD <= 3;
      return true;
    });
    const cardsHtml = accounts.map((a, idx) => {
      const packs = (PACKAGES[a.i] || []).filter(p => Number(p.remain || 0) > 0).slice().sort((x, y) => x.days - y.days);
      const u = packs.filter(p => p.days <= 3).reduce((s, p) => s + p.remain, 0);
      const s = packs.filter(p => p.days > 3 && p.days <= 7).reduce((s, p) => s + p.remain, 0);
      const ok = packs.filter(p => p.days > 7).reduce((s, p) => s + p.remain, 0);
      const tot = Math.max(1, u + s + ok);
      const minD = packs.length ? packs[0].days : null;
      const expTone = minD === null ? 's4' : minD <= 3 ? 's1' : minD <= 7 ? 's2' : 's0';
      const delta = (a.credit === null || !a.hist7 || a.hist7.length < 2)
        ? null
        : ((a.hist7.at(-1) - a.hist7[0]) / Math.max(1, a.hist7[0]) * 100).toFixed(1);
      const lowQ = isAccLowQuota(a);
      return `
        <article class="panel spotlight pts-acc-card ${gridOnly ? 'morph-item' : 'stagger'}" style="--i:${gridOnly ? idx : idx + 2}" data-pkg-acc="${a.i}" role="button" tabindex="0">
          <div class="pts-card-top">
            <div style="display:flex;align-items:center;gap:8px;min-width:0;flex:1"><b class="fade-trunc" style="font-size:15px;font-weight:600">${esc(a.name)}</b></div>
            ${minD === null ? pill('无生效包', 's4') : pill(minD + '天到期', expTone)}
          </div>
          <div class="pts-card-val-row">
            <div class="pts-card-val${lowQ ? ' amber' : ''}">${fmtAccCredit(a)}</div>
            <div style="flex:none">${delta === null ? '<span class="trend-chip flat">今日基准</span>' : `<span class="trend-chip ${Number(delta) >= 0 ? 'up' : 'down'}">${Number(delta) >= 0 ? '+' : ''}${delta}% 7日</span>`}</div>
          </div>
          <div class="stacked-meter thin">
            ${u ? `<span class="sm-seg" style="width:${(u / tot * 100).toFixed(1)}%;background:var(--err)"></span>` : ''}
            ${s ? `<span class="sm-seg" style="width:${(s / tot * 100).toFixed(1)}%;background:var(--warn)"></span>` : ''}
            ${ok ? `<span class="sm-seg" style="width:${(ok / tot * 100).toFixed(1)}%;background:var(--accent)"></span>` : ''}
          </div>
          <div class="pts-card-meta">
            <span>${packs.length ? packs.length + ' 个生效包' : '无生效包'}</span>
            <span class="mono muted">${packs.length ? '最近到期 ' + packs[0].days + ' 天' : '—'}</span>
          </div>
        </article>
      `;
    }).join('') || '<div class="panel morph-item" style="grid-column:1/-1;padding:36px;text-align:center;color:var(--muted)">暂无符合条件的账号</div>';

    if (gridOnly && $('pts-card-grid-host')) {
      flipReorderGrid($('pts-card-grid-host'), '.pts-acc-card[data-pkg-acc]', 'data-pkg-acc', cardsHtml, false, slideDir);
      $('view-pie').querySelectorAll('[data-pts-filter]').forEach(b => b.classList.toggle('on', b.dataset.ptsFilter === state.ptsFilter));
      positionSegments($('view-pie'));
      refreshOverflowFades($('view-pie'));
      return;
    }

    $('view-pie').innerHTML = `
      <div class="page-head">
        <div><h1>积分构成</h1></div>
        <div class="head-actions">
          <div class="seg">
            <button type="button" class="${state.ptsFilter === 'all' ? 'on' : ''}" data-pts-filter="all">全部账号</button>
            <button type="button" class="${state.ptsFilter === 'urgent' ? 'on' : ''}" data-pts-filter="urgent">3天内到期</button>
          </div>
          <button class="btn btn-refresh" data-action="refresh-points">${icon('reset', 14)}<span>刷新</span></button>
        </div>
      </div>

      <div class="pts-hero-grid">
        <section class="panel stagger" style="--i:0;padding:20px 22px">
          <div class="card-head" style="margin-bottom:10px">
            <div>
              <h3>总积分余额走势</h3>
              <div style="display:flex;align-items:baseline;gap:10px;margin-top:6px;flex-wrap:nowrap;overflow:hidden;white-space:nowrap">
                <strong class="mono" style="font-size:26px;font-weight:750;letter-spacing:-0.02em" data-count-to="${Math.round(t.credit)}" data-count-prefix="${anyAccEstimated() ? '≈' : ''}">${fmtTotalCredit(t.credit)}</strong>
                <span id="pts-hero-delta" class="trend-chip ${Number(hero.delta) >= 0 ? 'up' : 'down'}">${Number(hero.delta) >= 0 ? '+' : ''}${hero.delta}%</span>
                <span class="muted" style="font-size:12px">今日奖励 +${fmt(t.bonus)}</span>
              </div>
            </div>
            <div class="seg" id="pts-hero-seg">
              <button type="button" class="${!is30 ? 'on' : ''}" data-pts-hrange="7D">近 7 天</button>
              <button type="button" class="${is30 ? 'on' : ''}" data-pts-hrange="30D">近 30 天</button>
            </div>
          </div>
          <div id="pts-hero-chart-box">${interactiveLineChart({ values: hero.values, labels: hero.labels, color: '#3fb97a', unit: ' 分', w: 620, h: 170 })}</div>
          <div class="chart-axis" id="pts-hero-axis">${hero.labels.map(l => `<span>${esc(l)}</span>`).join('')}</div>
        </section>

        <section class="panel stagger" style="--i:1;padding:20px 22px;display:flex;flex-direction:column;justify-content:space-between;gap:14px">
          <div>
            <div class="card-head" style="margin-bottom:12px">
              <h3>积分包时间分布</h3>
              <span class="muted" style="font-size:12px">仅统计生效包</span>
            </div>
            <div class="stacked-meter" style="height:10px">
              <span class="sm-seg" style="width:${(expUrgent / expSum * 100).toFixed(1)}%;background:var(--err)"></span>
              <span class="sm-seg" style="width:${(expSoon / expSum * 100).toFixed(1)}%;background:var(--warn)"></span>
              <span class="sm-seg" style="width:${(expSafe / expSum * 100).toFixed(1)}%;background:var(--accent)"></span>
            </div>
            <div class="kv-list" style="margin-top:14px">
              <div class="kv-row"><span>≤ 3 天紧急到期</span><b class="red">${fmt(expUrgent)}</b></div>
              <div class="kv-row"><span>4 – 7 天即将到期</span><b class="amber">${fmt(expSoon)}</b></div>
              <div class="kv-row"><span>&gt; 7 天安全余额</span><b class="green">${fmt(expSafe)}</b></div>
            </div>
          </div>
          <div style="display:flex;justify-content:space-between;font-size:12px;color:var(--muted);padding-top:10px;border-top:1px solid var(--border)">
            <span>已校准 <b class="mono" style="color:var(--ink)">${state.accounts.length - t.unknown}</b> 个</span>
            <span>生效包 <b class="mono green">${PACKAGES.flat().filter(p => Number(p.remain || 0) > 0).length}</b> 个</span>
          </div>
        </section>
      </div>

      <div class="pts-card-grid" id="pts-card-grid-host">${cardsHtml}</div>
    `;
    positionSegments($('view-pie'));
    animateCountUps($('view-pie'));
    bindInteractiveCharts($('view-pie'));
    if (is30 && (!Array.isArray(state.creditHistory['30D']) || state.creditHistory['30D'].length < 2) && window.WB_BRIDGE?.isLive && !state._fetching30d) {
      state._fetching30d = true;
      window.WB_BRIDGE.getCreditHistory('30D').then(res => {
        if (Array.isArray(res?.points) && res.points.length >= 2) {
          state.creditHistory['30D'] = res.points;
          if (state.page === 'pie' && state.ptsHeroRange === '30D') {
            // 原位更新曲线，避免整页重绘再次触发 .entering/.stagger 第二轮动画
            const h30 = getPtsHeroData('30D');
            const box = $('pts-hero-chart-box'), dEl = $('pts-hero-delta'), ax = $('pts-hero-axis');
            if (dEl) {
              dEl.className = `trend-chip ${Number(h30.delta) >= 0 ? 'up' : 'down'}`;
              dEl.textContent = `${Number(h30.delta) >= 0 ? '+' : ''}${h30.delta}%`;
            }
            if (box) morphInteractiveLineChart(box, { values: h30.values, labels: h30.labels, color: '#3fb97a', unit: ' 分', w: 620, h: 170 });
            if (ax) ax.innerHTML = h30.labels.map(l => `<span>${esc(l)}</span>`).join('');
          }
        }
      }).catch(() => {}).finally(() => { state._fetching30d = false; });
    }
  }

  function resolveUsageTimeLabels(range, len) {
    if (!len || len <= 0) return { hourLabels: [], axisLabels: [] };
    const is6 = range === '6H';
    const set = USAGE_SETS[range] || USAGE_SETS['24H'] || {};
    const curH = new Date(Date.now() + 8 * 3600000).getUTCHours();
    const hourLabels = (Array.isArray(set.hour_labels) && set.hour_labels.length === len)
      ? set.hour_labels
      : Array.from({ length: len }, (_, i) => `${String((curH + 24 - ((len - 1 - i) % 24)) % 24).padStart(2, '0')}:00`);
    let axisLabels;
    if (is6 || len <= 6) {
      axisLabels = hourLabels;
    } else if (Array.isArray(set.labels) && set.labels.length === 6 && set.labels[5] === hourLabels[len - 1]) {
      axisLabels = set.labels;
    } else {
      const idxs = len === 24
        ? [0, 5, 9, 14, 18, 23]
        : Array.from({ length: 6 }, (_, k) => Math.round(k * (len - 1) / 5));
      axisLabels = idxs.map(i => hourLabels[i]);
    }
    return { hourLabels, axisLabels };
  }

  function renderUsage(inPlace = false) {
    const set = USAGE_SETS[state.usageRange] || USAGE_SETS['24H'];
    const safeReq = Math.max(1, set.req || 0);
    const succRate = set.req > 0 ? (set.ok / safeReq * 100) : 0;
    const is24 = state.usageRange === '24H';
    const tokSeries = Array.isArray(set.token_trend) && set.token_trend.length ? set.token_trend : (set.trend || []);
    const { hourLabels: tLabels, axisLabels } = resolveUsageTimeLabels(state.usageRange, tokSeries.length);
    const allModels = Array.isArray(set.models) ? set.models.slice() : [];
    const top5Models = allModels.slice().sort((a, b) => (b.req || 0) - (a.req || 0)).slice(0, 5);
    const sortKey = state.usageSort === 'req' ? 'req' : 'tokens';
    const sortedModels = allModels.sort((a, b) => {
      const av = sortKey === 'req' ? Number(a.req || 0) : Number(a.tokens_raw || 0);
      const bv = sortKey === 'req' ? Number(b.req || 0) : Number(b.tokens_raw || 0);
      if (av !== bv) return bv - av;
      return Number(b.req || 0) - Number(a.req || 0);
    });
    const todayTokText = set.today_tokens || fmtTok(allModels.reduce((s, m) => s + Number(m.tokens_raw || 0), 0));
    const top5Denom = Math.max(1, top5Models.reduce((s, m) => s + Number(m.req || 0), 0));

    const bodyHtml = `
      <div class="kpi-grid">
        <div class="panel spotlight kpi-card ${inPlace ? 'morph-item' : 'stagger'}" style="--i:0"><div class="kpi-label">请求总数</div><div class="kpi-val" data-count-to="${set.req}">${fmt(set.req)}</div></div>
        <div class="panel spotlight kpi-card ${inPlace ? 'morph-item' : 'stagger'}" style="--i:1"><div class="kpi-label">成功率</div><div class="kpi-val green"><span data-count-to="${succRate.toFixed(1)}" data-count-dec="1">${succRate.toFixed(1)}</span><small>%</small></div></div>
        <div class="panel spotlight kpi-card ${inPlace ? 'morph-item' : 'stagger'}" style="--i:2"><div class="kpi-label">失败请求</div><div class="kpi-val red" data-count-to="${set.fail}">${set.fail}</div></div>
        <div class="panel spotlight kpi-card ${inPlace ? 'morph-item' : 'stagger'}" style="--i:3"><div class="kpi-label">今日用量</div><div class="kpi-val sky">${esc(todayTokText)}</div></div>
      </div>

      <div class="usage-main">
        <section class="panel spotlight chart-card ${inPlace ? '' : 'stagger'}" style="--i:4">
          <div class="card-head"><h3>Token 消耗趋势</h3><span class="mono muted" id="usage-range-hint" style="font-size:12px">${is24 ? '24 小时 · 6 段坐标' : '近 6 小时'}</span></div>
          <div id="usage-trend-chart-box">${interactiveLineChart({ values: tokSeries, labels: tLabels, color: '#3fb97a', unit: ' Token', w: 660, h: 175, yMinZero: true })}</div>
          <div class="chart-axis" id="usage-trend-axis">${axisLabels.map(l => `<span>${esc(l)}</span>`).join('')}</div>
        </section>
        <section class="panel spotlight chart-card ${inPlace ? '' : 'stagger'}" style="--i:5">
          <div class="card-head"><h3>模型占比</h3><span class="muted" style="font-size:12px">前 5</span></div>
          <div class="stacked-meter" id="usage-top5-meter" style="margin-bottom:14px">
            ${top5Models.map(m => `<span class="sm-seg" style="width:${(Number(m.req || 0) / top5Denom * 100).toFixed(1)}%;background:${safeColor(m.color)}" data-tip="${esc(m.name)} · ${Number(m.req || 0)} 次"></span>`).join('')}
          </div>
          <div id="usage-top5-list" style="display:grid;gap:6px">
            ${top5Models.map(m => {
              const pct = (Number(m.req || 0) / top5Denom * 100).toFixed(1);
              return `<button type="button" class="rank-item" data-usage-model="${esc(m.id)}">
                <div style="display:flex;justify-content:space-between;align-items:center;gap:10px;font-size:13px;min-width:0"><span class="rank-label"><i style="display:inline-block;width:7px;height:7px;border-radius:50%;background:${safeColor(m.color)};flex:none"></i><span class="rank-name fade-trunc">${esc(m.name)}</span></span><span class="mono muted" style="flex:none;white-space:nowrap">${pct}%</span></div>
              </button>`;
            }).join('') || '<div class="muted" style="padding:18px 0;text-align:center;font-size:12px">暂无模型请求</div>'}
          </div>
        </section>
      </div>

      <section class="panel ${inPlace ? '' : 'stagger'}" style="--i:6">
        <div class="data-table-wrap"><table class="data-table">
          <thead>
            <tr>
              <th>模型</th>
              <th class="sort-col" data-usage-sort="tokens">消耗 Token</th>
              <th>成功率</th>
              <th class="sort-col" data-usage-sort="req">请求数</th>
              <th>估算积分</th>
              <th>首字延迟</th>
            </tr>
          </thead>
          <tbody id="usage-model-tbody">
            ${sortedModels.length ? sortedModels.map(m => `
              <tr data-usage-model="${esc(m.id)}">
                <td><b class="fade-trunc">${esc(m.name)}</b></td>
                <td class="mono ${sortKey === 'tokens' ? 'sort-col-active' : 'muted'}">${esc(fmtTok(m.tokens_raw || 0))}</td>
                <td class="mono green">${Number(m.rate || 0).toFixed(1)}%</td>
                <td class="mono ${sortKey === 'req' ? 'sort-col-active' : 'muted'}">${m.req}</td>
                <td class="mono">${(m.points_estimated || (Number(m.points || 0) <= 0 && Number(m.tokens_raw || 0) > 0)) ? '≈' : ''}${fmtPts(m.points)}</td>
                <td class="mono muted">${m.ttft ? m.ttft + ' ms' : '—'}</td>
              </tr>
            `).join('') : '<tr><td colspan="6" class="muted" style="text-align:center;padding:24px 0">暂无模型用量记录</td></tr>'}
          </tbody>
        </table></div>
      </section>
    `;
    if (inPlace && $('usage-trend-chart-box')) {
      $('view-bar').querySelectorAll('[data-usage-range]').forEach(b => b.classList.toggle('on', b.dataset.usageRange === state.usageRange));
      positionSegments($('view-bar'));
      if ($('usage-range-hint')) $('usage-range-hint').textContent = is24 ? '24 小时 · 6 段坐标' : '近 6 小时';
      morphInteractiveLineChart($('usage-trend-chart-box'), { values: tokSeries, labels: tLabels, color: '#3fb97a', unit: ' Token', w: 660, h: 175, yMinZero: true });
      if ($('usage-trend-axis')) $('usage-trend-axis').innerHTML = axisLabels.map(l => `<span>${esc(l)}</span>`).join('');
      const kpis = $('usage-body-host')?.querySelectorAll('.kpi-val');
      if (kpis && kpis.length >= 4) {
        kpis[0].dataset.countTo = String(set.req); kpis[0].textContent = fmt(set.req);
        const sSpan = kpis[1].querySelector('[data-count-to]');
        if (sSpan) { sSpan.dataset.countTo = succRate.toFixed(1); sSpan.textContent = succRate.toFixed(1); }
        kpis[2].dataset.countTo = String(set.fail); kpis[2].textContent = String(set.fail);
        kpis[3].textContent = todayTokText;
      }
      const meterEl = $('usage-top5-meter');
      if (meterEl) {
        const curSegs = [...meterEl.querySelectorAll('.sm-seg')];
        if (curSegs.length === top5Models.length && top5Models.length > 0) {
          top5Models.forEach((m, idx) => {
            curSegs[idx].style.width = `${(Number(m.req || 0) / top5Denom * 100).toFixed(1)}%`;
            curSegs[idx].style.background = safeColor(m.color);
            curSegs[idx].dataset.tip = `${m.name} · ${Number(m.req || 0)} 次`;
          });
        } else {
          meterEl.innerHTML = top5Models.map(m => `<span class="sm-seg" style="width:${(Number(m.req || 0) / top5Denom * 100).toFixed(1)}%;background:${safeColor(m.color)}" data-tip="${esc(m.name)} · ${Number(m.req || 0)} 次"></span>`).join('');
        }
      }
      const top5Html = top5Models.map(m => {
        const pct = (Number(m.req || 0) / top5Denom * 100).toFixed(1);
        return `<button type="button" class="rank-item" data-usage-model="${esc(m.id)}">
          <div style="display:flex;justify-content:space-between;align-items:center;gap:10px;font-size:13px;min-width:0"><span class="rank-label"><i style="display:inline-block;width:7px;height:7px;border-radius:50%;background:${safeColor(m.color)};flex:none"></i><span class="rank-name fade-trunc">${esc(m.name)}</span></span><span class="mono muted" style="flex:none;white-space:nowrap">${pct}%</span></div>
        </button>`;
      }).join('') || '<div class="muted" style="padding:18px 0;text-align:center;font-size:12px">暂无模型请求</div>';
      if ($('usage-top5-list')) flipReorderGrid($('usage-top5-list'), '.rank-item[data-usage-model]', 'data-usage-model', top5Html, false);
      const tbodyHtml = sortedModels.length ? sortedModels.map(m => `
        <tr data-usage-model="${esc(m.id)}">
          <td><b class="fade-trunc">${esc(m.name)}</b></td>
          <td class="mono ${sortKey === 'tokens' ? 'sort-col-active' : 'muted'}">${esc(fmtTok(m.tokens_raw || 0))}</td>
          <td class="mono green">${Number(m.rate || 0).toFixed(1)}%</td>
          <td class="mono ${sortKey === 'req' ? 'sort-col-active' : 'muted'}">${m.req}</td>
          <td class="mono">${(m.points_estimated || (Number(m.points || 0) <= 0 && Number(m.tokens_raw || 0) > 0)) ? '≈' : ''}${fmtPts(m.points)}</td>
          <td class="mono muted">${m.ttft ? m.ttft + ' ms' : '—'}</td>
        </tr>
      `).join('') : '<tr><td colspan="6" class="muted" style="text-align:center;padding:24px 0">暂无模型用量记录</td></tr>';
      if ($('usage-model-tbody')) flipReorderTableRows($('usage-model-tbody'), 'data-usage-model', tbodyHtml);
      animateCountUps($('usage-body-host'));
      refreshOverflowFades($('usage-body-host'));
      return;
    }
    $('view-bar').innerHTML = `
      <div class="page-head">
        <h1>积分用量</h1>
        <div class="head-actions">
          <div class="seg">
            <button type="button" class="${state.usageRange === '6H' ? 'on' : ''}" data-usage-range="6H">6 小时</button>
            <button type="button" class="${state.usageRange === '24H' ? 'on' : ''}" data-usage-range="24H">24 小时</button>
          </div>
          <button class="btn btn-refresh" data-action="refresh-usage">${icon('reset', 14)}<span>刷新</span></button>
        </div>
      </div>
      <div id="usage-body-host">${bodyHtml}</div>
    `;
    positionSegments($('view-bar'));
    bindInteractiveCharts($('view-bar'));
    animateCountUps($('view-bar'));
  }

  const LOG_PAGE_SIZE = 25;

  const parseDailyExtraMap = e => {
    const map = {};
    if (Array.isArray(e?.extra)) {
      e.extra.forEach(([k, v]) => { map[String(k)] = String(v ?? ''); });
    }
    return map;
  };
  const todayCstDayStr = () => new Date(Date.now() + 8 * 3600000).toISOString().slice(0, 10);

  function renderLogs(listOnly = false, silent = false, animKind = '') {
    lastLogSig = computeLogSig();
    const shown = LOGS.map((e, idx) => ({ e, idx })).filter(({ e }) => {
      // 置顶日志独立于分类之外，不归属正常/告警/异常任意子筛选；非置顶 s0/s3/s4/s5 均属 INFO（正常）
      if (state.logFilter !== 'all' && e.pinned) return false;
      if (state.logFilter === 'ok' && (e.tone === 's1' || e.tone === 's2')) return false;
      if (state.logFilter === 'warn' && e.tone !== 's2') return false;
      if (state.logFilter === 'err' && e.tone !== 's1') return false;
      return true;
    });
    const totalPages = Math.max(1, Math.ceil(shown.length / LOG_PAGE_SIZE));
    state.logPage = Math.max(1, Math.min(totalPages, Number(state.logPage || 1)));
    const pageStart = (state.logPage - 1) * LOG_PAGE_SIZE;
    const pageSlice = shown.slice(pageStart, pageStart + LOG_PAGE_SIZE);
    const rowsHtml = pageSlice.map(({ e, idx }) => {
      if (e.pinned) {
        const meta = parseDailyExtraMap(e);
        const dayLabel = meta['自然日'] || String(e.id || '').replace(/^auto-daily-/, '');
        const okN = Number(meta['完成'] ?? 0);
        const skipN = Number(meta['跳过'] ?? 0);
        const failN = Number(meta['失败'] ?? 0);
        const waitN = Number(meta['待回收'] ?? 0);
        const isoN = Number(meta['隔离'] ?? 0);
        const bonusTxt = meta['今日收益'] || '+0';
        const bonusPos = Number(String(bonusTxt).replace(/[^0-9.-]/g, '')) > 0;
        const chips = [
          `<span class="lp-chip is-ok">成 ${okN}</span>`,
          `<span class="lp-chip is-skip">跳 ${skipN}</span>`,
          `<span class="lp-chip ${failN > 0 ? 'is-err' : 'is-dim'}">败 ${failN}</span>`,
          waitN > 0 ? `<span class="lp-chip is-wait">待回收 ${waitN}</span>` : '',
          isoN > 0 ? `<span class="lp-chip is-iso">隔离 ${isoN}</span>` : '',
          bonusPos ? `<span class="lp-chip is-ok">${esc(bonusTxt)} 分</span>` : ''
        ].filter(Boolean).join('');
        return `
          <button type="button" class="log-row ${safeTone(e.tone)} is-pinned" data-log-idx="${idx}">
            <time class="mono muted">${esc(e.time)}</time>
            <span class="log-pin-tag">置顶</span>
            <span class="log-pin-body">
              <span class="log-pin-title">${esc(dayLabel ? `每日汇总 · ${dayLabel}` : e.msg)}</span>
              <span class="log-pin-chips">${chips}</span>
            </span>
            ${pill(e.status, e.tone)}
          </button>
        `;
      }
      return `
        <button type="button" class="log-row ${safeTone(e.tone)}" data-log-idx="${idx}">
          <time class="mono muted">${esc(e.time)}</time>
          <span class="log-type">${esc(e.type)}</span>
          <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(e.msg)}</span>
          ${pill(e.status, e.tone)}
        </button>
      `;
    }).join('') || `<div style="padding:40px;text-align:center;color:var(--muted)">暂无日志记录</div>`;

    const pagerHtml = `
      <button type="button" class="pager-btn" data-log-page="prev"${state.logPage <= 1 ? ' disabled' : ''}>上一页</button>
      <span class="mono" style="color:var(--ink)">${state.logPage} / ${totalPages}</span>
      <button type="button" class="pager-btn" data-log-page="next"${state.logPage >= totalPages ? ' disabled' : ''}>下一页</button>
    `;

    if (listOnly && $('logs-list-host')) {
      const host = $('logs-list-host');
      const clearLogGhosts = () => {
        host.querySelectorAll('[data-log-ghost="1"]').forEach(g => g.remove());
        host.style.minHeight = '';
        host.querySelectorAll('.log-row').forEach(r => {
          if (r._logAnim) { try { r._logAnim.cancel(); } catch {} r._logAnim = null; }
          if (r._flipAnim) { try { r._flipAnim.cancel(); } catch {} r._flipAnim = null; }
        });
      };
      if ((animKind === 'filter' || animKind === 'page-next' || animKind === 'page-prev') && !silent && !reducedMotion()) {
        clearLogGhosts();
        const prevH = host.offsetHeight;
        const prevEls = [...host.querySelectorAll('.log-row[data-log-idx]')];
        const prevMeta = prevEls.map(el => ({
          k: el.getAttribute('data-log-idx'),
          top: el.offsetTop,
          height: el.offsetHeight,
          html: el.outerHTML
        }));
        const prevTopMap = new Map(prevMeta.map(m => [m.k, m.top]));
        host.innerHTML = rowsHtml;
        if (prevH > host.offsetHeight) host.style.minHeight = `${prevH}px`;
        const newEls = [...host.querySelectorAll('.log-row[data-log-idx]')];
        const nextKeySet = new Set(newEls.map(el => el.getAttribute('data-log-idx')));

        const ghostLayer = document.createElement('div');
        ghostLayer.className = animKind === 'filter' ? 'log-ghost-layer' : 'log-ghost-layer is-top';
        ghostLayer.setAttribute('data-log-ghost', '1');
        let maxExitMs = 0;

        if (animKind === 'filter') {
          const exiting = prevMeta.filter(m => !nextKeySet.has(m.k));
          exiting.forEach(m => {
            const w = document.createElement('div');
            w.innerHTML = m.html.trim();
            const gEl = w.firstElementChild;
            if (!gEl) return;
            gEl.style.top = `${m.top}px`;
            gEl.style.height = `${m.height}px`;
            ghostLayer.appendChild(gEl);
            const dur = 280;
            maxExitMs = Math.max(maxExitMs, dur);
            if (typeof gEl.animate === 'function') {
              gEl.animate(
                [
                  { transform: 'translate3d(0, 0, 0)', opacity: 1 },
                  { transform: 'translate3d(0, 46px, 0)', opacity: 0 }
                ],
                { duration: dur, easing: 'cubic-bezier(0.32, 0, 0.67, 0)', fill: 'forwards' }
              );
            }
          });
          if (ghostLayer.children.length) host.appendChild(ghostLayer);
          newEls.forEach(el => {
            if (typeof el.animate !== 'function') return;
            const k = el.getAttribute('data-log-idx');
            if (prevTopMap.has(k)) {
              const dy = prevTopMap.get(k) - el.offsetTop;
              if (Math.abs(dy) > 0.5) {
                el._logAnim = el.animate(
                  [
                    { transform: `translate3d(0, ${dy.toFixed(1)}px, 0)` },
                    { transform: 'translate3d(0, 0, 0)' }
                  ],
                  { duration: 320, easing: 'cubic-bezier(0.22, 1, 0.36, 1)' }
                );
                el._logAnim.onfinish = () => { el._logAnim = null; };
                el._logAnim.oncancel = () => { el._logAnim = null; };
              }
            } else {
              el._logAnim = el.animate(
                [
                  { transform: 'translate3d(0, 32px, 0)' },
                  { transform: 'translate3d(0, 0, 0)' }
                ],
                { duration: 320, easing: 'cubic-bezier(0.22, 1, 0.36, 1)' }
              );
              el._logAnim.onfinish = () => { el._logAnim = null; };
              el._logAnim.oncancel = () => { el._logAnim = null; };
            }
          });
        } else {
          const isNext = animKind === 'page-next';
          const rowDur = 230;
          const stepOut = prevMeta.length > 1 ? Math.min(16, 220 / (prevMeta.length - 1)) : 0;
          const stepIn = newEls.length > 1 ? Math.min(16, 220 / (newEls.length - 1)) : 0;
          // 顶部抽走到仅剩约 1/3 时，下一页按同向顺序滑入；全程保持全黑底色与 opacity:1，绝不泛灰闪烁
          const enterBase = Math.round(rowDur * 0.66);
          const outX = isNext ? '-102%' : '102%';
          const inX = isNext ? '102%' : '-102%';

          prevMeta.forEach((m, i) => {
            const w = document.createElement('div');
            w.innerHTML = m.html.trim();
            const gEl = w.firstElementChild;
            if (!gEl) return;
            gEl.style.top = `${m.top}px`;
            gEl.style.height = `${m.height}px`;
            ghostLayer.appendChild(gEl);
            const delay = Math.round((isNext ? i : (prevMeta.length - 1 - i)) * stepOut);
            maxExitMs = Math.max(maxExitMs, delay + rowDur);
            if (typeof gEl.animate === 'function') {
              gEl.animate(
                [
                  { transform: 'translate3d(0, 0, 0)' },
                  { transform: `translate3d(${outX}, 0, 0)` }
                ],
                { duration: rowDur, delay, easing: 'cubic-bezier(0.32, 0, 0.67, 0)', fill: 'forwards' }
              );
            }
          });
          if (ghostLayer.children.length) host.appendChild(ghostLayer);
          newEls.forEach((el, i) => {
            if (typeof el.animate !== 'function') return;
            const delay = Math.round(enterBase + (isNext ? i : (newEls.length - 1 - i)) * stepIn);
            maxExitMs = Math.max(maxExitMs, delay + rowDur);
            el._logAnim = el.animate(
              [
                { transform: `translate3d(${inX}, 0, 0)` },
                { transform: 'translate3d(0, 0, 0)' }
              ],
              { duration: rowDur, delay, easing: 'cubic-bezier(0.22, 1, 0.36, 1)', fill: 'backwards' }
            );
            el._logAnim.onfinish = () => { el._logAnim = null; };
            el._logAnim.oncancel = () => { el._logAnim = null; };
          });
        }
        if (ghostLayer.isConnected) {
          setTimeout(() => {
            if (ghostLayer.isConnected) ghostLayer.remove();
            if (host.isConnected && !host.querySelector('[data-log-ghost="1"]')) host.style.minHeight = '';
          }, maxExitMs + 60);
        } else {
          host.style.minHeight = '';
        }
      } else {
        clearLogGhosts();
        flipReorderGrid(host, '.log-row[data-log-idx]', 'data-log-idx', rowsHtml, silent);
      }
      if ($('logs-count-chip')) $('logs-count-chip').textContent = `${shown.length} 条`;
      if ($('logs-pager')) $('logs-pager').innerHTML = pagerHtml;
      $('view-logs').querySelectorAll('[data-log-filter]').forEach(b => b.classList.toggle('on', b.dataset.logFilter === state.logFilter));
      positionSegments($('view-logs'));
      return;
    }
    $('view-logs').innerHTML = `
      <div class="page-head">
        <h1>日志记录 <span class="count-chip" id="logs-count-chip">${shown.length} 条</span></h1>
        <div class="head-actions">
          <button class="btn" data-action="download-logs">${icon('download', 14)}下载日志</button>
          <button class="btn btn-refresh" data-action="refresh-logs">${icon('reset', 14)}<span>刷新</span></button>
        </div>
      </div>
      <div class="logs-toolbar">
        <div class="seg" id="logs-filter-seg">
          <button type="button" class="${state.logFilter === 'all' ? 'on' : ''}" data-log-filter="all">全部</button>
          <button type="button" class="${state.logFilter === 'ok' ? 'on' : ''}" data-log-filter="ok">正常</button>
          <button type="button" class="${state.logFilter === 'warn' ? 'on' : ''}" data-log-filter="warn">告警</button>
          <button type="button" class="${state.logFilter === 'err' ? 'on' : ''}" data-log-filter="err">异常</button>
        </div>
        <div class="logs-pager" id="logs-pager">${pagerHtml}</div>
      </div>
      <section class="panel" id="logs-list-host">${rowsHtml}</section>
    `;
    positionSegments($('view-logs'));
  }

  const INF_SVG = '<svg class="inf-svg" viewBox="0 0 46 22" aria-label="无限"><path d="M13 5C8 5 5 8 5 11C5 14 8 17 13 17C19 17 25 5 33 5C38 5 41 8 41 11C41 14 38 17 33 17C27 17 21 5 13 5Z"/></svg>';

  const THINK_FALLBACK_STOPS = [
    { key: 'auto', zh: '默认', tick: 'auto' },
    { key: 'low', zh: '低', tick: 'low' },
    { key: 'medium', zh: '中', tick: 'med' },
    { key: 'high', zh: '高', tick: 'high' },
    { key: 'xhigh', zh: '超高', tick: 'xhigh' },
    { key: 'max', zh: '最高', tick: 'max' }
  ];
  const normThinkFallback = raw => {
    const k = String(raw || '').trim().toLowerCase();
    if (k === 'default') return 'auto';
    return THINK_FALLBACK_STOPS.some(s => s.key === k) ? k : 'max';
  };
  function syncThinkFallbackUi(idx, animate = false) {
    const safeIdx = Math.min(THINK_FALLBACK_STOPS.length - 1, Math.max(0, Math.round(Number(idx) || 0)));
    const stop = THINK_FALLBACK_STOPS[safeIdx];
    state.settings.invalidThinkingFallback = stop.key;
    const rng = $('s-think-fb-rng');
    if (rng) {
      rng.value = String(safeIdx);
      rng.style.setProperty('--pct', ((safeIdx / (THINK_FALLBACK_STOPS.length - 1)) * 100).toFixed(1) + '%');
    }
    const disp = $('s-think-fb-disp');
    if (disp) {
      disp.innerHTML = `${esc(stop.key)} <small>${esc(stop.zh)}</small>`;
      if (animate) {
        disp.classList.remove('is-tick');
        void disp.offsetWidth;
        disp.classList.add('is-tick');
      }
    }
    document.querySelectorAll('[data-action="set-think-fb"]').forEach(btn => {
      btn.classList.toggle('on', Number(btn.dataset.val) === safeIdx);
    });
  }

  function renderRoutePolicyStack(s, page) {
    const concStrat = String(s.concurrencyStrategy || '').trim().toLowerCase() === 'sticky' ? 'sticky' : 'spread';
    const rp = page === 1 ? 1 : 0;
    return `
      <div class="rp-stack" id="route-policy-stack">
        <div class="rp-pane is-prev-dir${rp === 0 ? ' on' : ''}" data-rp-pane="0" aria-hidden="${rp === 0 ? 'false' : 'true'}">
          <div style="display:grid;gap:8px">
            <div class="toggle-row"><div><b class="tip-label" style="font-size:14px" data-tip="导入新账号时自动绑定延迟最低的空闲可用节点（1:1 独占，跳过超时与已占用节点）；节点不足时保持未绑定冷却状态，不重复分配。">自动分配节点</b></div><button type="button" role="switch" aria-checked="${!!s.autoAssignNode}" class="switch-ui" data-toggle-setting="autoAssignNode"><i></i></button></div>
            <div class="toggle-row"><div><b class="tip-label" style="font-size:14px" data-tip="当思考链耗尽输出预算导致正文为空时，自动关闭思考模式并触发一次单次救援重试。非必要请勿开启">思考链截断救援</b></div><button type="button" role="switch" aria-checked="${s.starvedRescue !== false}" class="switch-ui" data-toggle-setting="starvedRescue"><i></i></button></div>
            <div class="toggle-row"><div><b style="font-size:14px">运行日志记录</b></div><button type="button" role="switch" aria-checked="${s.logging_enabled !== false}" class="switch-ui" data-toggle-setting="logging_enabled"><i></i></button></div>
          </div>
        </div>
        <div class="rp-pane${rp === 1 ? ' on' : ''}" data-rp-pane="1" aria-hidden="${rp === 1 ? 'false' : 'true'}">
          <div class="conc-panel">
            <div class="conc-panel-head">
              <b class="tip-label" style="font-size:13.5px" data-tip="均衡：同会话并发优先分散到空闲账号（单轮仍走粘性保缓存）；缓存：同会话并发优先叠满原粘性账号（最高 3 并发）再溢出。">并发策略</b>
            </div>
            <div class="conc-choice-grid" role="radiogroup" aria-label="并发策略">
              <button type="button" role="radio" aria-checked="${concStrat !== 'sticky'}" class="conc-choice${concStrat !== 'sticky' ? ' on' : ''}" data-conc-strategy="spread">
                <div class="conc-choice-top"><b>均衡优先</b><span class="conc-radio" aria-hidden="true"></span></div>
                <div class="conc-choice-desc"><span>并发打散到空闲账号</span><span>单轮仍走粘性保缓存</span></div>
              </button>
              <button type="button" role="radio" aria-checked="${concStrat === 'sticky'}" class="conc-choice${concStrat === 'sticky' ? ' on' : ''}" data-conc-strategy="sticky">
                <div class="conc-choice-top"><b>缓存优先</b><span class="conc-radio" aria-hidden="true"></span></div>
                <div class="conc-choice-desc"><span>同会话叠满 3 并发</span><span>最大化并行缓存命中</span></div>
              </button>
            </div>
          </div>
        </div>
      </div>
    `;
  }

  function renderSettings(dir = '') {
    const s = state.settings;
    const hideSearch = !!state.settings.lockSearchInputs;
    const root = $('view-settings');
    if (!root.querySelector('.settings-subnav')) {
      root.innerHTML = `
        <div class="page-head" style="margin-bottom:10px">
          <div><h1>系统设置</h1></div>
          <div class="head-actions" id="settings-head-actions"></div>
        </div>
        <div class="settings-subnav" role="tablist">
          <button type="button" class="subnav-btn" data-set-tab="basic">常规设置</button>
          <button type="button" class="subnav-btn" data-set-tab="mobile">移动配对</button>
          <span class="subnav-bar"></span>
        </div>
        <div id="settings-panel-host"></div>
      `;
    }
    if (state.settingsTab !== 'basic' && state.settingsTab !== 'mobile') state.settingsTab = 'basic';
    const headActs = $('settings-head-actions');
    if (headActs) {
      headActs.innerHTML = state.settingsTab === 'basic'
        ? `<button type="button" class="btn-primary" id="save-settings-btn" data-action="save-all-settings">${state.settingsDirty ? '保存设置 · 未保存' : '保存设置'}</button>`
        : '';
    }
    root.querySelectorAll('.subnav-btn').forEach(b => b.classList.toggle('on', b.dataset.setTab === state.settingsTab));
    let content = '';
    if (state.settingsTab === 'basic') {
      const tiles = [
        { id: 's-body', key: 'maxBodyMb', label: '请求体上限', tip: '单次推理请求允许的最大 HTTP 请求体体积，拉至最右端（或输入 0）表示不限制。', unit: 'MB', min: 1, max: 128, inputMax: 1024, step: 1, noInf: false },
        { id: 's-con', key: 'maxConcurrent', label: '最大并发流', tip: '网关同时转发至上游的流式推理连接上限，拉至最右端（或输入 0）表示不限制。', unit: '个', min: 1, max: 64, inputMax: 512, step: 1, noInf: false },
        { id: 's-disk', key: 'minDiskFreeGb', label: '磁盘最低预留', tip: '当磁盘可用空间低于该值时，系统自动清理早期非置顶日志，并拒绝超过 256 KB 的大请求落盘（小请求仍走内存不受影响）。', unit: 'GB', min: 0.5, max: 50, inputMax: 512, step: 0.5, noInf: true },
        { id: 's-queue', key: 'queueTimeoutSec', label: '排队超时', tip: '仅在限制「最大并发流」且并发占满时生效，新请求排队等待的最大秒数（拉至最右端或输入 0 表示不限；最大并发流为不限时此项不触发）。', unit: '秒', min: 5, max: 120, inputMax: 3600, step: 1, noInf: false },
        { id: 's-sticky', key: 'stickySessionHours', label: '粘性会话时长', tip: '同一会话优先固定路由至同一账号的保持时长，设为 0 表示关闭粘性。', unit: '小时', min: 0, max: 24, step: 1, noInf: true },
        { id: 's-retry', key: 'autoFailoverRetries', label: '故障切换重试', tip: '上游返回可重试故障时，网关自动切换其他健康账号重试的次数上限（同请求去重不重复扫号）。', unit: '次', min: 0, max: 8, step: 1, noInf: true },
        { id: 's-busy-wait', key: 'queueBusyWaitSec', label: '6020排队等待', tip: '遇到上游 6020/6021/6022 容量排队时，单次请求累计同号退避等待的最大秒数（0 表示不等待；等待期间释放出口许可避免卡住同节点，但仍占用「最大并发流」槽位）。', unit: '秒', min: 0, max: 60, step: 5, noInf: true },
        { id: 's-jitter-min', key: 'egressJitterMinMs', label: '同号最小间隔', tip: '同一出口节点连续发包时的最小间隔（节点空闲首包始终 0 ms；设为 0 可关闭固定间隔）。', unit: 'ms', min: 0, max: 2000, step: 50, noInf: true },
        { id: 's-jitter-max', key: 'egressJitterExtraMaxMs', label: '随机抖动上限', tip: '在最小间隔基础上追加的随机延迟上限（默认 150 ms，与 250 ms 合计 250~400 ms；设为 0 关闭随机抖动）。', unit: 'ms', min: 0, max: 2000, step: 50, noInf: true },
        { id: 's-fail-cd', key: 'consecutiveFailThreshold', label: '连败冷却阈值', tip: '单账号在同号重试仍失败后，连续失败达到该次数才进入 5 分钟临时冷却；调大可减少节点偶发丢包导致的频繁换号。', unit: '次', min: 3, max: 10, step: 1, noInf: true },
        { id: 's-log-days', key: 'logRetentionDays', label: '日志保存时间', tip: '非置顶运行日志的自动留存天数，超出或磁盘低于最低预留时自动清理早期日志。', unit: '天', min: 1, max: 7, step: 1, noInf: true }
      ];
      content = `
        <div class="settings-stack">
          <div class="set-grid">
            <section class="panel set-card set-card-mid stagger" style="--i:0">
              <div class="set-card-head"><div><h3>配额保护与订阅</h3></div></div>
              <div class="form-grid">
                <label class="field"><div class="field-label"><span class="tip-label" data-tip="当账号已知余额低于该阈值时自动标记为低额保护，优先暂停普通推理消耗。">低额退池阈值</span></div><div class="input-wrap"><input id="s-threshold" data-set-input="1" type="number" min="0" autocomplete="off" data-lpignore="true" data-1p-ignore="true" value="${s.threshold}"></div></label>
                <label class="field"><div class="field-label"><span class="tip-label" data-tip="后台自动拉取并同步所有已配置代理订阅节点列表的间隔小时数。">订阅刷新周期（小时）</span></div><div class="input-wrap"><input id="s-refresh" data-set-input="1" type="number" min="1" autocomplete="off" data-lpignore="true" data-1p-ignore="true" value="${s.refreshHours}"></div></label>
              </div>
            </section>
            <section class="panel set-card stagger" style="--i:1">
              <div class="set-card-head"><div><h3>自动化维护</h3></div><span id="daily-status-pill">${pill(s.dailyTasks ? '已开启' : '已暂停', s.dailyTasks ? 's0' : 's4')}</span></div>
              <div class="toggle-row">
                <div><b style="font-size:14px">自动执行每日任务</b></div>
                <button type="button" role="switch" aria-checked="${s.dailyTasks}" class="switch-ui" data-action="toggle-daily"><i></i></button>
              </div>
              <div class="toggle-row" style="margin-top:8px">
                <div><b class="tip-label" style="font-size:14px" data-tip="开启后隐藏并移除账号池、账号出口与插件页面的搜索栏（防止 Chrome 等浏览器误自动填充），并清空当前搜索词；关闭后恢复。">禁用搜索栏（防自动填充）</b></div>
                <button type="button" role="switch" aria-checked="${hideSearch}" class="switch-ui" data-action="toggle-lock-search"><i></i></button>
              </div>
            </section>
          </div>
          <div class="set-grid">
            ${(() => {
              const rp = state.routePolicyPage === 1 ? 1 : 0;
              return `
            <section class="panel set-card stagger" style="--i:2">
              <div class="set-card-head">
                <div><h3>路由与自愈策略</h3></div>
                <div class="seg rp-tabs" id="route-policy-seg" role="tablist" aria-label="策略视图切换">
                  <button type="button" role="tab" aria-selected="${rp === 0}" class="${rp === 0 ? 'on' : ''}" data-route-page-to="0">基础策略</button>
                  <button type="button" role="tab" aria-selected="${rp === 1}" class="${rp === 1 ? 'on' : ''}" data-route-page-to="1">并发调度</button>
                </div>
              </div>
              ${renderRoutePolicyStack(s, rp)}
            </section>`;
            })()}
            ${(() => {
              const fbKey = normThinkFallback(s.invalidThinkingFallback);
              const fbIdx = Math.max(0, THINK_FALLBACK_STOPS.findIndex(x => x.key === fbKey));
              const fb = THINK_FALLBACK_STOPS[fbIdx];
              const fbPct = ((fbIdx / (THINK_FALLBACK_STOPS.length - 1)) * 100).toFixed(1);
              return `
            <section class="panel set-card think-fb-card stagger" id="s-think-fb-card" style="--i:3">
              <div class="limit-tile-top">
                <div class="limit-tile-title"><span class="tip-label" data-tip="当客户端传入无法识别的非关闭思考参数时，按此兜底档位向模型白名单向上取最接近支持档；设为 auto 时交由上游默认处理。">兜底思考程度</span></div>
              </div>
              <div class="limit-big-wrap">
                <div class="limit-big-val" id="s-think-fb-disp">${esc(fb.key)} <small>${esc(fb.zh)}</small></div>
              </div>
              <div class="think-fb-slider-wrap">
                <div class="ruler-slider-wrap">
                  <input class="range-slider" id="s-think-fb-rng" style="--pct:${fbPct}%" type="range" min="0" max="5" step="1" value="${fbIdx}" data-think-fb-range="1" aria-label="兜底思考程度">
                  <div class="ruler-ticks" aria-hidden="true">${'<span></span>'.repeat(11)}</div>
                </div>
                <div class="think-fb-ticks">
                  ${THINK_FALLBACK_STOPS.map((st, idx) => `<button type="button" class="think-tick${idx === fbIdx ? ' on' : ''}" style="--i:${idx}" data-action="set-think-fb" data-val="${idx}">${esc(st.tick)}</button>`).join('')}
                </div>
              </div>
            </section>`;
            })()}
          </div>
          ${(() => {
            const bm = ['wait_only', 'switch_only'].includes(String(s.queueBusyMode || '').toLowerCase()) ? String(s.queueBusyMode).toLowerCase() : 'wait_then_switch';
            return `
          <section class="panel set-card stagger" style="--i:4">
            <div class="set-card-head"><div><h3 class="tip-label" data-tip="仅作用于上游 6020/6021/6022/11134 容量排队错误；排队绝不冷却账号。">6020 排队处理模式</h3></div></div>
            <div class="conc-choice-grid cols-3" role="radiogroup" aria-label="6020 排队处理模式">
              <button type="button" role="radio" aria-checked="${bm === 'wait_then_switch'}" class="conc-choice${bm === 'wait_then_switch' ? ' on' : ''}" data-busy-mode="wait_then_switch">
                <div class="conc-choice-top"><b>先等后切</b><span class="conc-radio" aria-hidden="true"></span></div>
                <div class="conc-choice-desc"><span>先同号按预算退避等待</span><span>超时再有限换号保缓存</span></div>
              </button>
              <button type="button" role="radio" aria-checked="${bm === 'wait_only'}" class="conc-choice${bm === 'wait_only' ? ' on' : ''}" data-busy-mode="wait_only">
                <div class="conc-choice-top"><b>仅同号等待</b><span class="conc-radio" aria-hidden="true"></span></div>
                <div class="conc-choice-desc"><span>绝不因排队切换账号</span><span>最省缓存且绝不扫池</span></div>
              </button>
              <button type="button" role="radio" aria-checked="${bm === 'switch_only'}" class="conc-choice${bm === 'switch_only' ? ' on' : ''}" data-busy-mode="switch_only">
                <div class="conc-choice-top"><b>直接换号</b><span class="conc-radio" aria-hidden="true"></span></div>
                <div class="conc-choice-desc"><span>跳过等待立即切换</span><span>易掉缓存且多撞上游</span></div>
              </button>
            </div>
            <div class="tile-note" id="s-busy-conflict-note" style="margin-top:8px;min-height:1em;color:var(--s2)">${(() => { const w = Number.isFinite(Number(s.queueBusyWaitSec)) ? Number(s.queueBusyWaitSec) : 20; if (bm === 'wait_only' && w <= 0) return '冲突提示：当前为「仅同号等待」但等待预算为 0 秒，遇 6020 将直接返回 429。'; if (bm === 'switch_only' && w > 0) return `提示：当前为「直接换号」，已跳过等待，「6020排队等待（${w} 秒）」不会生效。`; return ''; })()}</div>
          </section>`;
          })()}
          <div class="limit-tile-grid">
            ${tiles.map((c, idx) => {
              const raw = Number(s[c.key]);
              const infVal = c.noInf ? c.max : c.max + c.step;
              const isInf = !c.noInf && (!isNaN(raw) && raw <= 0);
              const inpMax = c.inputMax || c.max;
              const inpVal = c.noInf
                ? Math.max(c.min, Math.min(inpMax, isNaN(raw) ? c.min : raw))
                : (isInf ? 0 : Math.max(c.min, Math.min(inpMax, raw)));
              const rngVal = c.noInf
                ? Math.max(c.min, Math.min(c.max, inpVal))
                : (isInf ? infVal : Math.max(c.min, Math.min(c.max, inpVal)));
              const pct = (((rngVal - c.min) / Math.max(0.001, infVal - c.min)) * 100).toFixed(1);
              return `
                <article class="panel limit-tile stagger ${isInf ? 'unlimited' : ''}" style="--i:${idx + 2}${c.full ? ';grid-column:1/-1' : ''}${c.id === 's-busy-wait' && String(s.queueBusyMode || '').toLowerCase() === 'switch_only' ? ';opacity:0.52' : ''}" data-limit-tile="${c.id}" data-unit="${c.unit}" data-min="${c.min}" data-max="${c.max}" data-input-max="${inpMax}" data-inf-val="${infVal}" data-no-inf="${c.noInf ? '1' : '0'}">
                  <div class="limit-tile-top">
                    <div class="limit-tile-title"><span class="tip-label" data-tip="${c.tip}">${c.label}</span></div>
                  </div>
                  <div class="limit-big-wrap">
                    <div class="limit-big-val" id="${c.id}-disp">${isInf ? INF_SVG : `${inpVal} <small>${c.unit}</small>`}</div>
                    <div class="limit-num-box">
                      <input id="${c.id}" type="number" min="${c.noInf ? c.min : 0}" max="${inpMax}" step="${c.step}" autocomplete="off" data-lpignore="true" data-1p-ignore="true" value="${inpVal}" data-limit-input="${c.id}" aria-label="${c.label}">
                    </div>
                  </div>
                  <div class="ruler-slider-wrap">
                    <input class="range-slider" id="${c.id}-rng" style="--pct:${pct}%" type="range" min="${c.min}" max="${infVal}" step="${c.step}" value="${rngVal}" data-limit-range="${c.id}">
                    <div class="ruler-ticks" aria-hidden="true">${'<span></span>'.repeat(11)}</div>
                  </div>
                  ${c.note ? `<div class="tile-note">${esc(c.note)}</div>` : ''}
                </article>
              `;
            }).join('')}
            ${(() => {
              const dp = state.demoteCardPage === 1 ? 1 : 0;
              const dCnt = Math.min(3, Math.max(1, Math.round(Number(s.midStreamDemoteThreshold ?? 2) || 2)));
              const dMin = Math.min(120, Math.max(5, Math.round(Number(s.midStreamDemoteMins ?? 30) || 30)));
              const cntPct = (((dCnt - 1) / 2) * 100).toFixed(1);
              const minPct = (((dMin - 5) / 115) * 100).toFixed(1);
              return `
                <article class="panel limit-tile demote-tile stagger" style="--i:${tiles.length + 2}">
                  <div class="demote-tile-head">
                    <div class="limit-tile-title"><span class="tip-label" data-tip="15 分钟内首帧后传输断流累计达到设定次数后，自动解绑粘性会话并对账号按设定时长降权（仅降低优先级，绝不冷却账号，到期自动恢复）。">断流降权</span></div>
                    <div class="seg rp-tabs" id="demote-card-seg" role="tablist" aria-label="断流降权参数切换">
                      <button type="button" role="tab" aria-selected="${dp === 0}" class="${dp === 0 ? 'on' : ''}" data-demote-page-to="0">触发次数</button>
                      <button type="button" role="tab" aria-selected="${dp === 1}" class="${dp === 1 ? 'on' : ''}" data-demote-page-to="1">降权时长</button>
                    </div>
                  </div>
                  <div class="rp-stack" id="demote-card-stack">
                    <div class="rp-pane is-prev-dir${dp === 0 ? ' on' : ''}" data-demote-pane="0" aria-hidden="${dp === 0 ? 'false' : 'true'}" data-limit-tile="s-demote-cnt" data-unit="次" data-min="1" data-max="3" data-input-max="3" data-inf-val="3" data-no-inf="1">
                      <div class="limit-big-wrap">
                        <div class="limit-big-val" id="s-demote-cnt-disp">${dCnt} <small>次</small></div>
                        <div class="limit-num-box">
                          <input id="s-demote-cnt" type="number" min="1" max="3" step="1" autocomplete="off" data-lpignore="true" data-1p-ignore="true" value="${dCnt}" data-limit-input="s-demote-cnt" aria-label="断流触发次数">
                        </div>
                      </div>
                      <div class="ruler-slider-wrap">
                        <input class="range-slider" id="s-demote-cnt-rng" style="--pct:${cntPct}%" type="range" min="1" max="3" step="1" value="${dCnt}" data-limit-range="s-demote-cnt">
                        <div class="ruler-ticks" aria-hidden="true">${'<span></span>'.repeat(11)}</div>
                      </div>
                    </div>
                    <div class="rp-pane${dp === 1 ? ' on' : ''}" data-demote-pane="1" aria-hidden="${dp === 1 ? 'false' : 'true'}" data-limit-tile="s-demote-min" data-unit="分钟" data-min="5" data-max="120" data-input-max="120" data-inf-val="120" data-no-inf="1">
                      <div class="limit-big-wrap">
                        <div class="limit-big-val" id="s-demote-min-disp">${dMin} <small>分钟</small></div>
                        <div class="limit-num-box">
                          <input id="s-demote-min" type="number" min="5" max="120" step="5" autocomplete="off" data-lpignore="true" data-1p-ignore="true" value="${dMin}" data-limit-input="s-demote-min" aria-label="降权持续时长">
                        </div>
                      </div>
                      <div class="ruler-slider-wrap">
                        <input class="range-slider" id="s-demote-min-rng" style="--pct:${minPct}%" type="range" min="5" max="120" step="5" value="${dMin}" data-limit-range="s-demote-min">
                        <div class="ruler-ticks" aria-hidden="true">${'<span></span>'.repeat(11)}</div>
                      </div>
                    </div>
                  </div>
                </article>
              `;
            })()}
          </div>
          <section class="panel set-card stagger" style="--i:6">
            <div class="set-card-head"><div><h3>面板访问密钥修改</h3></div></div>
            <div class="form-grid">
              <label class="field"><div class="field-label"><span>当前访问密钥</span></div><div class="input-wrap"><input id="s-cur-pwd" type="password" autocomplete="off" data-lpignore="true" data-1p-ignore="true" placeholder="输入当前密钥"></div></label>
              <label class="field"><div class="field-label"><span>新访问密钥（至少 6 位）</span></div><div class="input-wrap"><input id="s-new-pwd" type="password" autocomplete="new-password" data-lpignore="true" data-1p-ignore="true" placeholder="输入新密钥"></div></label>
            </div>
            <div style="display:flex;justify-content:flex-end;margin-top:12px">
              <button type="button" class="btn btn-sm" data-action="change-admin-password">更新访问密钥</button>
            </div>
          </section>
          <div class="set-foot-bar">
            <div class="hold-group">
              <button type="button" class="hold-btn" data-hold-action="reset-basic">
                <svg class="hold-ring" viewBox="0 0 18 18"><circle class="bg" cx="9" cy="9" r="6.5"/><circle class="fg" cx="9" cy="9" r="6.5"/></svg>
                <span>长按恢复默认</span>
              </button>
            </div>
          </div>
        </div>
      `;
    } else {
      const effEndpoint = s.endpoint || s.autoEndpointUrl;
      content = `
        <div class="settings-stack">
          <div class="pair-grid">
            <section class="panel set-card stagger" style="--i:0">
              <div class="set-card-head">
                <div><h3><span class="tip-label" data-tip="如需使用 APP 端观测网站，则需前往 GitHub 下载对应 APP。">6 位数字配对码</span></h3></div>
                <button class="btn btn-sm" data-action="rotate-pair">${icon('reset', 13)}刷新</button>
              </div>
              <div class="otp-row" id="otp-row">${String(s.pairCode || '------').split('').map(d => `<span class="otp-box">${esc(d)}</span>`).join('')}</div>
            </section>
            <section class="panel set-card stagger" style="--i:1">
              <div class="set-card-head">
                <div><h3>安卓端接入地址</h3></div>
                ${!s.endpointEditing ? `<div style="display:flex;gap:6px"><button type="button" class="btn btn-sm" data-action="copy-str" data-str="${esc(effEndpoint)}">复制</button><button type="button" class="btn btn-sm" data-action="edit-mobile-endpoint">修改</button></div>` : ''}
              </div>
              ${s.endpointEditing ? `
                <div style="display:grid;gap:10px">
                  <div class="input-wrap"><input id="mobile-public-endpoint" type="url" autocomplete="off" data-lpignore="true" data-1p-ignore="true" value="${esc(effEndpoint)}" placeholder="https://203.0.113.10:27864"></div>
                  <div style="display:flex;justify-content:flex-end;gap:8px;flex-wrap:wrap">
                    <button type="button" class="btn btn-sm" data-action="cancel-mobile-endpoint">取消</button>
                    <button type="button" class="btn btn-sm" data-action="restore-mobile-endpoint">恢复自动</button>
                    <button type="button" class="btn-primary btn-sm" data-action="save-mobile-endpoint">保存地址</button>
                  </div>
                </div>
              ` : `
                <div class="pair-ep-display">
                  <code>${esc(effEndpoint)}</code>
                  <span class="mono muted" style="font-size:11px;flex:none">TLS 1.3</span>
                </div>
              `}
            </section>
          </div>

          <section class="panel set-card stagger" style="--i:2;padding:22px 26px;gap:14px">
            <div class="set-card-head">
              <div style="display:flex;align-items:center;gap:8px"><h3>TLS 证书指纹</h3><span class="count-chip">SPKI SHA-256 (Base64Url)</span></div>
              <div class="pair-head-acts">
                ${s.tlsConfirm ? `
                  <button type="button" class="btn-primary btn-sm" data-action="confirm-mobile-tls-rotate">确认轮换</button>
                  <button type="button" class="btn btn-sm" data-action="cancel-mobile-tls-rotate">取消</button>
                ` : `
                  <button type="button" class="btn btn-sm" data-action="begin-mobile-tls-rotate">${icon('shield', 13)}轮换证书</button>
                `}
              </div>
            </div>
            <div class="spki-box" id="mobile-spki-box">${esc(s.spki)}</div>
          </section>

          <section class="panel set-card pair-devices-card stagger" style="--i:3">
            <div class="set-card-head"><div><h3>已配对控制终端</h3></div><span class="count-chip">${s.devices.length} 台</span></div>
            <div>
              ${s.devices.map(d => `
                <div class="kv-row">
                  <div>
                    <div style="display:flex;align-items:center;gap:8px"><b>${esc(d.name)}</b>${pill(d.platform || 'Android', 's5')}</div>
                    <div class="pair-dev-meta"><span class="mono">${esc(d.maskedIp || '192.168.*.*')}</span><span>·</span><span class="mono">${esc(d.lastSeen || '刚刚')}</span></div>
                  </div>
                  <button class="btn btn-sm btn-danger" data-revoke-dev="${esc(d.id)}">吊销</button>
                </div>
              `).join('') || '<div class="d-notice">暂无已配对设备</div>'}
            </div>
          </section>
        </div>
      `;
    }
    const host = $('settings-panel-host');
    host.innerHTML = content;
    host.classList.remove('slide-from-right', 'slide-from-left');
    if (dir) {
      void host.offsetWidth;
      host.classList.add(dir === 'right' ? 'slide-from-right' : 'slide-from-left');
    }
    state.lastRenderedSetSig = JSON.stringify({
      s: state.settingsBaseline,
      spki: state.settings.spki,
      ep: state.settings.endpoint,
      devs: (state.settings.devices || []).map(d => d.id + ':' + d.lastSeen)
    });
    requestAnimationFrame(() => { positionSubnav(root); positionSegments(root); });
  }

  const PLUGIN_CAP_CATALOG = [
    { id: 'accounts:import', label: '账号导入与替换', risk: '高权限', tone: 's1', desc: '经宿主校验接口新增或同名覆盖账号，不直接写入 auths/ 目录。' },
    { id: 'accounts:backup_read', label: '凭证备份读取', risk: '高权限', tone: 's1', desc: '仅限官方备份插件在宿主授权下读取凭证原文用于云盘归档。' },
    { id: 'accounts:export_single', label: '账号元信息读取', risk: '敏感', tone: 's2', desc: '仅按指定 UID 读取脱敏元信息，不含明文令牌，禁止遍历全量池。' },
    { id: 'egress:temp_proxy', label: '临时单节点代理', risk: '敏感', tone: 's2', desc: '基于账号绑定节点创建一次性随机账密与短时 TTL 转发端口。' },
    { id: 'diagnostics:read', label: '诊断指标订阅', risk: '只读', tone: 's0', desc: '按需采样脱敏后的内存、耗时、队列水位与节点延迟，关闭零开销。' },
    { id: 'public_route', label: '受限外部回调', risk: '敏感', tone: 's2', desc: '在 /plugins/<id>/* 挂载限体、限速、带独立令牌的接收端点。' },
    { id: 'logs:write', label: '插件日志写入', risk: '低风险', tone: 's4', desc: '向控制台日志写入经宿主脱敏的运行事件与错误摘要。' }
  ];
  const PLUGIN_MANIFEST_TEMPLATE = JSON.stringify({
    manifest_version: 1,
    id: 'example-plugin',
    name: '示例插件控制台',
    version: '0.1.0',
    description: '独立仓库开发的按需扩展插件',
    entry: './main.py',
    mode: 'daemon',
    order: 10,
    has_control_page: true,
    capabilities: ['diagnostics:read', 'logs:write'],
    ui_schema: {
      title: '示例插件控制台',
      sections: [
        { kind: 'notice', title: '运行状态', tone: 's5', text: '仅展示声明式 UI Schema，禁止注入脚本。' }
      ]
    }
  }, null, 2);
  const PLUGIN_PKG_TREE = `<plugin-id>/
├── plugin.json    # 必填：v1 清单（id、name、version、entry、capabilities）
├── main.py        # 必填：入口文件（可为 Python / Node / 二进制）
└── assets/        # 可选：插件附带的只读说明或辅助文件`;
  const PLUGIN_MAX_ZIP_BYTES = 64 * 1024 * 1024;
  const PLUGIN_MAX_MANIFEST_BYTES = 128 * 1024;
  const PLUGIN_ID_RE = /^[a-z0-9][a-z0-9_-]{0,47}$/;

  function fmtFileSize(bytes) {
    const n = Number(bytes || 0);
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${(n / (1024 * 1024)).toFixed(2)} MB`;
  }

  function listZipEntriesBasic(buf) {
    const view = new DataView(buf);
    const bytes = new Uint8Array(buf);
    if (bytes.length < 22) return { ok: false, error: '文件过小，不是合法 ZIP 压缩包', entries: [] };
    if (view.getUint32(0, true) !== 0x04034b50 && view.getUint32(0, true) !== 0x06054b50) {
      return { ok: false, error: 'ZIP 文件头签名无效（缺少 PK 标识）', entries: [] };
    }
    const maxScan = Math.min(bytes.length, 65557);
    let eocd = -1;
    for (let i = bytes.length - 22; i >= bytes.length - maxScan; i--) {
      if (view.getUint32(i, true) === 0x06054b50) { eocd = i; break; }
    }
    if (eocd < 0) return { ok: false, error: '未找到 ZIP 中央目录结尾（EOCD），压缩包可能已损坏', entries: [] };
    const totalEntries = view.getUint16(eocd + 10, true);
    const cdSize = view.getUint32(eocd + 12, true);
    const cdOffset = view.getUint32(eocd + 16, true);
    if (cdOffset + cdSize > bytes.length) {
      return { ok: false, error: 'ZIP 中央目录越界，压缩包可能不完整', entries: [] };
    }
    const dec = new TextDecoder('utf-8', { fatal: false });
    const entries = [];
    let p = cdOffset;
    for (let i = 0; i < totalEntries && p + 46 <= bytes.length; i++) {
      if (view.getUint32(p, true) !== 0x02014b50) break;
      const nameLen = view.getUint16(p + 28, true);
      const extraLen = view.getUint16(p + 30, true);
      const commentLen = view.getUint16(p + 32, true);
      const endName = p + 46 + nameLen;
      if (endName > bytes.length) break;
      entries.push(dec.decode(bytes.subarray(p + 46, endName)).replace(/\\/g, '/'));
      p = endName + extraLen + commentLen;
    }
    return { ok: true, error: '', entries, totalEntries };
  }

  function validatePluginManifestObj(obj) {
    const errors = [];
    const warnings = [];
    if (!obj || typeof obj !== 'object' || Array.isArray(obj)) {
      return { status: 'error', errors: ['清单根节点必须是 JSON 对象'], warnings, manifest: null };
    }
    if (obj.manifest_version !== 1) errors.push(`manifest_version 必须为 1（当前：${obj.manifest_version ?? '缺失'}）`);
    const id = String(obj.id || '').trim();
    if (!PLUGIN_ID_RE.test(id)) errors.push('id 非法：仅允许小写字母、数字、-、_，且以字母或数字开头（1–48 字符）');
    if (!String(obj.name || '').trim()) errors.push('缺少 name 字段');
    if (!String(obj.version || '').trim()) errors.push('缺少 version 字段');
    const entry = String(obj.entry || '').trim();
    if (!entry || entry.includes('..') || /^([a-zA-Z]:|\/|\\)/.test(entry)) {
      errors.push('entry 必须是包目录内的相对路径，禁止绝对路径或 .. 越界');
    }
    const mode = obj.mode == null ? 'daemon' : String(obj.mode);
    if (mode !== 'daemon') errors.push(`不支持的 mode：${mode}`);
    const knownSet = new Set(PLUGIN_CAP_CATALOG.map(c => c.id));
    const caps = Array.isArray(obj.capabilities) ? obj.capabilities.map(x => String(x || '').trim()).filter(Boolean) : [];
    const unknownCaps = caps.filter(c => !knownSet.has(c));
    if (unknownCaps.length) warnings.push(`包含未识别能力：${unknownCaps.join('、')}`);
    if (obj.public_prefix) {
      const expected = `/plugins/${id}`;
      const pf = String(obj.public_prefix).trim();
      if (id && pf !== expected && !pf.startsWith(`${expected}/`)) {
        errors.push(`public_prefix 必须位于 ${expected} 下`);
      }
    }
    return {
      status: errors.length ? 'error' : (warnings.length ? 'warn' : 'ok'),
      errors,
      warnings,
      manifest: {
        id: id || '—',
        name: String(obj.name || '—').trim(),
        version: String(obj.version || '—').trim(),
        entry: entry || '—',
        mode,
        order: Number.isFinite(Number(obj.order)) ? Number(obj.order) : 0,
        has_control_page: Boolean(obj.has_control_page),
        capabilities: caps,
        unknownCaps
      }
    };
  }

  async function inspectPluginLocalFile(file) {
    const name = String(file?.name || '');
    const lower = name.toLowerCase();
    const size = Number(file?.size || 0);
    if (lower.endsWith('.zip')) {
      if (size > PLUGIN_MAX_ZIP_BYTES) {
        return { kind: 'zip', name, size, status: 'error', errors: ['压缩包体积超出 64 MB 上限'], warnings: [], entries: [], manifestFound: false };
      }
      const buf = await file.arrayBuffer();
      const zip = listZipEntriesBasic(buf);
      if (!zip.ok) {
        return { kind: 'zip', name, size, status: 'error', errors: [zip.error], warnings: [], entries: [], manifestFound: false };
      }
      const badPaths = zip.entries.filter(p => p.includes('..') || /^([a-zA-Z]:|\/)/.test(p));
      const manifestPaths = zip.entries.filter(p => /^([^/]+\/)?plugin\.json$/i.test(p));
      const errors = [];
      const warnings = [];
      if (badPaths.length) errors.push(`检测到越界或绝对路径条目：${badPaths.slice(0, 3).join('、')}`);
      if (!manifestPaths.length) errors.push('未在压缩包顶层或单层子目录内检测到 plugin.json');
      else if (manifestPaths.length > 1) warnings.push(`检测到多个 plugin.json：${manifestPaths.join('、')}`);
      return {
        kind: 'zip',
        name,
        size,
        status: errors.length ? 'error' : (warnings.length ? 'warn' : 'ok'),
        errors,
        warnings,
        entries: zip.entries.slice(0, 24),
        totalEntries: zip.totalEntries,
        manifestFound: manifestPaths.length > 0,
        manifestPath: manifestPaths[0] || ''
      };
    }
    if (lower.endsWith('.json')) {
      if (size > PLUGIN_MAX_MANIFEST_BYTES) {
        return { kind: 'json', name, size, status: 'error', errors: ['plugin.json 体积超出 128 KB 上限'], warnings: [] };
      }
      let txt;
      try { txt = new TextDecoder('utf-8', { fatal: true }).decode(new Uint8Array(await file.arrayBuffer())).replace(/^\uFEFF/, ''); }
      catch { return { kind: 'json', name, size, status: 'error', errors: ['清单文件不是合法 UTF-8 编码'], warnings: [] }; }
      let parsed;
      try { parsed = JSON.parse(txt); }
      catch (err) { return { kind: 'json', name, size, status: 'error', errors: [`JSON 解析失败：${err.message}`], warnings: [] }; }
      const v = validatePluginManifestObj(parsed);
      return { kind: 'json', name, size, ...v };
    }
    return { kind: 'unknown', name, size, status: 'error', errors: ['仅支持 .zip 插件包或 plugin.json 清单文件'], warnings: [] };
  }

  function renderPluginImportBody() {
    const m = state.pluginUploadMeta;
    const f = state.pluginUploadFile;
    let previewHtml = '';
    if (state.pluginUploadBusy) {
      previewHtml = `<div class="d-card"><div class="d-notice" style="margin:0;display:flex;align-items:center;gap:10px"><span class="spin-ring"></span><span>正在校验插件包…</span></div></div>`;
    } else if (m) {
      const stPill = m.status === 'ok' ? pill('预检通过', 's0') : (m.status === 'warn' ? pill('需确认', 's2') : pill('格式异常', 's1'));
      const msgs = [
        ...(m.errors || []).map(x => `<div class="plugin-check-item"><span class="red">×</span><span>${esc(x)}</span></div>`),
        ...(m.warnings || []).map(x => `<div class="plugin-check-item"><span class="amber">!</span><span>${esc(x)}</span></div>`)
      ].join('');
      const detailBlock = m.kind === 'json' && m.manifest
        ? `
          <div class="kv-row"><span>插件 ID</span><b class="mono">${esc(m.manifest.id)}</b></div>
          <div class="kv-row"><span>名称与版本</span><b>${esc(m.manifest.name)} · <span class="mono">${esc(m.manifest.version)}</span></b></div>
          <div class="kv-row"><span>入口文件</span><b class="mono">${esc(m.manifest.entry)}</b></div>
          <div class="kv-row"><span>侧边栏控制页</span><b>${m.manifest.has_control_page ? '显示在版本管理下方' : '无'}</b></div>
          ${m.manifest.capabilities.length ? `<div class="kv-row"><span>声明能力</span><div class="plugin-cap-list-inline">${m.manifest.capabilities.map(c => `<span>${esc(c)}</span>`).join('')}</div></div>` : ''}`
        : m.kind === 'zip'
          ? `
            <div class="kv-row"><span>包内条目</span><b class="mono">${esc(m.totalEntries ?? m.entries.length)} 项</b></div>
            <div class="kv-row"><span>清单检测</span><b class="${m.manifestFound ? 'green' : 'red'}">${m.manifestFound ? esc(m.manifestPath || 'plugin.json') : '缺失'}</b></div>
            ${m.entries?.length ? `<pre class="plugin-entry-list">${esc(m.entries.join('\n'))}${(m.totalEntries || 0) > m.entries.length ? `\n… 其余 ${m.totalEntries - m.entries.length} 项` : ''}</pre>` : ''}`
          : '';
      previewHtml = `
        <div class="d-card" style="display:grid;gap:8px">
          <div class="d-card-head">
            <span>本地校验结果</span>
            ${stPill}
          </div>
          <div class="kv-row"><span>文件名</span><b class="mono" style="overflow:hidden;text-overflow:ellipsis">${esc(m.name || f?.name || '—')}</b></div>
          <div class="kv-row"><span>文件大小</span><b class="mono">${esc(fmtFileSize(m.size))}</b></div>
          ${detailBlock}
          ${msgs ? `<div class="plugin-check-list" style="padding-top:12px;border-top:1px solid var(--border)">${msgs}</div>` : ''}
        </div>`;
    }
    return `<div class="plugin-drawer-body" style="display:grid;gap:16px">
      <div class="d-card" style="display:grid;gap:16px">
        <input type="file" id="plugin-file-input" accept=".zip,.json" hidden>
        <div class="dropzone" id="plugin-dropzone" data-action="pick-plugin-file">
          ${icon('upload', 28)}
          <b>${f ? esc(f.name) : '点击选择或拖拽插件包'}</b>
          <span>支持 .zip 插件包 或 plugin.json 清单</span>
        </div>
      </div>
      ${previewHtml}
      <div class="d-notice" style="margin:0">仅在本地校验格式与路径，不会执行包内代码。</div>
    </div>`;
  }

  function openPluginImportDrawer(replace = false) {
    const m = state.pluginUploadMeta;
    const canSubmit = !!(state.pluginUploadFile && m && m.status !== 'error' && !state.pluginUploadBusy);
    const foot = `${state.pluginUploadFile ? '<button type="button" class="btn btn-sm" data-action="clear-plugin-file">清除</button>' : ''}<button type="button" class="btn-primary btn-sm" data-action="submit-plugin-file"${canSubmit ? '' : ' disabled'}>确认导入插件</button>`;
    openDrawer('导入插件', renderPluginImportBody(), {
      avatar: icon('plugin', 16),
      foot,
      replace
    });
  }

  async function handlePickedPluginFile(file) {
    if (!file) return;
    state.pluginUploadFile = file;
    state.pluginUploadMeta = null;
    state.pluginUploadBusy = true;
    openPluginImportDrawer(true);
    let result;
    try {
      result = await inspectPluginLocalFile(file);
    } catch (err) {
      result = { kind: 'unknown', name: file.name, size: file.size, status: 'error', errors: [err?.message || '本地校验失败'], warnings: [] };
    }
    if (state.pluginUploadFile !== file || !$('drawer')?.open) return;
    state.pluginUploadMeta = result;
    state.pluginUploadBusy = false;
    openPluginImportDrawer(true);
    const ok = result?.status === 'ok';
    sonner(ok ? `已完成本地预检：${file.name}` : `请核对预检结果：${file.name}`, ok ? 'ok' : 'error');
  }

  function getControlPlugins() {
    const list = Array.isArray(state.plugins) ? state.plugins : [];
    return list
      .filter(p => p && p.enabled && p.has_control_page && p.id)
      .slice()
      .sort((a, b) => (Number(a.order) || 0) - (Number(b.order) || 0) || String(a.name || a.id).localeCompare(String(b.name || b.id)));
  }

  function findPluginById(id) {
    return (Array.isArray(state.plugins) ? state.plugins : []).find(p => p && p.id === id) || null;
  }

  function pluginStatusMeta(p) {
    const st = String(p?.state || (p?.enabled ? 'standby' : 'disabled'));
    if (st === 'running' || st === 'ok') return { label: '运行中', tone: 's0' };
    if (st === 'standby') return { label: '已启用', tone: 's5' };
    if (st === 'untrusted') return { label: '待信任', tone: 's2' };
    if (st === 'tampered') return { label: '指纹变更', tone: 's1' };
    if (st === 'error') return { label: '校验异常', tone: 's1' };
    return { label: '已停用', tone: 's4' };
  }

  function patchPluginRowInPlace(row, p) {
    const meta = pluginStatusMeta(p);
    const titleEl = row.querySelector('.plugin-row-title');
    if (titleEl) {
      const nextPill = pill(meta.label, meta.tone);
      const oldPill = [...titleEl.querySelectorAll('.pill')].at(-1);
      if (oldPill) {
        if (oldPill.outerHTML !== nextPill) oldPill.outerHTML = nextPill;
      }
    }
    const descEl = row.querySelector('.plugin-row-desc');
    const nextDesc = p.error || p.description || '暂无说明';
    if (descEl && descEl.textContent !== nextDesc) descEl.textContent = nextDesc;
    const ops = row.querySelector('.plugin-row-ops');
    if (!ops) return;
    const needTrust = (!p.trusted || p.fingerprint_changed) && !p.error;
    const canToggle = p.trusted && !p.fingerprint_changed && !p.error;
    const trustBtn = ops.querySelector('[data-plugin-trust]');
    if (!needTrust && trustBtn) trustBtn.remove();
    else if (needTrust && !trustBtn) {
      ops.insertAdjacentHTML('afterbegin', `<button type="button" class="btn-primary btn-sm plugin-trust-btn" data-plugin-trust="${esc(p.id)}">信任并启用</button>`);
    }
    const wantCtrl = !!(p.enabled && p.has_control_page);
    const ctrlBtn = ops.querySelector('[data-plugin-open]');
    if (wantCtrl && !ctrlBtn) {
      const detBtn = ops.querySelector('[data-plugin-detail]');
      if (detBtn) detBtn.insertAdjacentHTML('beforebegin', `<button type="button" class="btn btn-sm plugin-op-enter" data-plugin-open="${esc(p.id)}">控制页</button>`);
    } else if (!wantCtrl && ctrlBtn) {
      ctrlBtn.remove();
    }
    const sw = ops.querySelector('[data-plugin-toggle]');
    if (canToggle && sw) {
      sw.classList.remove('is-pending');
      sw.disabled = false;
      sw.setAttribute('aria-checked', p.enabled ? 'true' : 'false');
      sw.title = p.enabled ? '停用插件' : '启用插件';
    } else if (canToggle && !sw) {
      ops.insertAdjacentHTML('beforeend', `<button type="button" role="switch" aria-checked="${p.enabled ? 'true' : 'false'}" class="switch-ui plugin-op-enter" data-plugin-toggle="${esc(p.id)}" title="${p.enabled ? '停用插件' : '启用插件'}"><i></i></button>`);
    } else if (!canToggle && sw) {
      sw.remove();
    }
  }

  function applyPluginsSnapshot(res) {
    if (!res || !Array.isArray(res.plugins)) return;
    state.plugins = res.plugins;
    if (res.revision != null) state.pluginsRevision = res.revision;
    drawMenu(false);
    if (state.page !== 'plugin') return;
    const host = $('plugin-list-host');
    if (host && (state.pluginTab || 'all') === 'all') {
      const q = (state.pluginQuery || '').trim().toLowerCase();
      const flt = state.pluginFilter || 'all';
      const cntAll = res.plugins.length;
      const cntOn = res.plugins.filter(p => p.enabled).length;
      const cntOff = res.plugins.filter(p => !p.enabled).length;
      const cntAtt = res.plugins.filter(p => ['untrusted', 'tampered', 'error'].includes(p.state)).length;
      const cntMap = { all: cntAll, enabled: cntOn, disabled: cntOff, attention: cntAtt };
      document.querySelectorAll('.plugin-filters [data-plugin-filter]').forEach(chip => {
        const b = chip.querySelector('b');
        const k = chip.dataset.pluginFilter;
        if (b && k in cntMap) b.textContent = String(cntMap[k]);
      });
      const filtered = res.plugins.filter(p => {
        if (flt === 'enabled' && !p.enabled) return false;
        if (flt === 'disabled' && p.enabled) return false;
        if (flt === 'attention' && !['untrusted', 'tampered', 'error'].includes(p.state)) return false;
        if (q && !`${p.id} ${p.name || ''} ${p.description || ''}`.toLowerCase().includes(q)) return false;
        return true;
      });
      const existingRows = [...host.querySelectorAll('.plugin-row[data-plugin-row]')];
      const sameIds = existingRows.length === filtered.length
        && existingRows.every((el, idx) => el.dataset.pluginRow === filtered[idx].id);
      if (sameIds) {
        // 原位更新单行状态，保留现有 .switch-ui DOM，让滑块平滑过渡而不是重绘瞬移
        filtered.forEach((p, idx) => patchPluginRowInPlace(existingRows[idx], p));
        return;
      }
    }
    renderPlugin();
  }

  function buildPluginRowsHtml(items) {
    if (!items.length) {
      return `<section class="panel plugin-ctrl-empty"><p>没有匹配的插件。</p></section>`;
    }
    return items.map(p => {
      const meta = pluginStatusMeta(p);
      const trustBtn = (!p.trusted || p.fingerprint_changed) && !p.error
        ? `<button type="button" class="btn-primary btn-sm plugin-trust-btn" data-plugin-trust="${esc(p.id)}">信任并启用</button>`
        : '';
      const toggleSw = p.trusted && !p.fingerprint_changed && !p.error
        ? `<button type="button" role="switch" aria-checked="${p.enabled ? 'true' : 'false'}" class="switch-ui" data-plugin-toggle="${esc(p.id)}" title="${p.enabled ? '停用插件' : '启用插件'}"><i></i></button>`
        : '';
      return `
        <article class="plugin-row" data-plugin-row="${esc(p.id)}">
          <div class="plugin-row-main">
            <div class="plugin-row-title">
              <b>${esc(p.name || p.id)}</b>
              <span class="plugin-row-ver">${esc(p.version || '—')}</span>
              ${p.official ? pill('官方', 's5') : ''}
              ${pill(meta.label, meta.tone)}
            </div>
            <p class="plugin-row-desc">${esc(p.error || p.description || '暂无说明')}</p>
          </div>
          <div class="plugin-row-ops">
            ${trustBtn}
            ${p.enabled && p.has_control_page ? `<button type="button" class="btn btn-sm" data-plugin-open="${esc(p.id)}">控制页</button>` : ''}
            <button type="button" class="btn btn-sm" data-plugin-detail="${esc(p.id)}">详情</button>
            ${toggleSw}
          </div>
        </article>`;
    }).join('');
  }

  function renderPlugin(dir = '') {
    const root = $('view-plugin');
    if (!root) return;
    if (!root.querySelector('.settings-subnav')) {
      root.innerHTML = `
        <div class="page-head" style="margin-bottom:10px">
          <div><h1>插件</h1></div>
          <div class="head-actions">
            <button type="button" class="btn" data-action="rescan-plugins">${icon('reset', 13)}扫描</button>
            <button type="button" class="btn-primary" data-action="open-plugin-import">${icon('upload', 13)}导入插件</button>
          </div>
        </div>
        <div class="settings-subnav" role="tablist" aria-label="插件视图切换">
          <button type="button" class="subnav-btn" data-plugin-tab="all">插件列表</button>
          <button type="button" class="subnav-btn" data-plugin-tab="spec">格式说明</button>
          <span class="subnav-bar"></span>
        </div>
        <div id="plugin-panel-host"></div>
      `;
    }
    if (state.pluginTab !== 'all' && state.pluginTab !== 'spec') state.pluginTab = 'all';
    const list = Array.isArray(state.plugins) ? state.plugins : [];
    const enabledCount = list.filter(p => p && p.enabled).length;
    root.querySelectorAll('[data-plugin-tab]').forEach(b => b.classList.toggle('on', b.dataset.pluginTab === state.pluginTab));

    let content = '';
    if (state.pluginTab === 'all') {
      if (!list.length) {
        content = `
          <section class="panel plugin-empty" aria-label="暂无插件">
            <div class="plugin-empty-ico">${icon('plugin', 22)}</div>
            <h2>暂无已安装插件</h2>
            <p>导入 .zip 插件包后，启用且带控制页的插件会自动出现在侧边栏「版本管理」下方。</p>
          </section>`;
      } else {
        const q = String(state.pluginQuery || '').trim().toLowerCase();
        const flt = state.pluginFilter || 'all';
        const filtered = list.filter(p => {
          if (flt === 'enabled' && !p.enabled) return false;
          if (flt === 'disabled' && p.enabled) return false;
          if (flt === 'attention' && !['untrusted', 'tampered', 'error'].includes(p.state)) return false;
          if (q && !`${p.id} ${p.name || ''} ${p.description || ''}`.toLowerCase().includes(q)) return false;
          return true;
        });
        const counts = {
          all: list.length,
          enabled: enabledCount,
          disabled: Math.max(0, list.length - enabledCount),
          attention: list.filter(p => ['untrusted', 'tampered', 'error'].includes(p.state)).length
        };
        const chips = [
          ['all', '全部'],
          ['enabled', '已启用'],
          ['disabled', '已停用'],
          ['attention', '需关注']
        ].map(([k, lb]) => `<button type="button" class="s-chip ${flt === k ? 'on' : ''}" data-plugin-filter="${k}">${lb}<b>${counts[k]}</b></button>`).join('');
        content = `
          <div class="plugin-stack">
            <div class="plugin-toolbar">
              <div class="plugin-filters">${chips}</div>
              ${state.lockSearchInputs ? '' : `<div class="search-box">${icon('find', 15)}<input id="plugin-search-input" type="search" value="${esc(state.pluginQuery || '')}" placeholder="搜索插件" autocomplete="off" data-lpignore="true"></div>`}
            </div>
            <div id="plugin-list-host" class="plugin-list">${buildPluginRowsHtml(filtered)}</div>
          </div>`;
      }
    } else {
      content = `
        <div class="plugin-stack">
          <div class="plugin-spec-top">
            <section class="panel plugin-spec-card">
              <div class="plugin-spec-head"><h3>插件包格式</h3></div>
              <p class="plugin-spec-text">完整插件使用 .zip 压缩包（上限 64 MB），包内包含 plugin.json 与入口文件；单独选择 plugin.json 仅做字段校验。</p>
              <pre class="plugin-code">${esc(PLUGIN_PKG_TREE)}</pre>
              <div class="plugin-spec-divider">
                <h4>菜单位置与隔离</h4>
                <p class="plugin-spec-text">管理入口固定在「控制」。启用且声明控制页的插件，会按排序依次出现在「版本管理」下方。插件仅通过声明式界面展示，不注入脚本，也不直接读写凭据目录。</p>
              </div>
            </section>
            <section class="panel plugin-spec-card">
              <div class="plugin-spec-head">
                <h3>清单模板 plugin.json</h3>
                <button type="button" class="btn btn-sm" data-action="copy-plugin-manifest">${icon('copy', 13)}复制模板</button>
              </div>
              <pre class="plugin-code">${esc(PLUGIN_MANIFEST_TEMPLATE)}</pre>
            </section>
          </div>
        </div>`;
    }

    const host = $('plugin-panel-host');
    if (host) {
      host.innerHTML = content;
      host.classList.remove('slide-from-left', 'slide-from-right');
      if (dir && !reducedMotion()) {
        void host.offsetWidth;
        host.classList.add(dir === 'right' ? 'slide-from-right' : 'slide-from-left');
      }
    }
    requestAnimationFrame(() => positionSubnav(root));
    refreshOverflowFades(root);
  }

  function findTicketSection(schema) {
    const walk = list => {
      if (!Array.isArray(list)) return null;
      for (const s of list) {
        if (s?.kind === 'tickets') return s;
        if (s?.kind === 'grid') {
          const hit = walk(s.items);
          if (hit) return hit;
        }
      }
      return null;
    };
    if (!schema) return null;
    const direct = walk(schema.sections);
    if (direct) return direct;
    if (Array.isArray(schema.tabs)) {
      for (const t of schema.tabs) {
        const hit = walk(t.sections);
        if (hit) return hit;
      }
    }
    return null;
  }

  function fmtProxyRemain(expTs) {
    const rem = Math.max(0, Math.floor(Number(expTs || 0) - Date.now() / 1000));
    if (rem <= 0) return '已过期';
    const m = Math.floor(rem / 60);
    const s = rem % 60;
    return `剩余 ${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
  }

  function pluginTicketMeta(t) {
    const st = t.state || (t.need_fix ? 'need' : (t.status === 'import_cooldown' ? 'unbound' : 'ok'));
    if (st === 'need') return { key: 'need', label: '需补登', tone: 's1', dot: 'err' };
    if (st === 'unbound') return { key: 'unbound', label: '待绑节点', tone: 's5', dot: 'sky' };
    return { key: 'ok', label: '正常', tone: 's0', dot: '' };
  }

  function renderPluginTicketDrawerBody(pluginId, t) {
    const hasProxy = !!t.has_proxy || !!t.proxy_id || !!t.http_url;
    const tm = pluginTicketMeta(t);
    const step1Btns = [
      t.in_vault ? `<button type="button" class="btn-primary btn-sm" data-plugin-act="${esc(pluginId)}" data-act="download_original" data-uid="${esc(t.uid)}">下载原件</button>` : '',
      `<button type="button" class="btn btn-sm" data-plugin-act="${esc(pluginId)}" data-act="copy_uid" data-uid="${esc(t.uid)}">复制 UID</button>`,
      t.has_sms ? `<button type="button" class="btn btn-sm" data-plugin-act="${esc(pluginId)}" data-act="copy_sms_url" data-uid="${esc(t.uid)}">接码链接</button>` : ''
    ].filter(Boolean).join('');
    const verifiedSwitch = t.in_vault
      ? `<div class="plugin-switch-row" style="padding:4px 0 0"><span>已验号</span><button type="button" role="switch" aria-checked="${t.verified ? 'true' : 'false'}" class="switch-ui" data-plugin-act="${esc(pluginId)}" data-act="toggle_verified" data-uid="${esc(t.uid)}"><i></i></button></div>`
      : '';
    const step2Body = hasProxy
      ? `<div class="plugin-step-line">${esc(t.masked_http_url || '代理已启动')}</div>
         <div class="plugin-step-actions">
           <button type="button" class="btn-primary btn-sm" data-plugin-act="${esc(pluginId)}" data-act="copy_http_proxy" data-uid="${esc(t.uid)}">复制 HTTP</button>
           <button type="button" class="btn btn-sm" data-plugin-act="${esc(pluginId)}" data-act="copy_socks5_proxy" data-uid="${esc(t.uid)}">SOCKS5</button>
           <button type="button" class="btn btn-sm btn-danger" data-plugin-act="${esc(pluginId)}" data-act="revoke_temp_proxy" data-proxy-id="${esc(t.proxy_id || '')}">关闭</button>
         </div>`
      : (t.has_node
        ? `<div class="plugin-step-actions"><button type="button" class="btn-primary btn-sm" data-plugin-act="${esc(pluginId)}" data-act="create_temp_proxy" data-uid="${esc(t.uid)}">生成代理</button></div>`
        : `<p class="plugin-step-hint">未绑定节点</p>`);
    const expBadge = hasProxy && t.proxy_expires_ts
      ? `<span class="pill s2 mono" data-proxy-exp-ts="${Number(t.proxy_expires_ts)}">${fmtProxyRemain(t.proxy_expires_ts)}</span>`
      : '';
    return `
      <div class="plugin-drawer-body">
        <div class="kv-row"><span>状态</span>${pill(tm.label, tm.tone)}</div>
        <div class="kv-row"><span>节点</span><b>${esc(t.has_node ? (t.node_name || '—') : '未绑定')}</b></div>
        <div class="kv-row"><span>档案</span><b>${t.in_vault ? `有原件 · ${Number(t.relogin_count || 0)} 次补登` : '无原件'}</b></div>
        <div class="plugin-step-block">
          <div class="plugin-step-head"><div class="plugin-step-title"><span class="plugin-step-num">1</span><span>凭证</span></div></div>
          <div class="plugin-step-actions">${step1Btns}</div>
          ${verifiedSwitch}
        </div>
        <div class="plugin-step-block">
          <div class="plugin-step-head"><div class="plugin-step-title"><span class="plugin-step-num">2</span><span>原节点代理</span></div>${expBadge}</div>
          ${step2Body}
        </div>
      </div>`;
  }

  function openPluginTicketDrawer(pluginId, uid, replace = false) {
    const tSec = findTicketSection(state.pluginUiCache[pluginId]);
    const t = tSec?.items?.find(x => x.uid === uid);
    if (!t) return;
    state.pluginActiveTicket = { pluginId, uid };
    openDrawer(t.name || uid, renderPluginTicketDrawerBody(pluginId, t), { replace });
  }

  function renderPluginTicketRow(pluginId, t) {
    const hasProxy = !!t.has_proxy || !!t.proxy_id || !!t.http_url;
    const tm = pluginTicketMeta(t);
    const dotCls = hasProxy ? 'warn' : tm.dot;
    const badgeHtml = hasProxy && t.proxy_expires_ts
      ? `<span class="pill s2 mono" data-proxy-exp-ts="${Number(t.proxy_expires_ts)}">${fmtProxyRemain(t.proxy_expires_ts)}</span>`
      : (tm.key === 'ok' ? '' : pill(tm.label, tm.tone));
    const subParts = [t.has_node ? (t.node_name || '已绑节点') : '暂未绑定出口'];
    if (Number(t.relogin_count || 0) > 0) subParts.push(`补登 ${Number(t.relogin_count)} 次`);
    const opBtn = hasProxy
      ? `<button type="button" class="btn-primary btn-sm" data-plugin-act="${esc(pluginId)}" data-act="copy_http_proxy" data-uid="${esc(t.uid)}">复制代理</button>`
      : (tm.key === 'need'
        ? `<button type="button" class="btn-primary btn-sm" data-plugin-open-ticket="${esc(pluginId)}" data-uid="${esc(t.uid)}">处理</button>`
        : `<button type="button" class="btn btn-sm" data-plugin-open-ticket="${esc(pluginId)}" data-uid="${esc(t.uid)}">查看</button>`);
    return `<article class="plugin-ticket-card${tm.key === 'need' ? ' is-need' : ''}" data-plugin-open-ticket="${esc(pluginId)}" data-uid="${esc(t.uid)}">
      <div class="plugin-ticket-main">
        <div class="plugin-ticket-top">
          <span class="plugin-ctrl-dot ${dotCls}"></span>
          <b>${esc(t.name || t.uid)}</b>
          ${badgeHtml}
        </div>
        <div class="plugin-ticket-sub">${esc(subParts.join(' · '))}</div>
      </div>
      <div class="plugin-acct-ops">${opBtn}</div>
    </article>`;
  }

  function buildPluginTicketsInner(pluginId, items) {
    const flt = state.pluginTicketFilter[pluginId] || (items.some(t => t.need_fix) ? 'need' : 'all');
    const q = String(state.pluginTicketQuery[pluginId] || '').trim().toLowerCase();
    const filtered = items.filter(t => {
      if (flt === 'need' && !t.need_fix) return false;
      if (q && !`${t.name || ''} ${t.node_name || ''} ${t.uid || ''}`.toLowerCase().includes(q)) return false;
      return true;
    });
    if (!filtered.length) {
      return `<section class="plugin-sheet"><p class="plugin-empty-line">${flt === 'need' ? '没有待补登账号' : '没有匹配的账号'}</p></section>`;
    }
    return `<div class="plugin-ticket-grid">${filtered.map(t => renderPluginTicketRow(pluginId, t)).join('')}</div>`;
  }

  function tipLabelHtml(text, tip, cls = '') {
    const label = esc(text ?? '');
    if (!tip) return cls ? `<span class="${cls}">${label}</span>` : label;
    return `<span class="tip-label${cls ? ' ' + cls : ''}" data-tip="${esc(tip)}">${label}</span>`;
  }

  function renderPluginNoteBlock(noteText) {
    const raw = String(noteText || '').trim();
    if (!raw) return '';
    const cmdMatch = raw.match(/(ssh\s+-L\s+[^，。；\n]+)/);
    if (cmdMatch) {
      const cmd = cmdMatch[1].trim();
      return `<div class="plugin-cmd-wrap">
        <div class="plugin-cmd-label"><span>终端授权命令</span><button type="button" class="btn btn-sm" data-action="copy-str" data-str="${esc(cmd)}">复制</button></div>
        <code class="plugin-cmd-box">${esc(cmd)}</code>
      </div>`;
    }
    return `<p class="plugin-sheet-note">${esc(raw)}</p>`;
  }

  function renderPluginBtn(pluginId, a, clsBase = 'btn btn-sm') {
    const cls = a.primary ? 'btn-primary btn-sm' : (a.danger ? 'btn btn-sm btn-danger' : clsBase);
    const tipAttr = a.tip ? ` data-tip="${esc(a.tip)}"` : '';
    const confirmAttr = a.confirm ? ` data-confirm="${esc(a.confirm)}"` : '';
    return `<button type="button" class="${cls}" data-plugin-act="${esc(pluginId)}" data-act="${esc(a.action || a.id || '')}"${a.count != null ? ` data-count="${esc(a.count)}"` : ''}${tipAttr}${confirmAttr}>${esc(a.label || '')}</button>`;
  }

  function buildPluginTilesInner(sec, filterKey) {
    const items = Array.isArray(sec.items) ? sec.items : [];
    const filtered = (!filterKey || filterKey === 'all')
      ? items
      : items.filter(it => String(it.group || 'all') === filterKey);
    if (!filtered.length) {
      return `<p class="plugin-empty-line">${esc(sec.empty_text || '暂无匹配条目')}</p>`;
    }
    const minW = Math.max(220, Math.min(420, Number(sec.min_width) || 264));
    const cards = filtered.map(it => {
      const dTone = safeTone(it.dot_tone || it.badge_tone || 's4');
      const dotCls = dTone === 's1' ? 'err' : (dTone === 's2' ? 'warn' : (dTone === 's5' ? 'sky' : (dTone === 's0' ? '' : 'off')));
      const statusTxt = it.status_text
        ? `<span class="plugin-tile-status tone-${safeTone(it.status_tone || dTone)}">${esc(it.status_text)}</span>`
        : (it.badge ? pill(it.badge, it.badge_tone || dTone) : '');
      const tags = Array.isArray(it.tags) && it.tags.length
        ? `<div class="plugin-tile-tags">${it.tags.map(tg => `<span class="pill ${safeTone(tg.tone || 's4')}"${tg.tip ? ` data-tip="${esc(tg.tip)}"` : ''}>${esc(tg.text || '')}</span>`).join('')}</div>`
        : '';
      const desc = it.desc ? `<p class="plugin-tile-desc${it.desc_tone ? ` tone-${safeTone(it.desc_tone)}` : ''}">${esc(it.desc)}</p>` : '';
      const footLeft = it.meta_left ? `<span class="${it.meta_left_mono ? 'mono' : ''}">${esc(it.meta_left)}</span>` : '<span></span>';
      const footRight = it.meta_right ? `<span class="mono">${esc(it.meta_right)}</span>` : '';
      const foot = (it.meta_left || it.meta_right) ? `<div class="plugin-tile-foot">${footLeft}${footRight}</div>` : '';
      const tipAttr = it.tip ? ` data-tip="${esc(it.tip)}"` : '';
      return `<article class="plugin-tile${it.quiet ? ' is-quiet' : ''}${dTone === 's1' || dTone === 's2' ? ` tone-${dTone}` : ''}"${tipAttr}>
        <div class="plugin-tile-head">
          <div class="plugin-tile-title"><span class="plugin-ctrl-dot ${dotCls}"></span><b class="${it.mono ? 'mono' : ''}">${esc(it.title || '')}</b></div>
          ${statusTxt}
        </div>
        ${tags}
        ${desc}
        ${foot}
      </article>`;
    }).join('');
    return `<div class="plugin-tile-grid" style="grid-template-columns:repeat(auto-fill,minmax(${minW}px,1fr))">${cards}</div>`;
  }

  function renderPluginSingleSection(pluginId, sec, si) {
    const kind = sec.kind || 'notice';
    const headBadge = sec.badge ? pill(sec.badge, sec.badge_tone || 's4', sec.badge_tip || '') : '';
    const headTitle = sec.title ? `<h3>${tipLabelHtml(sec.title, sec.tip)}</h3>` : '';
    const head = (sec.title || sec.badge) ? `<div class="plugin-sheet-head">${headTitle}${headBadge}</div>` : '';
    if (kind === 'overview' && Array.isArray(sec.items)) {
      const cells = sec.items.map(it => {
        const stTone = safeTone(it.tone || 's4');
        const tipAttr = it.tip ? ` data-tip="${esc(it.tip)}"` : '';
        return `<div class="plugin-ov-cell tone-${stTone}"${tipAttr}>
          <span class="plugin-ov-label">${tipLabelHtml(it.label || '', it.tip)}</span>
          <b class="plugin-ov-val mono">${esc(it.value ?? '—')}</b>
        </div>`;
      }).join('');
      const metaHtml = Array.isArray(sec.meta) && sec.meta.length
        ? `<div class="plugin-ov-meta">${sec.meta.map((m, mi) => {
            const fullTip = m.tip || (mi === sec.meta.length - 1 && m.value ? `${m.label || ''} ${m.value}`.trim() : '');
            const cls = m.tip ? 'tip-label' : '';
            const tipAttr = fullTip ? ` data-tip="${esc(fullTip)}"` : '';
            return `<span class="${cls}"${tipAttr}>${esc(m.label || '')}${m.value ? ` <b class="mono">${esc(m.value)}</b>` : ''}</span>`;
          }).join('')}</div>`
        : '';
      const opsHtml = Array.isArray(sec.actions) && sec.actions.length
        ? `<div class="plugin-ov-ops">${sec.actions.map(a => renderPluginBtn(pluginId, a)).join('')}</div>`
        : '';
      const note = sec.note ? renderPluginNoteBlock(sec.note) : '';
      const bar = (metaHtml || opsHtml) ? `<div class="plugin-ov-bar">${metaHtml}${opsHtml}</div>` : '';
      return `<section class="plugin-ov-panel"><div class="plugin-ov-grid" style="grid-template-columns:repeat(${Math.max(1, Math.min(4, sec.items.length))},minmax(0,1fr))">${cells}</div>${note}${bar}</section>`;
    }
    if (kind === 'grid' && Array.isArray(sec.items)) {
      return renderPluginSchemaSections(pluginId, sec.items);
    }
    if (kind === 'kv' && Array.isArray(sec.items)) {
      const rows = sec.items.map(it => {
        const ops = Array.isArray(it.actions) && it.actions.length
          ? `<span class="plugin-kv-ops">${it.actions.map(a => renderPluginBtn(pluginId, a)).join('')}</span>`
          : '';
        const valHtml = it.tone
          ? pill(it.value ?? '—', it.tone, it.value_tip || '')
          : `<b class="mono" title="${esc(it.value ?? '')}"${it.value_tip ? ` data-tip="${esc(it.value_tip)}"` : ''}>${esc(it.value ?? '—')}</b>`;
        return `<div class="kv-row"><span>${tipLabelHtml(it.label || '', it.tip)}</span><div class="plugin-kv-val">${valHtml}${ops}</div></div>`;
      }).join('');
      const note = renderPluginNoteBlock(sec.note);
      const foot = Array.isArray(sec.actions) && sec.actions.length
        ? `<div class="plugin-sheet-foot">${sec.actions.map(a => renderPluginBtn(pluginId, a)).join('')}</div>`
        : '';
      return `<section class="plugin-sheet plugin-sheet-flex">${head}<div class="plugin-sheet-body">${rows}${note}</div>${foot}</section>`;
    }
    if (kind === 'stats' && Array.isArray(sec.items)) {
      const cells = sec.items.map(it => {
        const stTone = safeTone(it.tone || 's4');
        const tipAttr = it.tip ? ` data-tip="${esc(it.tip)}"` : '';
        return `<div class="plugin-stat-tile tone-${stTone}"${tipAttr}>
          <span class="plugin-stat-label">${tipLabelHtml(it.label || '', it.tip)}</span>
          <b class="plugin-stat-val mono">${esc(it.value ?? '—')}</b>
          ${it.sub ? `<small class="plugin-stat-sub">${esc(it.sub)}</small>` : ''}
        </div>`;
      }).join('');
      const sumHtml = sec.summary
        ? `<div class="plugin-stats-summary">${sec.summary_label ? `<span>${esc(sec.summary_label)}</span>` : ''}<b class="mono">${esc(sec.summary)}</b></div>`
        : '';
      const note = renderPluginNoteBlock(sec.note);
      const foot = Array.isArray(sec.actions) && sec.actions.length
        ? `<div class="plugin-sheet-foot">${sec.actions.map(a => renderPluginBtn(pluginId, a)).join('')}</div>`
        : '';
      return `<section class="plugin-sheet plugin-sheet-flex">${head}<div class="plugin-sheet-body plugin-stats-body"><div class="plugin-stats-grid">${cells}</div>${sumHtml}${note}</div>${foot}</section>`;
    }
    if (kind === 'tiles') {
      const items = Array.isArray(sec.items) ? sec.items : [];
      const chips = Array.isArray(sec.filter_chips) ? sec.filter_chips : [];
      state.pluginTileFilter = state.pluginTileFilter || {};
      const curTabId = state.pluginCtrlTabs[pluginId] || '';
      const fltKey = `${pluginId}:${curTabId}:${sec.id || si}`;
      let curFlt = state.pluginTileFilter[fltKey] || (chips[0]?.key || 'all');
      if (chips.length && !chips.some(c => c.key === curFlt)) curFlt = chips[0].key;
      const chipHtml = chips.length
        ? `<div class="plugin-tile-filters">${chips.map(c => `<button type="button" class="s-chip${curFlt === c.key ? ' on' : ''}" data-plugin-tile-filter="${esc(fltKey)}" data-plugin-id="${esc(pluginId)}" data-sec-idx="${si}" data-sec-id="${esc(sec.id || '')}" data-val="${esc(c.key)}">${esc(c.label || c.key)}<b>${Number(c.count ?? 0)}</b></button>`).join('')}</div>`
        : '';
      const showCountChip = !chips.length && (sec.count_badge || items.length > 0);
      const countHtml = showCountChip ? `<span class="count-chip">${esc(sec.count_badge || items.length)}</span>` : '';
      const topBar = (sec.title || chipHtml || sec.badge)
        ? `<div class="plugin-tile-bar"><div class="plugin-tile-bar-left">${headTitle}${countHtml}${headBadge}</div>${chipHtml}</div>`
        : '';
      const inner = buildPluginTilesInner(sec, curFlt);
      return `<section class="plugin-tiles-block">${topBar}<div id="plugin-tiles-host-${esc(pluginId)}-${esc(sec.id || si)}">${inner}</div></section>`;
    }
    if (kind === 'balance' && Array.isArray(sec.items)) {
      const cells = sec.items.filter(it => it.label !== '查询状态').map(it =>
        `<div class="plugin-bal-cell"><span>${esc(it.label || '')}</span><b class="${it.tone === 's0' ? 'green' : ''}">${esc(it.value ?? '—')}</b></div>`
      ).join('');
      const pullForm = sec.pull_form ? `
        <form class="plugin-inline-form" data-plugin-form="${esc(pluginId)}" data-form-action="${esc(sec.pull_form.action || 'api_pull')}">
          <div class="plugin-inline-form-left">
            <span>${esc(sec.pull_form.label || '数量')}</span>
            <input name="count" type="number" min="${Number(sec.pull_form.min || 1)}" max="${Number(sec.pull_form.max || 50)}" value="${Number(sec.pull_form.default || 1)}" autocomplete="off">
          </div>
          <div class="plugin-actions-row">
            ${Array.isArray(sec.actions) ? sec.actions.map(a => `<button type="button" class="btn btn-sm" data-plugin-act="${esc(pluginId)}" data-act="${esc(a.action || '')}">${esc(a.label || '')}</button>`).join('') : ''}
            <button type="submit" class="btn-primary btn-sm">${esc(sec.pull_form.submit_label || '拉取')}</button>
          </div>
        </form>` : '';
      const hint = sec.hint ? `<p class="plugin-sheet-note">${esc(sec.hint)}</p>` : '';
      return `<section class="plugin-sheet plugin-sheet-flex">${head}<div class="plugin-bal-grid">${cells}</div>${hint}${pullForm}</section>`;
    }
    if (kind === 'tickets' && Array.isArray(sec.items)) {
      const items = sec.items;
      const needCnt = items.filter(t => t.need_fix).length;
      if (!state.pluginTicketFilter[pluginId]) {
        state.pluginTicketFilter[pluginId] = needCnt > 0 ? 'need' : 'all';
      }
      const curFlt = state.pluginTicketFilter[pluginId];
      const chips = [
        ['need', '需补登', needCnt],
        ['all', '全部', items.length]
      ].map(([k, lb, cnt]) => `<button type="button" class="s-chip ${curFlt === k ? 'on' : ''}" data-plugin-tfilter="${esc(pluginId)}" data-val="${k}">${lb}<b>${cnt}</b></button>`).join('');
      const searchBox = state.lockSearchInputs
        ? ''
        : `<div class="search-box">${icon('find', 14)}<input id="plugin-ticket-search" data-plugin-tsearch="${esc(pluginId)}" type="search" value="${esc(state.pluginTicketQuery[pluginId] || '')}" placeholder="搜索账号" autocomplete="off" data-lpignore="true"></div>`;
      return `
        <div class="plugin-ctrl-toolbar">
          <div class="plugin-filters">${chips}</div>
          ${searchBox ? `<div class="plugin-ctrl-toolbar-right">${searchBox}</div>` : ''}
        </div>
        <div id="plugin-tickets-host">${buildPluginTicketsInner(pluginId, items)}</div>`;
    }
    if (kind === 'table' && Array.isArray(sec.columns)) {
      if (!Array.isArray(sec.rows) || !sec.rows.length) {
        return `<section class="plugin-sheet">${head}<p class="plugin-empty-line">${esc(sec.empty_text || '暂无记录')}</p></section>`;
      }
      const thead = `<tr>${sec.columns.map(c => `<th>${esc(c)}</th>`).join('')}</tr>`;
      const rows = sec.rows.map(r => `<tr>${(r.cells || []).map(cell => {
        if (cell && typeof cell === 'object') {
          return `<td>${cell.tone ? pill(cell.text ?? '—', cell.tone) : `<span class="${cell.mono ? 'mono' : ''}">${esc(cell.text ?? '—')}</span>`}</td>`;
        }
        return `<td>${esc(cell ?? '—')}</td>`;
      }).join('')}${r.action ? `<td><button type="button" class="btn btn-sm" data-plugin-act="${esc(pluginId)}" data-act="${esc(r.action.action || '')}"${r.action.count != null ? ` data-count="${esc(r.action.count)}"` : ''} data-request-id="${esc(r.action.request_id || '')}">${esc(r.action.label || '操作')}</button></td>` : (sec.has_action_col ? '<td class="muted">—</td>' : '')}</tr>`).join('');
      return `<section class="plugin-sheet">${head}<div class="plugin-table-wrap"><table class="data-table"><thead>${thead}</thead><tbody>${rows}</tbody></table></div></section>`;
    }
    if (kind === 'chart') {
      const labels = Array.isArray(sec.labels) ? sec.labels : [];
      const series = Array.isArray(sec.series) ? sec.series.filter(s => s && Array.isArray(s.values) && s.values.length > 0) : [];
      if (!series.length) {
        return `<section class="plugin-sheet">${head}<p class="plugin-empty-line">${esc(sec.empty_text || '暂无采集数据，启用录制后将自动生成趋势图')}</p></section>`;
      }
      const W = 560, H = Math.max(150, Math.min(260, Number(sec.height) || 176));
      const padL = 50, padR = 14, padT = 16, padB = 26;
      const plotW = W - padL - padR, plotH = H - padT - padB;
      const allVals = series.flatMap(s => s.values.map(v => Number(v)).filter(v => Number.isFinite(v)));
      const rawMin = allVals.length ? Math.min(...allVals) : 0;
      const rawMax = allVals.length ? Math.max(...allVals) : 1;
      const minV = rawMin >= 0 ? 0 : rawMin;
      const unit = String(sec.unit || '');
      const maxV = rawMax <= minV
        ? minV + 1
        : (unit.trim() === '%'
          ? Math.max(100, Math.ceil((rawMax / 0.85) / 10) * 10)
          : niceCeiling(rawMax, unit.includes('MB') ? 32 : 16, [16, 32, 48, 64, 80, 96, 128, 192, 256, 384, 512, 1024, 2048, 4096, 8192, 16384], 0.72));
      const toneColor = t => ({ s0: '#3fb97a', s1: '#e05d5d', s2: '#e2a336', s4: '#85858e', s5: '#6b9bd2' }[safeTone(t)] || '#6b9bd2');
      const gridLines = [0, 0.5, 1].map(f => {
        const y = (padT + plotH * (1 - f)).toFixed(1);
        const val = minV + (maxV - minV) * f;
        const txt = val >= 100 ? Math.round(val) : Number(val.toFixed(1));
        return `<line x1="${padL}" y1="${y}" x2="${W - padR}" y2="${y}" stroke="rgba(255,255,255,0.08)" stroke-width="1"/><text x="${padL - 8}" y="${Number(y) + 4}" text-anchor="end" fill="#a8a8b2" font-size="12" font-family="ui-monospace,SFMono-Regular,Menlo,monospace">${esc(txt)}</text>`;
      }).join('');
      const polylines = series.map(s => {
        const n = s.values.length;
        const pts = s.values.map((raw, idx) => {
          const v = Number(raw);
          const safe = Number.isFinite(v) ? Math.max(minV, Math.min(maxV, v)) : minV;
          const x = n === 1 ? padL + plotW / 2 : padL + (plotW * idx) / (n - 1);
          const y = padT + plotH * (1 - (safe - minV) / (maxV - minV));
          return `${x.toFixed(1)},${y.toFixed(1)}`;
        }).join(' ');
        const col = toneColor(s.tone || 's5');
        return `<polyline fill="none" stroke="${col}" stroke-width="2" stroke-linejoin="round" stroke-linecap="round" points="${pts}"/>`;
      }).join('');
      const xFirst = labels[0] ? `<text x="${padL}" y="${H - 6}" text-anchor="start" fill="#a8a8b2" font-size="12" font-family="ui-monospace,SFMono-Regular,Menlo,monospace">${esc(labels[0])}</text>` : '';
      const xLast = labels.length > 1 && labels[labels.length - 1] ? `<text x="${W - padR}" y="${H - 6}" text-anchor="end" fill="#a8a8b2" font-size="12" font-family="ui-monospace,SFMono-Regular,Menlo,monospace">${esc(labels[labels.length - 1])}</text>` : '';
      const legend = series.map(s => {
        const vals = s.values.map(v => Number(v)).filter(v => Number.isFinite(v));
        const last = vals.length ? vals[vals.length - 1] : 0;
        const max = vals.length ? Math.max(...vals) : 0;
        const fmtV = v => v >= 100 ? String(Math.round(v)) : String(Number(v.toFixed(1)));
        const col = toneColor(s.tone || 's5');
        return `<span class="plugin-chart-stat"><i style="background:${col}"></i>${esc(s.label || '')} <b class="mono">${esc(fmtV(last))}${esc(unit)}</b> <em>峰值 ${esc(fmtV(max))}${esc(unit)}</em></span>`;
      }).join('');
      return `<section class="plugin-sheet"><div class="plugin-sheet-head"><h3>${esc(sec.title || '趋势')}</h3>${headBadge}</div><div class="plugin-chart-legend">${legend}</div><div class="plugin-chart-wrap"><svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="xMidYMid meet" role="img" aria-label="${esc(sec.title || '趋势图')}">${gridLines}${polylines}${xFirst}${xLast}</svg></div></section>`;
    }
    if (kind === 'form' && Array.isArray(sec.fields)) {
      const fid = `plugin-form-${pluginId}-${si}`;
      const isTileLayout = sec.layout === 'tiles';
      const isSingleTextarea = !isTileLayout && sec.fields.length === 1 && sec.fields[0]?.type === 'textarea';
      const topOps = Array.isArray(sec.top_actions) && sec.top_actions.length
        ? `<div class="plugin-form-top-ops">${sec.top_actions.map(a => renderPluginBtn(pluginId, a)).join('')}</div>`
        : '';
      const formNote = sec.note ? `<div class="plugin-form-note">${renderPluginNoteBlock(sec.note)}</div>` : '';
      const fieldsHtml = sec.fields.map(fl => {
        const spanCls = (fl.span === 2 || fl.wide) ? ' span-2' : '';
        if (fl.type === 'checkbox') {
          const checked = fl.default === true || fl.default === 'true' || fl.default === '1';
          if (isTileLayout || fl.tile) {
            return `<div class="plugin-field-tile plugin-field-tile-switch${spanCls}">
              <div class="plugin-field-tile-top">${tipLabelHtml(fl.label || fl.name || '', fl.tip, 'plugin-field-tile-label')}<input type="hidden" name="${esc(fl.name || '')}" data-bool-field="1" value="${checked ? 'true' : 'false'}"><button type="button" role="switch" aria-checked="${checked ? 'true' : 'false'}" class="switch-ui" data-plugin-form-switch="${esc(fl.name || '')}"><i></i></button></div>
              ${fl.sub ? `<small class="plugin-field-tile-sub">${esc(fl.sub)}</small>` : ''}
            </div>`;
          }
          return `<div class="plugin-switch-row"><span>${tipLabelHtml(fl.label || fl.name || '', fl.tip)}</span><input type="hidden" name="${esc(fl.name || '')}" data-bool-field="1" value="${checked ? 'true' : 'false'}"><button type="button" role="switch" aria-checked="${checked ? 'true' : 'false'}" class="switch-ui" data-plugin-form-switch="${esc(fl.name || '')}"><i></i></button></div>`;
        }
        if (fl.type === 'select' && Array.isArray(fl.options)) {
          const curVal = String(fl.default ?? '');
          const opts = fl.options.map(o => `<option value="${esc(o.value ?? '')}"${String(o.value ?? '') === curVal ? ' selected' : ''}>${esc(o.label ?? o.value ?? '')}</option>`).join('');
          const isUnlim = !!fl.highlight_zero && curVal === '0';
          if (isTileLayout) {
            return `<label class="plugin-field-tile${spanCls}${isUnlim ? ' is-unlimited' : ''}">
              <div class="plugin-field-tile-top">${tipLabelHtml(fl.label || fl.name || '', fl.tip, 'plugin-field-tile-label')}${isUnlim ? '<span class="pill s5 mono">∞</span>' : ''}</div>
              <div class="input-wrap"><select class="plugin-select" name="${esc(fl.name || '')}"${fl.highlight_zero ? ' data-highlight-zero="1"' : ''}>${opts}</select></div>
              ${fl.sub ? `<small class="plugin-field-tile-sub">${esc(fl.sub)}</small>` : ''}
            </label>`;
          }
          return `<label class="field"><div class="field-label">${tipLabelHtml(fl.label || fl.name || '', fl.tip, '')}</div><div class="input-wrap"><select class="plugin-select" name="${esc(fl.name || '')}">${opts}</select></div></label>`;
        }
        if (fl.type === 'textarea') {
          if (isTileLayout) {
            return `<label class="plugin-field-tile plugin-textarea-field${spanCls}"><div class="plugin-field-tile-top">${tipLabelHtml(fl.label || fl.name || '', fl.tip, 'plugin-field-tile-label')}</div><textarea class="d-textarea plugin-textarea" name="${esc(fl.name || '')}" rows="${Number(fl.rows || 4)}" autocomplete="off" spellcheck="false" placeholder="${esc(fl.placeholder || '')}">${esc(fl.default ?? '')}</textarea></label>`;
          }
          return `<label class="field plugin-textarea-field"><div class="field-label">${tipLabelHtml(fl.label || fl.name || '', fl.tip, '')}</div><textarea class="d-textarea plugin-textarea" name="${esc(fl.name || '')}" rows="${Number(fl.rows || 4)}" autocomplete="off" spellcheck="false" placeholder="${esc(fl.placeholder || '')}">${esc(fl.default ?? '')}</textarea></label>`;
        }
        const typ = fl.type === 'password' ? 'password' : (fl.type === 'number' ? 'number' : 'text');
        const extra = typ === 'number' ? ` min="${Number(fl.min ?? 1)}" max="${Number(fl.max ?? 999)}"` : '';
        const inpCls = fl.mono ? ' class="mono"' : '';
        if (isTileLayout) {
          return `<label class="plugin-field-tile${spanCls}">
            <div class="plugin-field-tile-top">${tipLabelHtml(fl.label || fl.name || '', fl.tip, 'plugin-field-tile-label')}</div>
            <div class="input-wrap"><input${inpCls} name="${esc(fl.name || '')}" type="${typ}"${extra} autocomplete="off" data-lpignore="true" value="${esc(fl.default ?? '')}" placeholder="${esc(fl.placeholder || '')}"></div>
            ${fl.sub ? `<small class="plugin-field-tile-sub">${esc(fl.sub)}</small>` : ''}
          </label>`;
        }
        return `<label class="field"><div class="field-label">${tipLabelHtml(fl.label || fl.name || '', fl.tip, '')}</div><div class="input-wrap"><input${inpCls} name="${esc(fl.name || '')}" type="${typ}"${extra} autocomplete="off" data-lpignore="true" value="${esc(fl.default ?? '')}" placeholder="${esc(fl.placeholder || '')}"></div></label>`;
      }).join('');
      const bodyCls = isTileLayout ? 'plugin-form-tiles' : (isSingleTextarea ? 'plugin-form-single' : 'plugin-form-grid');
      const wrapCls = isTileLayout ? 'plugin-sheet-body plugin-form-body is-flush' : 'plugin-sheet-body plugin-form-body';
      return `<section class="plugin-sheet plugin-sheet-flex">${head}<form class="plugin-form-fill" id="${esc(fid)}" data-plugin-form="${esc(pluginId)}" data-form-action="${esc(sec.action || 'save_config')}"><div class="${wrapCls}">${topOps}${formNote}<div class="${bodyCls}">${fieldsHtml}</div></div><div class="plugin-sheet-foot"><button type="submit" class="btn-primary btn-sm"${sec.submit_tip ? ` data-tip="${esc(sec.submit_tip)}"` : ''}>${esc(sec.submit_label || '保存')}</button></div></form></section>`;
    }
    if (kind === 'actions' && Array.isArray(sec.items)) {
      return `<section class="plugin-sheet">${head}<div class="plugin-sheet-body" style="padding:14px 20px"><div class="plugin-actions-row">${sec.items.map(it => `<button type="button" class="btn btn-sm${it.primary ? ' btn-primary' : (it.danger ? ' btn-danger' : '')}" data-plugin-act="${esc(pluginId)}" data-act="${esc(it.action || it.id || '')}"${it.count != null ? ` data-count="${esc(it.count)}"` : ''}${it.confirm ? ` data-confirm="${esc(it.confirm)}"` : ''}>${esc(it.label || '')}</button>`).join('')}</div></div></section>`;
    }
    const nTone = safeTone(sec.tone || 's4');
    const bullets = Array.isArray(sec.items) && sec.items.length
      ? `<ul class="plugin-notice-list">${sec.items.map(it => `<li>${esc(it)}</li>`).join('')}</ul>`
      : '';
    return `<section class="plugin-sheet plugin-notice tone-${nTone}">${head}<div class="plugin-notice-body">${sec.text ? `<p>${esc(sec.text)}</p>` : ''}${bullets}</div></section>`;
  }

  function renderPluginSchemaSections(pluginId, sections) {
    if (!Array.isArray(sections) || !sections.length) {
      if (state.pluginUiLoading[pluginId]) {
        return `<section class="plugin-sheet"><p class="plugin-empty-line">正在加载控制页…</p></section>`;
      }
      return `<section class="panel plugin-ctrl-empty"><h3>控制页已就绪</h3><p>当前插件尚未下发界面配置。</p></section>`;
    }
    const blocks = [];
    for (let i = 0; i < sections.length; i++) {
      const a = sections[i];
      const b = sections[i + 1];
      const canPairCharts = a && b && a.kind === 'chart' && b.kind === 'chart';
      const canPairForms = a && b && a.kind === 'form' && b.kind === 'form' && (a.pair === true || b.pair === true);
      const canPair = a && b && a.kind === 'kv' && (
        b.kind === 'balance' ||
        b.kind === 'stats' ||
        (b.kind === 'form' && Array.isArray(b.fields) && b.fields.length === 1 && b.fields[0]?.type === 'textarea')
      );
      if (canPairCharts) {
        blocks.push(`<div class="plugin-chart-grid">${renderPluginSingleSection(pluginId, a, i)}${renderPluginSingleSection(pluginId, b, i + 1)}</div>`);
        i++;
      } else if (canPairForms) {
        blocks.push(`<div class="plugin-pair-grid is-even">${renderPluginSingleSection(pluginId, a, i)}${renderPluginSingleSection(pluginId, b, i + 1)}</div>`);
        i++;
      } else if (canPair) {
        blocks.push(`<div class="plugin-pair-grid">${renderPluginSingleSection(pluginId, a, i)}${renderPluginSingleSection(pluginId, b, i + 1)}</div>`);
        i++;
      } else {
        blocks.push(renderPluginSingleSection(pluginId, a, i));
      }
    }
    return blocks.join('');
  }

  function patchPluginControlBody(root, pluginId, schema, dir = '') {
    const host = $('plugin-ui-host');
    if (!host) return;
    const tabs = Array.isArray(schema?.tabs) ? schema.tabs : [];
    if (!tabs.length) {
      host.innerHTML = `<div class="plugin-stack-sections">${renderPluginSchemaSections(pluginId, schema?.sections || [])}</div>`;
      return;
    }
    let activeTab = state.pluginCtrlTabs[pluginId];
    if (!tabs.some(t => t.id === activeTab)) {
      activeTab = tabs[0].id;
      state.pluginCtrlTabs[pluginId] = activeTab;
    }
    const cur = tabs.find(t => t.id === activeTab) || tabs[0];
    const sig = tabs.map(t => t.id).join('|');
    const existingNav = host.querySelector('.settings-subnav');
    const existingTabHost = $('plugin-ctrl-tab-host');
    const isTicketTab = Array.isArray(cur.sections) && cur.sections.some(s => s?.kind === 'tickets');

    if (
      existingNav &&
      existingTabHost &&
      existingNav.dataset.pluginSubnav === pluginId &&
      existingNav.dataset.tabsSig === sig
    ) {
      // 原位更新激活态与角标，不销毁 .settings-subnav / .subnav-bar，彻底消除刷新抖动
      existingNav.querySelectorAll('[data-plugin-ctrl-tab]').forEach(btn => {
        const t = tabs.find(x => x.id === btn.dataset.tabId);
        if (!t) return;
        btn.classList.toggle('on', t.id === cur.id);
        const bdg = Number(t.badge || 0) > 0 ? ` <b class="mono" style="margin-left:4px;color:var(--err)">${Number(t.badge)}</b>` : '';
        const nextInner = `${esc(t.label || t.id)}${bdg}`;
        if (btn.innerHTML !== nextInner) btn.innerHTML = nextInner;
      });
      existingTabHost.classList.toggle('wide', isTicketTab);
      existingTabHost.classList.remove('slide-from-left', 'slide-from-right');
      existingTabHost.innerHTML = renderPluginSchemaSections(pluginId, cur.sections || []);
      if (dir && !reducedMotion()) {
        void existingTabHost.offsetWidth;
        existingTabHost.classList.add(dir === 'right' ? 'slide-from-right' : 'slide-from-left');
      }
      requestAnimationFrame(() => positionSubnav(root || host, !dir));
      return;
    }

    const btns = tabs.map(t => {
      const bdg = Number(t.badge || 0) > 0 ? ` <b class="mono" style="margin-left:4px;color:var(--err)">${Number(t.badge)}</b>` : '';
      return `<button type="button" class="subnav-btn${t.id === cur.id ? ' on' : ''}" data-plugin-ctrl-tab="${esc(pluginId)}" data-tab-id="${esc(t.id)}">${esc(t.label || t.id)}${bdg}</button>`;
    }).join('');
    host.innerHTML = `<div class="plugin-ctrl-tabs-wrap">
      <div class="settings-subnav" role="tablist" aria-label="插件控制页切换" data-plugin-subnav="${esc(pluginId)}" data-tabs-sig="${esc(sig)}">
        ${btns}
        <span class="subnav-bar"></span>
      </div>
      <div id="plugin-ctrl-tab-host" class="plugin-stack-sections${isTicketTab ? ' wide' : ''}">${renderPluginSchemaSections(pluginId, cur.sections || [])}</div>
    </div>`;
    requestAnimationFrame(() => positionSubnav(root || host, true));
  }

  function renderPluginControlPage(pluginId, opts = {}) {
    const root = $('view-plugin-item');
    if (!root) return;
    const p = findPluginById(pluginId);
    if (!p) {
      delete root.dataset.ctrlPluginId;
      root.innerHTML = `
        <div class="page-head">
          <div><h1>插件控制页</h1></div>
          <div class="head-actions"><button type="button" class="btn" data-nav="plugin">${icon('back', 13)}返回插件</button></div>
        </div>
        <section class="panel plugin-ctrl-empty">
          <h3>未找到对应的插件</h3>
          <p>该插件可能已停用或移除，请返回插件列表确认状态。</p>
        </section>`;
      return;
    }
    const meta = pluginStatusMeta(p);
    const dotCls = meta.tone === 's1' ? 'err' : (meta.tone === 's2' ? 'warn' : (meta.tone === 's0' ? '' : 'off'));
    const cached = state.pluginUiCache[pluginId] || null;
    const sameShell = root.dataset.ctrlPluginId === pluginId && !!$('plugin-ui-host');
    if (!sameShell) {
      root.dataset.ctrlPluginId = pluginId;
      const hb = cached?.header_badge ? `<span id="plugin-ctrl-header-badge">${pill(cached.header_badge.text || '', cached.header_badge.tone || 's5', cached.header_badge.tip || '')}</span>` : `<span id="plugin-ctrl-header-badge"></span>`;
      root.innerHTML = `
        <div class="plugin-ctrl-shell">
          <div class="page-head" style="margin-bottom:0">
            <div class="plugin-ctrl-head-meta">
              <span class="plugin-ctrl-dot ${dotCls}" title="${esc(meta.label)}"></span>
              <h1>${esc(p.name || p.id)}</h1>
              <span class="plugin-row-ver">${esc(p.version || '—')}</span>
              ${p.official ? pill('官方', 's5') : ''}
              ${hb}
            </div>
            <div class="head-actions">
              <button type="button" class="btn" data-plugin-refresh-ui="${esc(p.id)}">${icon('reset', 13)}刷新</button>
              <button type="button" class="btn" data-plugin-detail="${esc(p.id)}">详情</button>
            </div>
          </div>
          <div id="plugin-ui-host"></div>
        </div>`;
      patchPluginControlBody(root, pluginId, cached);
    } else {
      const dot = root.querySelector('.plugin-ctrl-dot');
      if (dot) {
        dot.className = `plugin-ctrl-dot ${dotCls}`;
        dot.title = meta.label;
      }
      const hbEl = $('plugin-ctrl-header-badge');
      if (hbEl) {
        const nextHb = cached?.header_badge ? pill(cached.header_badge.text || '', cached.header_badge.tone || 's5', cached.header_badge.tip || '') : '';
        if (hbEl.innerHTML !== nextHb) hbEl.innerHTML = nextHb;
      }
      if (cached && opts.repaintCached) {
        patchPluginControlBody(root, pluginId, cached);
      }
    }
    if (!opts.skipFetch && window.WB_BRIDGE?.isLive) {
      if (!cached) {
        state.pluginUiLoading[pluginId] = true;
        patchPluginControlBody(root, pluginId, null);
      }
      state.pluginUiReqSeq = state.pluginUiReqSeq || {};
      const mySeq = (state.pluginUiReqSeq[pluginId] = (state.pluginUiReqSeq[pluginId] || 0) + 1);
      window.WB_BRIDGE.getPluginUi(pluginId).then(res => {
        if (state.pluginUiReqSeq[pluginId] !== mySeq) return;
        state.pluginUiLoading[pluginId] = false;
        if (res && res.ui_schema) {
          state.pluginUiCache[pluginId] = res.ui_schema;
          if (state.page === 'plugin:' + pluginId && $('plugin-ui-host')) {
            const hbEl = $('plugin-ctrl-header-badge');
            if (hbEl) {
              const nextHb = res.ui_schema.header_badge ? pill(res.ui_schema.header_badge.text || '', safePluginTone(res.ui_schema.header_badge.tone || 's5'), res.ui_schema.header_badge.tip || '') : '';
              if (hbEl.innerHTML !== nextHb) hbEl.innerHTML = nextHb;
            }
            patchPluginControlBody(root, pluginId, res.ui_schema);
          }
          if ($('drawer')?.open && state.pluginActiveTicket?.pluginId === pluginId) {
            openPluginTicketDrawer(pluginId, state.pluginActiveTicket.uid, true);
          }
        } else if (!cached && state.page === 'plugin:' + pluginId && $('plugin-ui-host')) {
          patchPluginControlBody(root, pluginId, null);
        }
      }).catch(() => {
        state.pluginUiLoading[pluginId] = false;
        if (!cached && state.page === 'plugin:' + pluginId && $('plugin-ui-host')) {
          patchPluginControlBody(root, pluginId, null);
        }
      });
    }
  }

  setInterval(() => {
    if (typeof state.page === 'string' && state.page.startsWith('plugin:')) {
      document.querySelectorAll('[data-proxy-exp-ts]').forEach(el => {
        el.textContent = fmtProxyRemain(el.dataset.proxyExpTs);
      });
    }
  }, 1000);

  function openPluginDrawer(pluginId) {
    const p = findPluginById(pluginId);
    if (!p) return;
    const meta = pluginStatusMeta(p);
    const caps = Array.isArray(p.declared_capabilities) ? p.declared_capabilities : [];
    const schema = state.pluginUiCache[pluginId] || null;
    const details = Array.isArray(schema?.details) ? schema.details : [];
    const detailsHtml = details.length
      ? details.map(d => {
          const t = safeTone(d.tone || 's4');
          const cls = t === 's2' ? ' is-warn' : (t === 's1' ? ' is-err' : (t === 's0' ? ' is-ok' : ''));
          const bullets = Array.isArray(d.items) && d.items.length
            ? `<ul class="plugin-drawer-list">${d.items.map(it => `<li>${esc(it)}</li>`).join('')}</ul>`
            : '';
          return `<div class="plugin-drawer-note${cls}"><b>${esc(d.title || '说明')}</b>${d.text ? `<p>${esc(d.text)}</p>` : ''}${bullets}</div>`;
        }).join('')
      : `${p.exclusive_note ? `<div class="plugin-drawer-note"><b>互斥提醒</b><p>${esc(p.exclusive_note)}</p></div>` : ''}${p.risk_summary ? `<div class="plugin-drawer-note is-warn"><b>风险说明</b><p>${esc(p.risk_summary)}</p></div>` : ''}`;
    openDrawer(p.name || p.id, `
      <div class="plugin-drawer-body">
        <div class="kv-row"><span>状态</span>${pill(meta.label, meta.tone)}</div>
        <div class="kv-row"><span>来源</span>${p.official ? pill('官方', 's5') : pill(p.author || '第三方', 's4')}</div>
        <div class="kv-row"><span>插件 ID</span><b class="mono">${esc(p.id)}</b></div>
        <div class="kv-row"><span>版本</span><b class="mono">${esc(p.version || '—')}</b></div>
        ${p.exclusive_group ? `<div class="kv-row"><span>互斥组</span>${pill(p.exclusive_group, 's2')}</div>` : ''}
        <div class="kv-row"><span>菜单排序</span><b class="mono">${esc(p.order ?? 0)}</b></div>
        <div class="kv-row"><span>运行模式</span><b class="mono">${esc(p.mode || 'daemon')}</b></div>
        <div class="kv-row"><span>校验指纹</span><b class="mono">${esc(p.sha256_short || '未校验')}</b></div>
        <div class="kv-row"><span>声明能力</span><div class="plugin-cap-list-inline">${caps.length ? caps.map(c => `<span>${esc(c)}</span>`).join('') : '<span class="muted">无</span>'}</div></div>
        ${detailsHtml}
      </div>
    `);
  }

  function formatVersionTag(raw) {
    const t = String(raw || '').trim();
    const low = t.toLowerCase();
    if (low === 'feat' || low === 'feature' || low === 'add' || t === '新增') return { cls: 'new', label: '新增' };
    if (low === 'perf' || low === 'opt' || low === 'optimize' || t === '优化') return { cls: 'opt', label: '优化' };
    if (low === 'fix' || low === 'bug' || low === 'bugfix' || t.includes('BUG') || t.includes('修复')) return { cls: 'bug', label: t === 'fix' || t === 'bug' || t === 'bugfix' ? 'BUG 修复' : t };
    return { cls: 'opt', label: t || '更新' };
  }

  function formatDurationAlive(ageSec, isoStr) {
    let sec = null;
    if (isoStr) {
      const t = Date.parse(isoStr);
      if (Number.isFinite(t)) sec = Math.max(0, Math.floor((Date.now() - t) / 1000));
    }
    if (sec === null && typeof ageSec === 'number' && Number.isFinite(ageSec) && ageSec >= 0) {
      sec = Math.floor(ageSec);
    }
    if (sec === null) return '—';
    if (sec < 60) return '不足 1 分钟';
    const days = Math.floor(sec / 86400);
    const hours = Math.floor((sec % 86400) / 3600);
    const mins = Math.floor((sec % 3600) / 60);
    if (days > 0) return `${days} 天 ${hours} 小时`;
    if (hours > 0) return `${hours} 小时 ${mins} 分钟`;
    return `${mins} 分钟`;
  }

  function renderVersionDetail(ver) {
    const vi = state.versionInfo || {};
    const releases = Array.isArray(vi.releases) && vi.releases.length ? vi.releases : [];
    const r = releases.find(x => x.ver === ver) || releases[0];
    if (!r) return '<div class="muted" style="padding:18px 0;text-align:center;font-size:12px">暂无发布记录</div>';
    return `
      <div style="display:flex;align-items:center;justify-content:space-between;margin-bottom:10px">
        <div style="display:flex;align-items:center;gap:10px">
          <b class="mono" style="font-size:17px">${esc(r.ver)}</b>
          ${pill(r.badge || '版本', r.tone || 's4')}
        </div>
        <span class="mono muted" style="font-size:12px">${esc(r.date || '')}</span>
      </div>
      <div class="vt-list">
        ${(r.items || []).map(([tp, txt]) => {
          const tag = formatVersionTag(tp);
          return `<div><span class="vtag ${tag.cls}">${esc(tag.label)}</span><span>${esc(txt)}</span></div>`;
        }).join('')}
      </div>
    `;
  }

  function renderVersionActionBarHtml() {
    const vi = state.versionInfo || {};
    const ver = vi.version || 'V4.0.2';
    const phase = state.verCheckPhase || 'idle';
    if (phase === 'updating' || phase === 'done' || phase === 'update-err') {
      const pct = Math.max(0, Math.min(100, Math.round(state.verUpdatePct || 0)));
      const isDone = phase === 'done';
      const isErr = phase === 'update-err';
      const cls = isDone ? ' is-done' : isErr ? ' is-err' : '';
      const ico = isDone ? icon('check', 13) : isErr ? icon('alert', 13) : '<span class="spin-ring"></span>';
      return `<div class="ver-row-progress${cls}" id="ver-row-progress" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${pct}">
        <div class="ver-row-fill" id="ver-row-fill" style="width:${pct}%"></div>
        <span class="ver-row-label" id="ver-row-label">${ico}<span>${esc(state.verUpdateMsg || '正在更新…')}</span></span>
        <span class="ver-row-pct" id="ver-row-pct">${pct}%</span>
      </div>`;
    }
    let primaryBtn = `<button type="button" class="btn-primary ver-btn-check" id="ver-primary-btn" data-action="check-version">${icon('reset', 13)}检查更新</button>`;
    if (phase === 'checking') {
      primaryBtn = `<button type="button" class="btn ver-btn-check is-checking" id="ver-primary-btn" disabled><span class="spin-ring"></span>正在检查…</button>`;
    } else if (phase === 'latest') {
      primaryBtn = `<button type="button" class="btn ver-btn-check is-latest" id="ver-primary-btn" data-action="check-version">${icon('check', 13)}已是最新 · ${esc(ver)}</button>`;
    } else if (phase === 'err') {
      primaryBtn = `<button type="button" class="btn ver-btn-check is-err" id="ver-primary-btn" data-action="check-version">${icon('alert', 13)}检查失败 · 重试</button>`;
    } else if (phase === 'available') {
      const tag = state.verLatestTag || '';
      primaryBtn = `<button type="button" class="btn-primary ver-btn-check ver-btn-upgrade" id="ver-primary-btn" data-action="apply-version-update">${icon('download', 13)}更新并重启${tag ? ` · ${esc(tag)}` : ''}</button>`;
    }
    return `<div class="ver-action-group">${primaryBtn}<button type="button" class="btn" data-nav="logs">查看运行日志</button></div>`;
  }

  function syncVersionActionBar() {
    const bar = $('ver-action-bar');
    if (!bar) return;
    const phase = state.verCheckPhase || 'idle';
    const isProg = phase === 'updating' || phase === 'done' || phase === 'update-err';
    const existingProg = $('ver-row-progress');
    if (isProg && existingProg) {
      const pct = Math.max(0, Math.min(100, Math.round(state.verUpdatePct || 0)));
      const isDone = phase === 'done';
      const isErr = phase === 'update-err';
      existingProg.classList.toggle('is-done', isDone);
      existingProg.classList.toggle('is-err', isErr);
      existingProg.setAttribute('aria-valuenow', String(pct));
      const fill = $('ver-row-fill');
      const label = $('ver-row-label');
      const pctEl = $('ver-row-pct');
      if (fill) fill.style.width = `${pct}%`;
      if (label) {
        const ico = isDone ? icon('check', 13) : isErr ? icon('alert', 13) : '<span class="spin-ring"></span>';
        label.innerHTML = `${ico}<span>${esc(state.verUpdateMsg || '正在更新…')}</span>`;
      }
      if (pctEl) pctEl.textContent = `${pct}%`;
      return;
    }
    bar.innerHTML = renderVersionActionBarHtml();
  }

  function renderVersion() {
    const vi = state.versionInfo || {};
    const ver = vi.version || 'V4.0.2';
    const sha = vi.binary_sha256 || '';
    const releases = Array.isArray(vi.releases) ? vi.releases : [];
    const components = Array.isArray(vi.components) ? vi.components : [];
    const curVer = state.selVer || ver;
    $('view-version').innerHTML = `
      <div class="page-head">
        <div><h1>版本管理</h1></div>
      </div>

      <div class="ver-grid">
        <section class="panel ver-main-card stagger" style="--i:0;padding:22px;display:flex;flex-direction:column;justify-content:space-between;gap:18px">
          <div>
            <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap">
              <div style="display:flex;align-items:center;gap:10px">
                <span class="mono" style="font-size:26px;font-weight:750;letter-spacing:-0.02em">${esc(ver)}</span>
                ${pill('运行中', 's0')}
              </div>
              <span class="count-chip">Build ${esc(vi.build_date || '—')}</span>
            </div>

            <div class="kv-list" style="margin-top:16px">
              <div class="kv-row"><span>运行核心</span><b>${esc(vi.runtime_core || 'Rust / Tokio')}</b></div>
              <div class="kv-row"><span>代理引擎</span><b>${esc(vi.proxy_engine || `BuiltInRustProxyCore · ${ALL_NODES.length} 节点`)}</b></div>
              <div class="kv-row"><span>目标平台</span><b>${esc(vi.target_platform || 'Linux')}</b></div>
              <div class="kv-row"><span>配置架构</span><b>${esc(vi.config_schema || 'v4.0-strict')}</b></div>
              <div class="kv-row"><span>最近核对</span><b id="ver-last-checked">${esc(vi.last_checked || '刚刚')}</b></div>
              <div class="kv-row">
                <span>SHA-256</span>
                <span style="display:inline-flex;align-items:center;gap:8px">
                  <code class="mono" style="font-size:12px;color:var(--ink-2)">${sha ? esc(sha.slice(0, 18)) + '…' : '—'}</code>
                  ${sha ? `<button class="btn btn-sm" data-action="copy-sha" data-sha="${esc(sha)}">复制</button>` : ''}
                </span>
              </div>
            </div>
          </div>

          <div class="ver-action-bar" id="ver-action-bar">${renderVersionActionBarHtml()}</div>
        </section>

        <section class="panel ver-changelog-card stagger" style="--i:1;padding:20px 24px">
          <div class="card-head" style="margin-bottom:12px;flex:none"><h3>版本变更记录</h3></div>
          <div class="ver-tabs" id="ver-tabs">
            ${releases.map(r => `<button type="button" class="ver-tab ${curVer === r.ver ? 'on' : ''}" data-sel-ver="${esc(r.ver)}">${esc(r.ver)}</button>`).join('')}
          </div>
          <div class="ver-detail-box" id="ver-detail-box"><div class="ver-detail-stage" id="ver-detail-stage">${renderVersionDetail(curVer)}</div></div>
        </section>
      </div>

      <div class="ver-sub-grid">
        <section class="panel stagger" style="--i:2;padding:22px;display:flex;flex-direction:column;gap:14px">
          <div class="card-head" style="margin-bottom:0"><h3>核心组件与协议矩阵</h3><span class="count-chip">${components.length} 项运行中</span></div>
          <div class="comp-matrix">
            ${components.map(c => `
              <div class="comp-item">
                <div class="comp-item-top"><b>${esc(c.name)}</b>${pill(c.badge || '运行中', c.tone || 's0')}</div>
                <small class="mono">${esc(c.version || '')}</small>
              </div>
            `).join('') || '<div class="muted">暂无组件清单</div>'}
          </div>
        </section>

        <section class="panel stagger" style="--i:3;padding:22px;display:flex;flex-direction:column;justify-content:space-between;gap:14px">
          <div>
            <div class="card-head" style="margin-bottom:10px"><h3>运行实例摘要</h3>${pill('完整', 's0')}</div>
            <div class="kv-list">
              <div class="kv-row"><span>账号池数量</span><b class="mono">${state.accounts.length} 个</b></div>
              <div class="kv-row"><span>代理节点池</span><b class="mono">${ALL_NODES.length} 节点 / ${Math.max(0, SUB_LINKS.length - 1)} 订阅</b></div>
              <div class="kv-row"><span>模型目录数</span><b class="mono">${MODELS.length} 个</b></div>
              <div class="kv-row"><span>配置文件架构</span><b class="mono">${esc(vi.config_schema || 'v4.0-strict')}</b></div>
            </div>
          </div>
          <div style="display:flex;justify-content:flex-end;gap:10px;padding-top:12px;border-top:1px solid var(--border)">
            <button type="button" class="btn btn-sm" data-action="check-version">${icon('shield', 13)}校验完整性</button>
          </div>
        </section>
      </div>
    `;
    const vTabs = $('ver-tabs');
    if (vTabs) {
      let targetLeft = Math.round(vTabs.scrollLeft);
      let wheelRaf = null;
      const stepWheel = () => {
        if (!vTabs.isConnected || vTabs.offsetParent === null) { wheelRaf = null; return; }
        const diff = targetLeft - vTabs.scrollLeft;
        if (Math.abs(diff) < 1) { vTabs.scrollLeft = Math.round(targetLeft); wheelRaf = null; return; }
        vTabs.scrollLeft = Math.round(vTabs.scrollLeft + diff * 0.28);
        wheelRaf = requestAnimationFrame(stepWheel);
      };
      vTabs._cancelWheel = () => { if (wheelRaf) { cancelAnimationFrame(wheelRaf); wheelRaf = null; } };
      vTabs.addEventListener('wheel', ev => {
        if (vTabs.scrollWidth > vTabs.clientWidth && Math.abs(ev.deltaY) > Math.abs(ev.deltaX)) {
          ev.preventDefault();
          const maxLeft = Math.max(0, vTabs.scrollWidth - vTabs.clientWidth);
          targetLeft = Math.round(Math.max(0, Math.min(maxLeft, targetLeft + ev.deltaY * 0.9)));
          if (!wheelRaf) wheelRaf = requestAnimationFrame(stepWheel);
        }
      }, { passive: false });
      vTabs.addEventListener('scroll', () => { if (!wheelRaf) targetLeft = Math.round(vTabs.scrollLeft); }, { passive: true });
    }
    const syncVerHeight = () => {
      const mainCard = document.querySelector('#view-version .ver-main-card');
      const logCard = document.querySelector('#view-version .ver-changelog-card');
      if (!mainCard || !logCard) return;
      if (window.innerWidth <= 1220) {
        logCard.style.removeProperty('--ver-card-h');
        return;
      }
      const h = Math.ceil(mainCard.offsetHeight);
      if (h > 200) logCard.style.setProperty('--ver-card-h', `${h}px`);
    };
    requestAnimationFrame(syncVerHeight);
    if (!window._verHeightBound) {
      window._verHeightBound = true;
      window.addEventListener('resize', () => {
        if (state.page === 'version') syncVerHeight();
      }, { passive: true });
    }
  }

  /* ========================================================================
     6. DRAWERS
     ======================================================================== */
  function cancelDisintegrate(el) {
    if (!el) return;
    el._erodeToken = (el._erodeToken || 0) + 1;
    if (el._dustCanvas) {
      try { el._dustCanvas.remove(); } catch {}
      el._dustCanvas = null;
    }
    delete el.dataset.eroding;
    el.classList.remove('tg-eroding');
    el.style.opacity = '';
    el.style.maskImage = '';
    el.style.webkitMaskImage = '';
  }

  // Telegram-grade directional mask erosion + high-density sand/pixel dust disintegration
  function disintegrateElement(el, opts = {}) {
    if (!el || reducedMotion()) { opts.onEroded?.(); return; }
    const rect = el.getBoundingClientRect();
    if (!rect.width || !rect.height) { opts.onEroded?.(); return; }
    const myToken = (el._erodeToken = (el._erodeToken || 0) + 1);
    if (el._dustCanvas) { try { el._dustCanvas.remove(); } catch {} el._dustCanvas = null; }
    const mode = opts.mode || 'card';
    const accent = opts.accent || '#3fb97a';
    const erodeDur = opts.erodeDur || (mode === 'card' ? 480 : 340);
    const particleLife = opts.particleLife || (mode === 'card' ? 640 : 480);
    const isUp = opts.direction === 'up-right';
    const padL = 24, padR = mode === 'card' ? 120 : 88, padT = mode === 'card' ? 68 : 48, padB = 40;
    const w = rect.width + padL + padR;
    const h = rect.height + padT + padB;
    const dpr = Math.min(opts.dprCap || 2, window.devicePixelRatio || 1);
    const cv = document.createElement('canvas');
    cv.className = 'tg-dust-canvas';
    cv.style.left = (rect.left - padL) + 'px';
    cv.style.top = (rect.top - padT) + 'px';
    cv.style.width = w + 'px';
    cv.style.height = h + 'px';
    cv.width = Math.round(w * dpr);
    cv.height = Math.round(h * dpr);
    document.body.appendChild(cv);
    el._dustCanvas = cv;
    const ctx = cv.getContext('2d');
    ctx.scale(dpr, dpr);

    el.classList.add('tg-eroding');
    const count = opts.count || (mode === 'card' ? 1180 : 340);
    const parts = new Array(count);
    for (let k = 0; k < count; k++) {
      const nx = Math.random();
      const ny = Math.random();
      const x = padL + nx * rect.width;
      const y = padT + ny * rect.height;
      // Synthesize color from real UI structure (rim, text rows, meter/heatmap, glass surface)
      const nearRim = nx < 0.025 || nx > 0.975 || ny < 0.04 || ny > 0.96;
      const isHeader = ny > 0.08 && ny < 0.24 && nx > 0.06 && nx < 0.72;
      const isPill = ny > 0.08 && ny < 0.24 && nx > 0.72 && nx < 0.94;
      const isMeter = mode === 'card' && ((ny > 0.42 && ny < 0.56) || (ny > 0.68 && ny < 0.76)) && nx > 0.06 && nx < 0.94;
      let color;
      if (isPill || (isMeter && Math.random() < 0.58)) color = accent;
      else if (isHeader && Math.random() < 0.65) color = 'rgba(241, 245, 249, 0.95)';
      else if (nearRim) color = 'rgba(203, 213, 225, 0.62)';
      else if (Math.random() < 0.14) color = 'rgba(226, 232, 240, 0.85)';
      else if (Math.random() < 0.18) color = 'rgba(148, 163, 184, 0.74)';
      else color = Math.random() < 0.5 ? 'rgba(51, 65, 85, 0.88)' : 'rgba(30, 41, 59, 0.92)';

      // Erosion front sweeps cleanly across the element; particles detach right at the front
      const waveCoord = isUp ? (nx * 0.68 + (1 - ny) * 0.32) : (nx * 0.78 + ny * 0.22);
      const delay = Math.max(0, (waveCoord + (Math.random() - 0.5) * 0.16) * erodeDur * 0.86);
      const speed = 0.65 + Math.random() * 1.45;
      parts[k] = {
        x, y,
        vx: (mode === 'card' ? 42 : 34) * speed + Math.random() * 44,
        vy: (isUp ? -36 : -22) * speed + (Math.random() - 0.5) * 34,
        size: (mode === 'card' ? 1.45 : 1.3) + Math.random() * 1.55,
        delay,
        life: particleLife * (0.68 + Math.random() * 0.52),
        phase: Math.random() * Math.PI * 2,
        amp: 4 + Math.random() * 10,
        color
      };
    }

    const t0 = performance.now();
    let erodedFired = false;
    const maxDur = erodeDur + particleLife + 120;
    const fallbackRm = setTimeout(() => {
      if (cv.isConnected) cv.remove();
      if (el._dustCanvas === cv) el._dustCanvas = null;
      if (!erodedFired && el._erodeToken === myToken) {
        erodedFired = true;
        opts.onEroded?.();
      }
    }, maxDur + 140);
    function frame(now) {
      if (el._erodeToken !== myToken) {
        clearTimeout(fallbackRm);
        cv.remove();
        if (el._dustCanvas === cv) el._dustCanvas = null;
        return;
      }
      const elapsed = now - t0;
      // Drive synchronized CSS mask erosion ONLY before onEroded fires, so reused elements never get re-hidden
      if (!erodedFired && el.isConnected) {
        const ep = Math.min(1, elapsed / erodeDur);
        const cut = ep * 124 - 16;
        const angle = isUp ? '72deg' : '106deg';
        const mask = `linear-gradient(${angle}, transparent ${cut.toFixed(1)}%, rgba(0,0,0,0.45) ${(cut + 7).toFixed(1)}%, #000 ${(cut + 18).toFixed(1)}%)`;
        el.style.webkitMaskImage = mask;
        el.style.maskImage = mask;
        if (ep >= 1) el.style.opacity = '0';
      }
      if (!erodedFired && elapsed >= erodeDur * 0.96) {
        erodedFired = true;
        opts.onEroded?.();
      }

      ctx.clearRect(0, 0, w, h);
      let alive = 0;
      for (let k = 0; k < count; k++) {
        const p = parts[k];
        const dt = elapsed - p.delay;
        if (dt < 0) { alive++; continue; }
        const prog = dt / p.life;
        if (prog >= 1) continue;
        alive++;
        const sec = dt * 0.001;
        const drag = 1 - Math.pow(1 - prog, 2.2);
        const curlX = Math.sin(sec * 5.2 + p.phase) * p.amp * prog;
        const curlY = Math.cos(sec * 4.6 + p.phase) * p.amp * 0.85 * prog;
        const px = p.x + p.vx * drag + curlX;
        const py = p.y + p.vy * drag - drag * drag * (isUp ? 22 : 12) + curlY;
        const flash = prog < 0.14 ? (0.85 + prog * 1.1) : 1;
        const alpha = Math.max(0, (1 - prog * prog) * flash);
        const sz = p.size * (1 - prog * 0.42);
        ctx.globalAlpha = Math.min(1, alpha);
        ctx.fillStyle = p.color;
        ctx.fillRect(px - sz * 0.5, py - sz * 0.5, sz, sz);
      }
      ctx.globalAlpha = 1;
      if (alive > 0 && elapsed < maxDur) requestAnimationFrame(frame);
      else {
        clearTimeout(fallbackRm);
        cv.remove();
        if (el._dustCanvas === cv) el._dustCanvas = null;
      }
    }
    requestAnimationFrame(frame);
  }

  function revokeDeviceWithParticles(devId, btnEl) {
    if (btnEl?.dataset.busy === '1') return;
    if (btnEl) { btnEl.dataset.busy = '1'; btnEl.disabled = true; }
    const runAnim = () => {
      const row = btnEl?.closest('.kv-row');
      const listWrap = row?.parentElement;
      const commit = () => {
        const siblings = listWrap ? [...listWrap.querySelectorAll('.kv-row')].filter(el => el !== row) : [];
        const firstTops = new Map(siblings.map(el => [el, el.getBoundingClientRect().top]));
        state.settings.devices = state.settings.devices.filter(d => d.id !== devId);
        if (row) row.remove();
        if (listWrap && !siblings.length) {
          listWrap.innerHTML = '<div class="d-notice morph-item">暂无已配对设备</div>';
        } else if (!reducedMotion() && siblings.length) {
          siblings.forEach(el => {
            const dy = firstTops.get(el) - el.getBoundingClientRect().top;
            if (Math.abs(dy) > 0.5) { el.style.transition = 'none'; el.style.transform = `translate3d(0, ${dy}px, 0)`; }
          });
          void listWrap?.offsetHeight;
          requestAnimationFrame(() => {
            siblings.forEach(el => {
              if (!el.style.transform) return;
              el.style.transition = 'transform 0.46s cubic-bezier(0.22, 1, 0.36, 1)';
              el.style.transform = 'translate3d(0, 0, 0)';
              setTimeout(() => { el.style.transition = ''; el.style.transform = ''; }, 500);
            });
          });
        }
        const cntChip = document.querySelector('.pair-devices-card .count-chip');
        if (cntChip) cntChip.textContent = `${state.settings.devices.length} 台`;
        sonner('已吊销该移动设备');
      };
      if (!row || reducedMotion()) { commit(); return; }
      disintegrateElement(row, { mode: 'row', direction: 'up-right', accent: '#6b9bd2', erodeDur: 340, particleLife: 480, onEroded: commit });
    };
    if (!window.WB_BRIDGE?.isLive) { runAnim(); return; }
    window.WB_BRIDGE.revokeDevice(devId)
      .then(() => runAnim())
      .catch(err => {
        if (btnEl && btnEl.isConnected) { delete btnEl.dataset.busy; btnEl.disabled = false; }
        sonner(err.message || '吊销设备失败', 'error');
      });
  }

  function deleteAccountWithParticles(accId) {
    const a = getAcc(accId);
    if (!a) return;
    const accUid = a.uid;
    const accName = a.name;
    const accentColors = ['#3fb97a', '#d65a62', '#d99b38', '#8b5cf6', '#94a3b8', '#6b9bd2'];
    const accColor = accentColors[a.s] || '#3fb97a';
    closeDrawer();
    const needNav = state.page !== 'people';
    if (needNav) {
      state.accFilter = 'all';
      state.accQuery = '';
      navTo('people');
    } else if (!document.querySelector(`[data-acc-card="${accId}"]`)) {
      state.accFilter = 'all';
      state.accQuery = '';
      renderPeople();
    }
    const startDelay = needNav ? 320 : 200;
    setTimeout(() => {
      const liveAcc = state.accounts.find(x => (accUid ? x.uid === accUid : x.i === accId));
      const effId = liveAcc ? liveAcc.i : accId;
      const card = document.querySelector(`[data-acc-card="${effId}"]`);
      const commitRemove = () => {
        const host = $('acc-grid-host');
        const siblings = host ? [...host.querySelectorAll('.acc-card')].filter(el => el !== card) : [];
        const firstRects = new Map(siblings.map(el => [el, el.getBoundingClientRect()]));
        const realIdx = state.accounts.findIndex(x => accUid ? x.uid === accUid : x.i === effId);
        if (realIdx >= 0) {
          state.accounts.splice(realIdx, 1);
          if (realIdx < PACKAGES.length) PACKAGES.splice(realIdx, 1);
        }
        state.pausedMap.delete(effId);
        state.accounts.forEach((x, ni) => { x.i = ni; });
        TASKS.forEach(t => {
          t.done = t.done.filter(id => id !== effId);
          t.skipped = t.skipped.filter(id => id !== effId);
          t.failed = t.failed.filter(id => id !== effId);
          t.waiting = t.waiting.filter(id => id !== effId);
          t.total = Math.max(0, state.accounts.length);
          t.processed = Math.min(t.total, t.done.length + t.waiting.length + t.skipped.length);
        });
        if (card) card.remove();
        if (host && !siblings.length) {
          host.innerHTML = '<div class="panel morph-item" style="grid-column:1/-1;padding:44px;text-align:center;color:var(--muted)">账号池暂无账号</div>';
        }
        if (!reducedMotion() && siblings.length) {
          siblings.forEach(el => {
            const f = firstRects.get(el);
            const l = el.getBoundingClientRect();
            const dx = f.left - l.left;
            const dy = f.top - l.top;
            if (Math.abs(dx) > 0.5 || Math.abs(dy) > 0.5) {
              el.style.transition = 'none';
              el.style.transform = `translate3d(${dx}px, ${dy}px, 0)`;
            }
          });
          void host?.offsetHeight;
          requestAnimationFrame(() => {
            siblings.forEach(el => {
              if (!el.style.transform) return;
              el.style.transition = 'transform 0.54s cubic-bezier(0.22, 1, 0.36, 1)';
              el.style.transform = 'translate3d(0, 0, 0)';
              const clean = () => { el.style.transition = ''; el.style.transform = ''; el.removeEventListener('transitionend', clean); };
              el.addEventListener('transitionend', clean);
              setTimeout(clean, 600);
            });
          });
        }
        const t = totals();
        if ($('people-avail-chip')) $('people-avail-chip').textContent = `${t.available}/${state.accounts.length}`;
        if ($('people-credit-chip')) $('people-credit-chip').textContent = `已知积分 ${fmtTotalCredit(t.credit)}`;
        if ($('people-all-btn')) $('people-all-btn').textContent = `全部 ${state.accounts.length}`;
        if ($('people-issue-btn')) $('people-issue-btn').textContent = `需关注 ${state.accounts.length - t.available}`;
        if ($('people-ok-btn')) $('people-ok-btn').textContent = `正常 ${t.available}`;
        positionSegments($('view-people'));
        drawMenu(false);
        sonner(`已删除账号「${accName}」`);
      };
      if (!card || reducedMotion()) { commitRemove(); return; }
      card.scrollIntoView({ behavior: 'smooth', block: 'center' });
      setTimeout(() => {
        disintegrateElement(card, { mode: 'card', accent: accColor, erodeDur: 480, particleLife: 640, onEroded: commitRemove });
      }, 100);
    }, startDelay);
  }

  function formatCooldownRemain(sec) {
    const s = Math.max(0, Math.round(Number(sec || 0)));
    if (s >= 3600) {
      const h = Math.floor(s / 3600);
      const m = Math.floor((s % 3600) / 60);
      const r = s % 60;
      return `${h}h ${String(m).padStart(2, '0')}m ${String(r).padStart(2, '0')}s`;
    }
    if (s >= 60) {
      const m = Math.floor(s / 60);
      const r = s % 60;
      return `${m}m ${String(r).padStart(2, '0')}s`;
    }
    return `${s}s`;
  }

  function formatCooldownState(a) {
    const hasGlobal = !!(a?.cooldownUntil && Number(a.cooldownRemainingSec || 0) > 0);
    const hasDemote = !!(a?.demoted && Number(a.demotedRemainingSec || 0) > 0);
    const list = Array.isArray(a?.modelCooldowns)
      ? a.modelCooldowns.filter(x => x && x.model && Number(x.remaining_sec ?? 0) > 0)
      : [];
    const totalCount = (hasGlobal ? 1 : 0) + (hasDemote ? 1 : 0) + list.length;
    const summaryParts = [];
    if (hasDemote) summaryParts.push('降权中');
    if (hasGlobal) summaryParts.push('全账号冷却');
    if (list.length) summaryParts.push(`${list.length} 个模型`);
    const summary = summaryParts.length ? summaryParts.join(' · ') : '无冷却';
    if (!totalCount) {
      return {
        summary,
        html: '<div class="muted" style="font-size:12px;padding:4px 0">暂无冷却或降权记录</div>'
      };
    }
    const rows = [];
    if (hasDemote) {
      const exp = a.demotedUntilCst || (a.demotedUntil ? String(a.demotedUntil).slice(5, 19).replace('T', ' ') : '—');
      rows.push(`<div class="cd-row">
        <span class="cd-model" style="color:#b392f0">断流降权（不冷却）</span>
        <span class="cd-meta mono"><b class="cd-exp">${esc(exp)}</b><em class="cd-rem">${formatCooldownRemain(a.demotedRemainingSec)}</em></span>
      </div>`);
    }
    if (hasGlobal) {
      const exp = a.cooldownUntilCst || String(a.cooldownUntil).slice(5, 19).replace('T', ' ');
      rows.push(`<div class="cd-row is-global">
        <span class="cd-model">全账号冷却</span>
        <span class="cd-meta mono"><b class="cd-exp">${esc(exp)}</b><em class="cd-rem">${formatCooldownRemain(a.cooldownRemainingSec)}</em></span>
      </div>`);
    }
    list.forEach(item => {
      const exp = item.until_cst || (item.until ? String(item.until).slice(5, 19).replace('T', ' ') : '—');
      rows.push(`<div class="cd-row">
        <span class="cd-model mono fade-trunc" title="${esc(item.model)}">${esc(item.model)}</span>
        <span class="cd-meta mono"><b class="cd-exp">${esc(exp)}</b><em class="cd-rem">${formatCooldownRemain(item.remaining_sec)}</em></span>
      </div>`);
    });
    return { summary, html: `<div class="cd-list">${rows.join('')}</div>` };
  }

  function updateAccountDrawerCooldowns(a) {
    if (!a) return;
    const sumEl = $('acc-cd-summary');
    const bodyEl = $('acc-drawer-cooldown-body');
    if (!sumEl && !bodyEl) return;
    const st = formatCooldownState(a);
    if (sumEl && sumEl.textContent !== st.summary) sumEl.textContent = st.summary;
    if (bodyEl && bodyEl.innerHTML !== st.html) {
      bodyEl.innerHTML = st.html;
      refreshOverflowFades(bodyEl);
    }
  }

  function openAccountDrawer(idx, replace = false) {
    const a = getAcc(idx);
    if (!a) return;
    const reqTotal = a.ok + a.bad;
    const succRate = reqTotal ? (a.ok / reqTotal * 100).toFixed(1) + '%' : '—';
    const nodeIdx = ALL_NODES.findIndex(([nm, , , nid]) => (a.nodeId && nid === a.nodeId) || nm === a.node);
    const hm = buildAccountHeatmapHtml(a, false);
    const lowQ = isAccLowQuota(a);
    const showForceBtn = lowQ && !a.disabled && !a.importCooldown && a.s !== 1 && a.s !== 2 && a.s !== 6 && a.s !== 8 && a.s !== 9 && !a.hardCooldown && !(a.cooldownRemainingSec > 0);
    const curRng = state.accDrawerRange === '30D' ? '30D' : '7D';
    const trend = buildAccountCreditTrend(a, curRng);
    const cdState = formatCooldownState(a);
    openDrawer(a.name, `
      <div class="drawer-stats">
        <div class="d-stat"><span>剩余积分</span><b class="${lowQ ? 'amber' : ''}">${fmtAccCredit(a)}</b></div>
        <div class="d-stat"><span>今日奖励</span><b class="green">${a.bonus ? '+' + a.bonus : '—'}</b></div>
        <div class="d-stat"><span>出口延迟</span><b style="color:${a.nodeId ? latencyColor(a.ping) : 'var(--muted)'}">${a.nodeId ? (a.ping === null ? '超时' : a.ping + 'ms') : '—'}</b></div>
        <div class="d-stat"><span>累计成功率</span><b>${succRate}</b></div>
      </div>
      <div class="d-card">
        <div class="d-card-head"><span>24 小时请求成功方块进度条</span><span class="mono muted" style="font-weight:500">${a.ok} 成功 · ${a.bad} 失败</span></div>
        <div class="heatmap" aria-label="24小时状态方块">${hm}</div>
      </div>
      <div class="d-card">
        <div class="d-card-head">
          <span>账号积分趋势</span>
          <div class="seg" id="acc-drawer-seg">
            <button type="button" class="${curRng === '7D' ? 'on' : ''}" data-acc-drange="7D:${a.i}">7 天</button>
            <button type="button" class="${curRng === '30D' ? 'on' : ''}" data-acc-drange="30D:${a.i}">30 天</button>
          </div>
        </div>
        <div id="acc-drawer-chart-box" class="pts-drawer-chart-wrap">${trend.hasHist
          ? interactiveLineChart({ values: trend.values, labels: trend.labels, color: trend.color, unit: ' 积分', w: 460, h: 158 })
          : '<div class="muted" style="text-align:center;font-size:12px">暂无足够历史余额轨迹</div>'}</div>
        <div class="chart-axis" id="acc-drawer-axis">${trend.axisLabels.map(l => `<span>${esc(l)}</span>`).join('')}</div>
      </div>
      <div class="d-card">
        <div class="d-card-head"><span>绑定出口节点</span><button type="button" class="btn btn-sm" data-acc-swap="${a.i}">${a.nodeId ? '更换出口' : '绑定出口'}</button></div>
        <div class="d-stat d-jump" style="min-width:0;overflow:hidden" data-acc-swap="${a.i}">
          <span>当前出口</span>
          <b class="sky node-truncate" title="${esc(a.node || '未绑定（点击绑定）')}">${esc(a.node || '未绑定（点击绑定）')}</b>
        </div>
      </div>
      <div class="d-card">
        <div class="d-card-head"><span>状态信息</span><span class="mono muted">${esc(a.source)}</span></div>
        <div class="kv-row"><span>账号 UID</span><b class="mono">${esc(a.uid)}</b></div>
        <div class="kv-row"><span>最近活跃</span><b${a.lastSeenAt ? ` title="${esc(new Date(a.lastSeenAt).toLocaleString('zh-CN', { hour12: false }))}"` : ''}>${esc(a.time || '—')}</b></div>
        <div class="kv-row"><span>账号总计存活</span><b class="mono"${a.accountCreatedAt ? ` title="起始记录：${esc(new Date(a.accountCreatedAt).toLocaleString('zh-CN', { hour12: false }))}（按该账号手机号首次记录累计）"` : ''}>${esc(formatDurationAlive(a.accountAgeSec, a.accountCreatedAt))}</b></div>
        <div class="kv-row"><span>当前凭证存活</span><b class="mono"${a.credentialCreatedAt ? ` title="签发时间：${esc(new Date(a.credentialCreatedAt).toLocaleString('zh-CN', { hour12: false }))}${a.credentialExpiresAt ? ` · 到期：${esc(new Date(a.credentialExpiresAt).toLocaleString('zh-CN', { hour12: false }))}` : ''}"` : ''}>${esc(formatDurationAlive(a.credentialAgeSec, a.credentialCreatedAt))}</b></div>
        <div style="display:flex;gap:8px;margin-top:10px;align-items:center">
          <div class="input-wrap" style="flex:1"><input id="acc-notes-input" type="text" autocomplete="off" data-lpignore="true" data-1p-ignore="true" value="${esc(a.history || '')}" placeholder="添加账号备注"></div>
          <button type="button" class="btn btn-sm" data-action="save-acc-notes" data-acc-id="${a.i}">保存备注</button>
        </div>
      </div>
      <div class="d-card" id="acc-drawer-cooldown-card">
        <div class="d-card-head"><span>冷却模型与到期时间</span><span class="mono muted" id="acc-cd-summary">${esc(cdState.summary)}</span></div>
        <div id="acc-drawer-cooldown-body">${cdState.html}</div>
      </div>
    `, {
      _accUid: a.uid,
      replace,
      avatar: icon('people', 16),
      pill: `<span class="acc-pills">${renderAccountPills(a, false)}</span>`,
      foot: `<div style="display:flex;gap:8px;width:100%;justify-content:space-between;flex-wrap:wrap">
        <div style="display:flex;gap:8px;flex-wrap:wrap">
          <button type="button" class="btn btn-sm" data-action="refresh-account-credits" data-acc-id="${a.i}">${icon('reset', 13)}校准余额</button>
          <button type="button" class="btn btn-sm" data-action="export-account" data-acc-id="${a.i}">${icon('download', 13)}导出 JSON</button>
          ${showForceBtn ? `<button type="button" class="btn btn-sm" data-action="force-enable-account" data-acc-id="${a.i}" data-enable="${a.forceEnabled ? '0' : '1'}">${a.forceEnabled ? '取消强行启用' : '强行启用'}</button>` : ''}
        </div>
        <button type="button" class="btn btn-sm btn-danger" data-action="delete-account" data-acc-id="${a.i}">${icon('trash', 13)}删除账号</button>
      </div>`
    });
  }

  function renderAccAddStageContent() {
    const tab = state.accAddTab || 'oauth';
    const freeNodes = ALL_NODES.filter(([_n, p, _u, id]) => p !== null && !state.accounts.some(a => a.nodeId === id));
    const nodePool = freeNodes.slice(0, 24);
    if (!nodePool.some(([_n, _p, _u, id]) => id === state.oauthNodeId)) {
      state.oauthNodeId = nodePool.length ? (nodePool[0][3] || '') : '';
    }
    const nodeChips = nodePool.map(([n, p, _u, id]) => {
      const active = state.oauthNodeId === id;
      return `<button type="button" class="oauth-node-chip ${active ? 'on' : ''}" data-oauth-node="${esc(id || '')}">
        <span>${esc(n)}</span>
        <b class="mono" style="font-size:11px;flex:none;color:${latencyColor(p)}">${p === null ? '超时' : p + 'ms'}</b>
      </button>`;
    }).join('') || '<div class="muted" style="grid-column:1/-1;font-size:12px">暂无可用空闲节点，请先在「账号出口」刷新或释放空闲节点后再授权</div>';
    if (tab === 'oauth') {
      const isGlobal = state.oauthRealm === 'global';
      return `<div class="d-card" style="display:grid;gap:14px">
          <div class="d-card-head" style="margin-bottom:0"><span>OAuth 授权登录</span></div>
          <div>
            <div class="field-label" style="margin-bottom:6px"><span>账号域</span></div>
            <div class="oauth-realm-grid">
              <button type="button" class="oauth-realm-btn ${!isGlobal ? 'on' : ''}" data-oauth-realm="cn_personal">
                <b>CN 国内版</b><small>支持每日签到与成长任务</small>
              </button>
              <button type="button" class="oauth-realm-btn ${isGlobal ? 'on' : ''}" data-oauth-realm="global">
                <b>GLOBAL 国际版</b><small>仅推理路由，跳过成长任务</small>
              </button>
            </div>
          </div>
          <label class="field"><div class="field-label"><span>账号备注名</span></div><div class="input-wrap"><input id="oauth-acc-name" type="text" autocomplete="off" data-lpignore="true" data-1p-ignore="true" placeholder="留空自动使用账号昵称"></div></label>
          <div>
            <div class="field-label" style="margin-bottom:6px"><span>绑定出口节点（直接点选）</span><span class="mono muted" style="font-size:11px">${freeNodes.length} 个空闲</span></div>
            <div class="oauth-node-chips">${nodeChips}</div>
          </div>
          <button type="button" class="btn-primary" data-action="gen-oauth-link">${icon('link', 14)}获取授权登录链接</button>
          ${state.oauthLink ? (() => {
            const safeUrl = /^https?:\/\//i.test(String(state.oauthLink).trim()) ? String(state.oauthLink).trim() : '';
            return `
            <div class="d-notice" style="margin:0;display:grid;gap:8px">
              <div style="display:flex;justify-content:space-between;align-items:center"><b style="color:var(--accent);font-size:12px">授权链接已生成${state.oauthStatus ? ' · ' + esc(state.oauthStatus) : ''}</b><button type="button" class="btn btn-sm" data-action="copy-str" data-str="${esc(state.oauthLink)}">复制链接</button></div>
              ${safeUrl ? `<a href="${esc(safeUrl)}" target="_blank" rel="noopener" class="mono" style="font-size:12px;color:var(--sky);word-break:break-all;text-decoration:underline">${esc(safeUrl)}</a>` : `<span class="mono" style="font-size:12px;color:var(--muted);word-break:break-all">${esc(state.oauthLink)}</span>`}
            </div>`;
          })() : ''}
        </div>`;
    }
    const isoAccounts = state.accounts.filter(a => a.s === 1 && a.uid);
    if (!Array.isArray(state.exportSelectedUids)) {
      state.exportSelectedUids = isoAccounts.map(a => a.uid);
    } else {
      const validSet = new Set(isoAccounts.map(a => a.uid));
      state.exportSelectedUids = state.exportSelectedUids.filter(u => validSet.has(u));
    }
    const selSet = new Set(state.exportSelectedUids);
    const isoListHtml = isoAccounts.length ? isoAccounts.map(a => {
      const checked = selSet.has(a.uid) ? ' checked' : '';
      return `<label class="export-iso-row">
        <input type="checkbox" data-export-uid="${esc(a.uid)}"${checked}>
        <div class="export-iso-meta">
          <b>${esc(a.name)}</b>
          <span>${esc(a.uid.slice(0, 8))}</span>
        </div>
        ${pill('令牌隔离', 's1')}
      </label>`;
    }).join('') : '<div class="d-notice" style="margin:0">当前没有令牌隔离的账号</div>';
    return `<div style="display:grid;gap:12px">
      <div class="d-card" style="display:grid;gap:14px">
        <div class="d-card-head" style="margin-bottom:0"><span>本地文件导入</span></div>
        <input type="file" id="acc-file-input" accept=".json,.zip,.txt,.csv" multiple hidden>
        <div class="dropzone" id="acc-dropzone" data-action="pick-acc-file">
          ${icon('upload', 26)}
          <b>${state.uploadedFileName ? esc(state.uploadedFileName) : '点击选择或拖拽本地 JSON / ZIP 文件'}</b>
        </div>
      </div>
      <div class="d-card" style="display:grid;gap:12px">
        <div class="d-card-head" style="margin-bottom:0">
          <span>文件导出 · 令牌隔离账号</span>
          <span class="count-chip" id="export-iso-count">已选 ${selSet.size}/${isoAccounts.length}</span>
        </div>
        ${isoAccounts.length ? `
          <div style="display:flex;align-items:center;justify-content:flex-end;gap:6px">
            <button type="button" class="btn btn-sm" data-action="export-iso-all">全选</button>
            <button type="button" class="btn btn-sm" data-action="export-iso-none">全不选</button>
          </div>
        ` : ''}
        <div class="export-iso-list">${isoListHtml}</div>
        ${isoAccounts.length ? `
          <button type="button" class="btn-primary btn-sm" id="export-iso-zip-btn" data-action="export-isolated-zip"${selSet.size ? '' : ' disabled'}>${icon('download', 13)}打包导出 ZIP</button>
        ` : ''}
      </div>
    </div>`;
  }

  function renderAccAddBody() {
    const tab = state.accAddTab || 'oauth';
    return `
      <div class="seg" id="acc-add-seg" style="margin-bottom:14px">
        <button type="button" class="${tab === 'oauth' ? 'on' : ''}" data-acc-add-tab="oauth">授权登录</button>
        <button type="button" class="${tab === 'file' ? 'on' : ''}" data-acc-add-tab="file">文件导入</button>
      </div>
      <div class="sched-stage-wrap"><div id="acc-add-stage">${renderAccAddStageContent()}</div></div>
    `;
  }

  function openAccountAddDrawer(replace = false) {
    const tab = state.accAddTab || 'oauth';
    const foot = tab === 'oauth'
      ? ''
      : `<button class="btn-primary btn-sm" data-action="submit-acc-file">确认导入文件</button>`;
    openDrawer('账号管理', renderAccAddBody(), {
      avatar: icon('people', 16),
      pill: pill(tab === 'oauth' ? '授权登录' : '导入 / 导出', 's5'),
      foot,
      replace
    });
  }

  function openSwapDrawer(idx) {
    const a = getAcc(idx);
    if (!a) return;
    const candidates = ALL_NODES
      .map(([name, ping, _uri, id, _sub, region, protocol], j) => ({ name, ping, id, region: region || protocol || '', j }))
      .filter(n => !state.accounts.some(x => (x.nodeId && n.id) ? x.nodeId === n.id : (!x.nodeId && x.node === n.name)) && n.ping !== null)
      .sort((x, y) => x.ping - y.ping);
    openDrawer(`更换出口 · ${a.name}`, `
      <div class="d-card">
        <div class="d-card-head"><span>当前绑定节点</span>${a.ping === null ? pill('超时', 's1') : pill(a.ping + ' ms', a.ping >= 800 ? 's2' : 's0')}</div>
        <div class="kv-row"><span>节点名称</span><b>${esc(a.node || '未绑定')}</b></div>
        <div class="kv-row"><span>账号状态</span><b>${esc(accountPillMeta(a).allText || accountPillMeta(a).text)}</b></div>
      </div>
      <div class="d-card">
        <div class="d-card-head"><span>可选空闲节点（按延迟升序）</span><span class="count-chip">${candidates.length} 可用</span></div>
        ${a.nodeId ? `<button type="button" class="d-option" data-action="unbind-account-node" data-acc-id="${idx}"><span style="display:flex;align-items:center;gap:9px">${icon('close', 14)}<b>解除绑定（进入未绑定冷却）</b></span><span class="muted" style="font-size:12px">解绑</span></button>` : ''}
        ${candidates.map((n, k) => `
          <button type="button" class="d-option" data-apply-node="${idx}:${n.j}">
            <span style="display:flex;align-items:center;gap:9px">${icon('node', 15)}<span><b>${esc(n.name)}</b>${k === 0 ? ' <span class="vtag feat">推荐最低延迟</span>' : ''}</span></span>
            <span class="mono" style="font-size:13px;color:${latencyColor(n.ping)}">${n.ping} ms</span>
          </button>
        `).join('') || '<div class="d-notice">暂无空闲节点可切换</div>'}
      </div>
    `, {
      avatar: icon('swap', 16),
      pill: pill('热切换', 's5')
    });
  }

  function openPackageDrawer(idx) {
    const a = getAcc(idx);
    if (!a) return;
    const exp = buildAccountPackageExpirySeries(idx);
    const packs = exp.packs;
    const lowQ = isAccLowQuota(a);
    const urgent3 = packs.filter(p => p.days != null && p.days <= 3).reduce((s, p) => s + Number(p.remain || 0), 0);
    const soon7 = packs.filter(p => p.days != null && p.days <= 7).reduce((s, p) => s + Number(p.remain || 0), 0);

    openDrawer(`积分包到期分布 · ${a.name}`, `
      <div class="drawer-stats">
        <div class="d-stat"><span>当前余额</span><b class="${lowQ ? 'amber' : ''}">${fmtAccCredit(a)}</b></div>
        <div class="d-stat"><span>3天内到期</span><b class="${urgent3 > 0 ? 'red' : ''}">${fmt(Math.round(urgent3))}</b></div>
        <div class="d-stat"><span>7天内到期</span><b class="${soon7 > 0 ? 'amber' : ''}">${fmt(Math.round(soon7))}</b></div>
        <div class="d-stat"><span>生效包</span><b>${packs.length} 个</b></div>
      </div>
      <div class="d-card">
        <div class="d-card-head">
          <span>积分包到期时间分布</span>
          <span class="mono muted" style="font-size:11px;white-space:nowrap">横轴：到期时间 · 纵轴：积分数</span>
        </div>
        <div id="pts-drawer-chart-box" class="pts-drawer-chart-wrap">${exp.hasData
          ? interactiveLineChart({ values: exp.values, labels: exp.labels, color: '#3fb97a', unit: ' 积分', yMinZero: true, w: 460, h: 170 })
          : '<div class="muted" style="text-align:center;font-size:12px">暂无</div>'}</div>
        <div class="chart-axis" id="pts-d-axis">${exp.labels.map(l => `<span>${esc(l)}</span>`).join('')}</div>
      </div>
      <div class="d-card">
        <div class="d-card-head"><span>积分包到期明细</span></div>
        ${packs.map(p => {
          const pct = Math.round(p.remain / Math.max(1, p.total) * 100);
          const tone = p.days <= 3 ? 's1' : p.days <= 7 ? 's2' : 's0';
          const col = p.days <= 3 ? 'var(--err)' : p.days <= 7 ? 'var(--task-skip)' : 'var(--accent)';
          return `<div style="padding:11px 0;border-top:1px solid var(--border)">
            <div class="pkg-row-head"><b class="fade-trunc">${esc(p.name)}</b>${pill('剩 ' + p.days + ' 天', tone)}</div>
            <div style="display:flex;justify-content:space-between;font-size:12px;color:var(--muted);margin:5px 0 6px;white-space:nowrap"><span class="mono">${fmt(Math.round(p.remain))} / ${fmt(Math.round(p.total))}</span><span class="mono">${pct}%</span></div>
            <div class="stacked-meter thin"><span class="sm-seg" style="width:${pct}%;background:${col}"></span></div>
          </div>`;
        }).join('') || '<div class="d-notice">暂无生效积分包</div>'}
      </div>
    `, {
      avatar: icon('pie', 16),
      pill: pill(isAccEstimated(a) ? '估算' : (a.source || '待校准'), a.credit === null ? 's4' : isAccEstimated(a) ? 's2' : 's0')
    });
  }

  function buildTaskDrawerRowsHtml(t, effMode, focusAccIdx = -1) {
    const isTravel = t.key === 'travel';
    const allRows = getTaskScheduleList(t).slice().sort((a, b) => {
      const ka = (isTravel && effMode === 'rec' && a.recTime) ? a.recTime : ((a.time && a.time !== '--:--') ? a.time : '99:99');
      const kb = (isTravel && effMode === 'rec' && b.recTime) ? b.recTime : ((b.time && b.time !== '--:--') ? b.time : '99:99');
      return ka.localeCompare(kb) || a.rank - b.rank || (a.acc.name || '').localeCompare(b.acc.name || '');
    });
    return {
      count: allRows.length,
      html: allRows.map((r, k) => {
        const isDone = r.cat === 'done';
        const hasTaskDelta = isDone && r.credits_delta !== null && r.credits_delta !== undefined && Number.isFinite(Number(r.credits_delta));
        const bVal = hasTaskDelta ? Math.round(Number(r.credits_delta)) : 0;
        const bonusText = hasTaskDelta ? (bVal > 0 ? `+${fmt(bVal)}` : '0') : '—';
        const bonusCls = !hasTaskDelta ? ' is-dash' : (bVal > 0 ? ' is-pos' : '');
        const tipAttr = r.reason ? ` title="${esc(r.reason)}"` : '';
        const showTime = (isTravel && effMode === 'rec') ? (r.recTime || '—') : r.time;
        return `
        <button type="button" class="sched-row ${r.acc.i === focusAccIdx ? 'is-focus' : ''}" style="--i:${Math.min(k, 20)}"${tipAttr} ${r.acc.i >= 0 ? `data-acc-detail="${r.acc.i}"` : ''}>
          <div class="sched-time">
            <strong>${esc(showTime)}</strong>
          </div>
          <div class="sched-acc">
            <b class="fade-trunc">${esc(r.acc.name)}</b>
          </div>
          <span class="sched-bonus${bonusCls}">${esc(bonusText)}</span>
          ${pill(r.st, r.tone)}
        </button>`;
      }).join('') || '<div class="d-notice">当前暂无账号排程</div>'
    };
  }

  function openTaskDrawer(i, focusAccIdx = -1, travelMode = null, replace = false) {
    const t = TASKS[i];
    if (!t) return;
    const isTravel = t.key === 'travel';
    const effMode = isTravel ? (travelMode || getEffectiveTravelWin(t)) : 'exec';
    const cstNow = new Date(Date.now() + 8 * 3600000);
    const nowPct = (((cstNow.getUTCHours() * 60) + cstNow.getUTCMinutes()) / 14.4).toFixed(1);
    const fillCls = taskTimelineFillCls(t);
    const runtimeFailCnt = Number(t.fail ?? (Array.isArray(t.failed) ? t.failed.length : 0));
    const offTitle = t.in_off_window ? '' : `不在官方执行窗（${t.offWin} CST）内，禁止执行`;
    const isWrapLeft = !!(t.ww2 > 0 && t.wl <= 0.01);
    const isWrapRight = !!(t.ww2 > 0 && (t.wl2 + t.ww2) >= 99.5);
    const wrapStyle = isWrapRight ? `left:auto;right:0;width:${t.ww2}%` : `left:${t.wl2}%;width:${t.ww2}%`;
    const rowsData = buildTaskDrawerRowsHtml(t, effMode, focusAccIdx);
    openDrawer(t.name, `
      <div class="drawer-stats">
        <div class="d-stat"><span>已处理</span><b>${t.processed}/${t.total}</b></div>
        <div class="d-stat"><span>待回收</span><b class="${isTravel ? 'sky' : 'muted'}">${isTravel ? (t.waiting_claim ?? t.waiting.length) : '—'}</b></div>
        <div class="d-stat"><span>跳过 / 报错</span><b><em class="amber" style="font-style:normal">${t.skip}</em> <em style="font-style:normal;color:var(--ink)">/</em> <em class="red" style="font-style:normal">${runtimeFailCnt}</em></b></div>
        <div class="d-stat"><span>本轮耗时</span><b>${esc(t.duration || '—')}</b></div>
      </div>
      <div class="d-card">
        <div class="d-card-head">
          <span id="drawer-tl-head">${isTravel ? (effMode === 'rec' ? '回收窗时间轴' : '执行窗时间轴') : '执行窗时间轴'}</span>
          ${isTravel ? `<div class="tq-win-tabs" id="drawer-tl-tabs">
            <button type="button" class="tq-win-tab is-exec${effMode === 'exec' ? ' on' : ''}" data-travel-drawer-win="${i}:exec">执行窗</button>
            <button type="button" class="tq-win-tab is-rec${effMode === 'rec' ? ' on' : ''}" data-travel-drawer-win="${i}:rec">回收窗</button>
          </div>` : `<span class="mono muted">官方 ${t.offWin}</span>`}
        </div>
        <div class="timeline-axis"><span>00:00</span><span>06:00</span><span>12:00</span><span>18:00</span><span>24:00</span></div>
        <div class="timeline-track" style="--wl:${t.wl}%;--ww:${t.ww}%;${t.recWin ? `--rwl:${t.recWl}%;--rww:${t.recWw}%;` : ''}--now:${nowPct}%;margin-top:6px">
          ${buildTimelineMarksHtml(t, false, true)}
          <span class="timeline-fill${isWrapLeft ? ' is-wrap-left' : ''} ${fillCls}${isTravel ? ` is-clickable${effMode === 'exec' ? ' is-selected' : ''}` : ''}" id="drawer-tl-exec"${isTravel ? ` data-travel-drawer-win="${i}:exec" title="点击切换到执行窗"` : ''}></span>
          ${t.ww2 > 0 ? `<span class="timeline-fill is-wrap${isWrapRight ? ' is-wrap-right' : ''} ${fillCls}" style="${wrapStyle}"></span>` : ''}
          ${t.recWin ? `<span class="timeline-recover${t.rec_lit ? ' active' : ''}${isTravel ? ` is-clickable${effMode === 'rec' ? ' is-selected' : ''}` : ''}" id="drawer-tl-rec"${isTravel ? ` data-travel-drawer-win="${i}:rec" title="点击切换到回收窗"` : ''}></span>` : ''}
          <span class="timeline-now"></span>
        </div>
        <div class="muted" style="font-size:12px;margin-top:8px;white-space:nowrap;overflow:hidden">官方 ${t.offWin} · 系统 ${t.sysWin}${t.recWin ? ` · 回收 ${t.recWin}` : ''}</div>
      </div>
      <div class="d-card">
        <div class="d-card-head" style="margin-bottom:10px">
          <span id="drawer-sched-head">${isTravel ? (effMode === 'rec' ? '回收窗账号排程' : '执行窗账号排程') : '账号执行窗排程'}</span>
          <span class="mono muted">${rowsData.count} 个账号</span>
        </div>
        <div class="sched-head">
          <span id="drawer-sched-col0">${isTravel && effMode === 'rec' ? '回收时间' : '时间'}</span>
          <span>账号名</span>
          <span>今日所加积分</span>
          <span>状态</span>
        </div>
        <div class="sched-stage-wrap"><div class="sched-list" id="drawer-sched-list" data-mode="${effMode}">${rowsData.html}</div></div>
      </div>
    `, {
      pill: pill(t.state, t.tone),
      replace,
      foot: t.key === 'token' ? '' : (() => {
        const liveStrip = getTaskLiveStripState(t);
        if (!liveStrip.canManualRun) return '';
        return `
        ${t.failed?.length ? `<button class="btn btn-sm" data-retry-task="${i}"${t.in_off_window ? '' : ` disabled title="${esc(offTitle)}"`}>仅重试失败 (${t.failed.length})</button>` : ''}
        <button type="button" class="hold-btn hold-btn-sm" data-hold-action="run-task:${i}"${t.in_off_window ? '' : ` disabled title="${esc(offTitle)}"`}><svg class="hold-ring" viewBox="0 0 18 18"><circle class="bg" cx="9" cy="9" r="6.5"/><circle class="fg" cx="9" cy="9" r="6.5"/></svg><span>长按执行</span></button>
      `;
      })()
    });
    if (focusAccIdx >= 0 && !replace) {
      requestAnimationFrame(() => {
        const focusEl = $('drawer')?.querySelector('.sched-row.is-focus');
        focusEl?.scrollIntoView({ behavior: 'smooth', block: 'center' });
      });
    }
  }

  function openTaskScheduleDrawer(taskIdx, focusAccIdx = -1, _filter = 'all', replace = false) {
    openTaskDrawer(taskIdx, focusAccIdx, null, replace);
  }

  function openModelDrawer(id, realm = null, replace = false) {
    const m = MODELS.find(x => x.id === id && (!realm || String(x.realm || 'CN').toUpperCase() === String(realm).toUpperCase()))
      || MODELS.find(x => x.id === id);
    if (!m) return;
    const hourly = Array.isArray(m.hourly_ttft_24h) ? m.hourly_ttft_24h : [];
    const activeHours = hourly.filter(h => h && h.count > 0);
    const hasHourly = activeHours.length >= 2;
    const vals = hasHourly
      ? hourly.map(h => h.count > 0 ? Number(h.avg_ms || 0) : Number(m.ttft || 0))
      : (Array.isArray(m.trend) && m.trend.length ? m.trend : [m.ttft || 0]);
    const lbls = hasHourly
      ? hourly.map(h => `${String(h.hour ?? 0).padStart(2, '0')}:00`)
      : vals.map((_, k) => k === vals.length - 1 ? '最新' : `T-${vals.length - 1 - k}`);
    const avgSum = activeHours.reduce((s, h) => s + Number(h.sum_ms || (Number(h.avg_ms || 0) * Number(h.count || 0))), 0);
    const avgCnt = activeHours.reduce((s, h) => s + Number(h.count || 0), 0);
    const avgTtft = avgCnt > 0 ? Math.round(avgSum / avgCnt) : (m.ttft || 0);
    const thSup = m.thinking_supported !== false;
    const thCanOff = !!m.thinking_can_disable;
    const thEfforts = Array.isArray(m.thinking_efforts) ? m.thinking_efforts.filter(Boolean) : [];
    const thChips = [];
    if (thSup && thCanOff && !thEfforts.some(e => { const l = String(e).toLowerCase(); return l === 'none' || l === 'off'; })) {
      thChips.push('off');
    }
    if (thSup) {
      thEfforts.forEach(e => {
        thChips.push(String(e).toLowerCase());
      });
    }
    const thDef = String(m.thinking_default || '').trim().toLowerCase();
    const effortsHtml = thChips.length
      ? `<div class="effort-chips">${thChips.map(code => {
          const isDef = thDef && (code === thDef || (thDef === 'none' && code === 'off'));
          return `<span class="effort-chip${isDef ? ' is-default' : ''}">${esc(code)}</span>`;
        }).join('')}</div>`
      : '<b class="muted">—</b>';
    openDrawer(m.name, `
      <div class="drawer-stats">
        <div class="d-stat"><span>上下文</span><b>${esc(m.ctx && m.ctx !== '0' ? m.ctx : '—')}</b></div>
        <div class="d-stat"><span>最大输出</span><b>${esc(m.out && m.out !== '0' ? m.out : '—')}</b></div>
        <div class="d-stat"><span>调用次数</span><b>${fmt(m.request_count)} 次</b></div>
        <div class="d-stat"><span>TTFT</span><b class="green">${m.ttft ? m.ttft + 'ms' : '—'}</b></div>
      </div>
      <div class="d-card">
        <div class="d-card-head"><span>24 小时首字延迟趋势（ms）</span><span class="mono muted">${hasHourly ? '按小时汇总' : '平均延迟'}</span></div>
        ${vals.length >= 2
          ? interactiveLineChart({ values: vals, labels: lbls, color: m.color, unit: ' ms', w: 460, h: 152 })
          : `<div class="muted" style="padding:36px 0;text-align:center;font-size:12px">${avgTtft ? `当前平均延迟 ${avgTtft} ms（暂无多点趋势）` : '暂无调用延迟记录'}</div>`}
      </div>
      <div class="d-card">
        <div class="d-card-head"><span>模型元数据</span></div>
        <div class="kv-row"><span>模型标识</span><b class="mono">${esc(modelApiId(m))}</b></div>
        <div class="kv-row"><span>所属域</span><b>${esc(m.realm)}</b></div>
        <div class="kv-row kv-row-efforts"><span>思考档位</span>${effortsHtml}</div>
        <div class="kv-row"><span>平均延迟</span><b class="mono green">${avgTtft ? avgTtft + ' ms' : '—'}</b></div>
        ${m.missing_since ? `<div class="kv-row"><span>同步状态</span><b class="amber">缺失宽限中（24h 后自动清理）</b></div>` : ''}
      </div>
    `, {
      avatar: esc((m.name || 'M')[0]),
      pill: m.disabled ? pill('已禁用', 's4') : pill(m.realm, 's5'),
      replace,
      foot: `<div style="display:flex;align-items:center;justify-content:space-between;width:100%;gap:8px">
        <span class="muted" style="font-size:12px">${m.disabled ? '当前模型已禁用，网关将拒绝路由请求' : '当前模型处于可用状态'}</span>
        <button type="button" class="btn btn-sm${m.disabled ? ' btn-primary' : ' btn-danger'}" data-action="toggle-model-disabled" data-model-id="${esc(m.id)}" data-model-realm="${esc(m.realm || 'CN')}" data-disabled="${m.disabled ? '0' : '1'}">${m.disabled ? '启用模型' : '禁用模型'}</button>
      </div>`
    });
  }

  function openUsageModelDrawer(id, range = null) {
    const useRange = range || state.usageRange || '24H';
    const is6 = useRange === '6H';
    const set = USAGE_SETS[useRange] || USAGE_SETS['24H'];
    const exact = (set.models || []).find(x => x.id === id);
    const ref24 = (USAGE_SETS['24H']?.models || []).find(x => x.id === id);
    const m = exact || {
      id,
      name: ref24?.name || id,
      req: 0,
      tokens_raw: 0,
      points: 0,
      points_estimated: false,
      color: ref24?.color || '#3fb97a',
      hourly_24h: is6 ? [] : (Array.isArray(ref24?.hourly_24h) ? ref24.hourly_24h : []),
      hourly_6h: Array(6).fill(0)
    };
    const vals = is6
      ? (Array.isArray(m.hourly_6h) && m.hourly_6h.length ? m.hourly_6h : Array(6).fill(0))
      : (Array.isArray(m.hourly_24h) && m.hourly_24h.length ? m.hourly_24h : Array(24).fill(0));
    const { hourLabels: lbls, axisLabels } = resolveUsageTimeLabels(useRange, vals.length);
    const totalCalls = vals.reduce((s, v) => s + Number(v || 0), 0);
    openDrawer(`${m.name} · 调用时间`, `
      <div class="drawer-stats">
        <div class="d-stat"><span>统计窗口</span><b id="usage-m-win">${is6 ? '6 小时' : '24 小时'}</b></div>
        <div class="d-stat"><span>窗口调用</span><b class="green" id="usage-m-calls">${fmt(totalCalls)} 次</b></div>
        <div class="d-stat"><span>消耗 Token</span><b class="sky" id="usage-m-tok">${esc(fmtTok(m.tokens_raw || 0))}</b></div>
        <div class="d-stat"><span>估算积分</span><b id="usage-m-pts">${m.points_estimated ? '≈' : ''}${fmtPts(m.points || 0)}</b></div>
      </div>
      <div class="d-card">
        <div class="d-card-head">
          <span>调用时间分布</span>
          <div class="seg" id="usage-m-seg">
            <button type="button" class="${is6 ? 'on' : ''}" data-usage-mrange="6H:${esc(id)}">6 小时</button>
            <button type="button" class="${!is6 ? 'on' : ''}" data-usage-mrange="24H:${esc(id)}">24 小时</button>
          </div>
        </div>
        <div id="usage-m-chart-box">${interactiveLineChart({ values: vals, labels: lbls, color: m.color || '#3fb97a', unit: ' 次', w: 460, h: 162, yMinZero: true })}</div>
        <div class="chart-axis" id="usage-m-axis">${axisLabels.map(l => `<span>${esc(l)}</span>`).join('')}</div>
      </div>
    `, {
      avatar: esc((m.name || 'M')[0]),
      pill: pill(is6 ? '6H 调用' : '24H 调用', 's5'),
      replace: $('drawer')?.open
    });
  }

  function openNodeDrawer(idx, replace = false) {
    const entry = ALL_NODES[idx];
    if (!entry) return;
    const [name, basePing, _uri, nodeId, _subId, _region, protocol, nodeHistory] = entry;
    const bound = state.accounts.find(a => (nodeId && a.nodeId) ? a.nodeId === nodeId : (!a.nodeId && a.node === name));
    const ping = bound && bound.ping != null ? bound.ping : basePing;
    const rawHist = Array.isArray(nodeHistory)
      ? nodeHistory
          .map(h => ({
            val: Number(typeof h === 'number' ? h : (h?.latency_ms ?? h?.ping ?? NaN)),
            time: typeof h === 'object' && h?.time ? h.time : null
          }))
          .filter(x => Number.isFinite(x.val))
      : [];
    const fmtSampleTime = t => {
      if (!t) return '';
      const dt = new Date(t);
      if (isNaN(dt.getTime())) return '';
      return new Date(dt.getTime() + 8 * 3600000).toISOString().slice(5, 16).replace('T', ' ');
    };
    const isTimeoutNow = ping === null;
    const hist = rawHist.length >= 2
      ? rawHist.map(x => x.val)
      : (!isTimeoutNow && Number.isFinite(Number(ping)) ? [Number(ping)] : []);
    const lbls = rawHist.length >= 2
      ? rawHist.map((x, k) => {
          const ts = fmtSampleTime(x.time);
          if (k === rawHist.length - 1) {
            const tag = isTimeoutNow ? '最后成功' : '最新';
            return ts ? `${ts} · ${tag}` : tag;
          }
          if (ts) return ts;
          return `#${k + 1}`;
        })
      : [rawHist[0]?.time ? `${fmtSampleTime(rawHist[0].time)} · 最新` : '最新'];
    const protoText = String(protocol || 'PROXY').toUpperCase();
    const curKey = nodeId || name;
    const isSameNode = state.nodeBindNodeId === curKey;
    const isAccBound = a => Boolean(a.nodeId) || (Boolean(a.node) && a.node !== '未绑定' && a.node !== '—');
    const otherAccounts = state.accounts.filter(a => !bound || a.uid !== bound.uid);
    const freeAccounts = otherAccounts.filter(a => !isAccBound(a));
    const busyAccounts = otherAccounts.filter(a => isAccBound(a));
    if (!isSameNode) {
      state.nodeBindNodeId = curKey;
      state.nodeBindTargetUid = '';
      state.nodeBindFilter = freeAccounts.length > 0 ? 'free' : 'all';
    } else if (state.nodeBindTargetUid && !otherAccounts.some(a => a.uid === state.nodeBindTargetUid)) {
      state.nodeBindTargetUid = '';
    }
    const showFilter = freeAccounts.length > 0 && busyAccounts.length > 0;
    const effFilter = showFilter ? state.nodeBindFilter : (freeAccounts.length > 0 ? 'free' : 'all');
    const poolAccounts = (effFilter === 'free' ? freeAccounts : otherAccounts).slice().sort((x, y) => {
      const xf = !isAccBound(x) ? 0 : 1;
      const yf = !isAccBound(y) ? 0 : 1;
      if (xf !== yf) return xf - yf;
      const xh = accountPillMeta(x).healthy ? 0 : 1;
      const yh = accountPillMeta(y).healthy ? 0 : 1;
      if (xh !== yh) return xh - yh;
      return String(x.name || '').localeCompare(String(y.name || ''));
    });
    const selAcc = state.nodeBindTargetUid ? otherAccounts.find(a => a.uid === state.nodeBindTargetUid) : null;
    const selMoving = !!(selAcc && isAccBound(selAcc));
    const curBindHtml = bound ? (() => {
      const pm = accountPillMeta(bound);
      const realmTag = String(bound.realm || 'CN').toUpperCase().includes('GLOBAL') ? 'GLOBAL' : 'CN';
      return `<div class="nb-current">
        <div class="nb-cur-main">
          <span class="rt-acc-dot ${safeTone(pm.tone)}" title="${esc(pm.text)}"></span>
          <div class="nb-cur-copy">
            <div class="nb-cur-name"><b>${esc(bound.name)}</b><span class="count-chip">${realmTag}</span></div>
            <div class="nb-cur-meta mono">余额 ${esc(fmtAccCredit(bound))} · ${esc(pm.text)}</div>
          </div>
        </div>
        <div class="nb-cur-acts">
          <button type="button" class="btn btn-sm" data-acc-detail="${bound.i}">详情</button>
          <button type="button" class="btn btn-sm btn-danger" data-action="unbind-node-acc" data-acc-uid="${esc(bound.uid)}" data-node-idx="${idx}">解绑</button>
        </div>
      </div>`;
    })() : `<div class="nb-current is-empty">当前出口空闲，点选下方账号即可建立 1:1 独占绑定</div>`;
    const tilesHtml = poolAccounts.length
      ? poolAccounts.map(a => {
          const pm = accountPillMeta(a);
          const isFree = !isAccBound(a);
          const isSel = state.nodeBindTargetUid === a.uid;
          return `<button type="button" class="nb-acc-tile${isSel ? ' is-selected' : ''}" data-nb-pick="${esc(a.uid)}" data-nb-moving="${isFree ? '0' : '1'}" data-nb-from="${esc(a.node || '')}" data-nb-name="${esc(a.name)}">
            <div class="nb-acc-top">
              <div class="nb-acc-id"><span class="rt-acc-dot ${safeTone(pm.tone)}"></span><b>${esc(a.name)}</b></div>
              <span class="nb-acc-credit mono">${esc(fmtAccCredit(a))}</span>
            </div>
            <div class="nb-acc-sub">${isFree ? '空闲未绑' : `现绑：${esc(a.node || '其他节点')}`}</div>
          </button>`;
        }).join('')
      : `<div class="nb-empty">${effFilter === 'free' ? '暂无未绑定账号，可切换「全部」迁移绑定' : '暂无可绑定账号'}</div>`;
    openDrawer(name, `
      <div class="drawer-stats">
        <div class="d-stat"><span>状态</span><b>${ping === null ? '超时' : bound ? '已占用' : '空闲'}</b></div>
        <div class="d-stat"><span>协议</span><b>${esc(protoText)}</b></div>
        <div class="d-stat"><span>当前延迟</span><b style="color:${latencyColor(ping)}">${ping === null ? '超时' : ping + 'ms'}</b></div>
        <div class="d-stat"><span>采样次数</span><b>${hist.length}</b></div>
      </div>
      <div class="d-card">
        <div class="d-card-head">
          <span>延迟采样记录${isTimeoutNow && hist.length >= 2 ? '<small class="muted" style="font-weight:400;margin-left:8px">当前已超时 · 以下为历史成功采样</small>' : ''}</span>
          <button type="button" class="btn btn-sm" data-action="test-node" data-node-idx="${idx}">${icon('reset', 13)}测速</button>
        </div>
        ${hist.length >= 2
          ? interactiveLineChart({ values: hist, labels: lbls, color: isTimeoutNow ? 'var(--muted)' : latencyColor(ping), unit: ' ms', w: 460, h: 142 })
          : `<div class="muted" style="padding:26px 0;text-align:center;font-size:12px">${isTimeoutNow ? (rawHist.length === 1 ? `当前测速超时 · 最后成功 ${esc(fmtSampleTime(rawHist[0].time) || '历史')} (${rawHist[0].val} ms)` : '当前测速超时，暂无历史成功采样') : '暂无多点历史采样'}</div>`}
      </div>
      <div class="d-card">
        <div class="d-card-head"><span>绑定关系</span><span class="mono muted" style="font-weight:500">${bound ? '已占用' : `空闲 · ${freeAccounts.length} 个未绑账号`}</span></div>
        ${curBindHtml}
        <div class="nb-picker">
          <div class="nb-picker-bar">
            <span>${bound ? '更换绑定账号' : '选择绑定账号'}</span>
            ${showFilter ? `<div class="nb-filter-pills">
              <button type="button" class="nb-pill-btn${effFilter === 'free' ? ' on' : ''}" data-nb-filter="free" data-node-idx="${idx}">未绑定 ${freeAccounts.length}</button>
              <button type="button" class="nb-pill-btn${effFilter === 'all' ? ' on' : ''}" data-nb-filter="all" data-node-idx="${idx}">全部 ${otherAccounts.length}</button>
            </div>` : ''}
          </div>
          <div class="nb-acc-grid">${tilesHtml}</div>
          <div class="nb-action-bar">
            <button type="button" class="btn-primary btn-sm" id="nb-bind-btn" data-action="bind-node-to-acc" data-node-id="${esc(nodeId || '')}"${selAcc ? '' : ' disabled'}>${selMoving ? '切换绑定至此出口' : '绑定至当前出口'}</button>
          </div>
        </div>
      </div>
    `, {
      avatar: icon('node', 16),
      pill: ping === null ? pill('超时', 's1') : bound ? pill('已占用', 's2') : pill('空闲', 's0'),
      replace
    });
  }

  function openSubscriptionDrawer(replace = false) {
    const fmtSubTime = iso => {
      if (!iso) return '—';
      const dt = new Date(iso);
      if (isNaN(dt.getTime())) return '—';
      return new Date(dt.getTime() + 8 * 3600000).toISOString().slice(5, 16).replace('T', ' ');
    };
    const fmtSubRemaining = s => {
      if (!s.url) return '本地';
      const baseMs = s.next_refresh_at
        ? Date.parse(s.next_refresh_at)
        : (s.updated_at ? Date.parse(s.updated_at) + (s.refresh_hours || state.settings.refreshHours || 12) * 3600000 : NaN);
      if (!Number.isFinite(baseMs)) return '—';
      const diffSec = Math.floor((baseMs - Date.now()) / 1000);
      if (diffSec <= 0) return '待刷新';
      const h = Math.floor(diffSec / 3600);
      const m = Math.floor((diffSec % 3600) / 60);
      if (h > 0) return `${h}h ${m}m`;
      if (m > 0) return `${m}m`;
      return '<1m';
    };
    const maskSubUrl = raw => {
      if (!raw) return '本地内容导入';
      try {
        const u = new URL(raw);
        return `${u.origin}${u.pathname.length > 24 ? u.pathname.slice(0, 18) + '…' : u.pathname}${u.search ? '?***' : ''}`;
      } catch {
        return raw.length > 42 ? raw.slice(0, 26) + '…' + raw.slice(-6) : raw;
      }
    };
    const subsHtml = SUB_DETAILS.map(s => {
      const nCnt = s.node_count ?? 0;
      const isEditing = state.editingSubId === s.id;
      return `
      <div class="sub-card-item">
        <div class="sub-card-top">
          <div class="sub-card-title">
            <b>${esc(s.name)}</b>
            ${pill(nCnt > 0 ? '正常' : '空订阅', nCnt > 0 ? 's0' : 's4')}
          </div>
          <span class="count-chip">${nCnt} 节点</span>
        </div>
        <div class="sub-card-url">
          <span title="${esc(s.url ? '已脱敏显示，点编辑查看完整地址' : '本地内容导入')}">${esc(maskSubUrl(s.url))}</span>
          ${s.url ? `<button type="button" class="btn btn-sm" style="height:24px;padding:0 8px;font-size:11px;flex-shrink:0" data-action="copy-str" data-str="${esc(s.url)}">复制</button>` : ''}
        </div>
        ${isEditing ? `
          <div style="display:grid;gap:8px;padding-top:8px;border-top:1px solid var(--border)">
            <div class="input-wrap"><input id="sub-edit-name-${esc(s.id)}" type="text" autocomplete="off" data-lpignore="true" data-1p-ignore="true" value="${esc(s.name)}" placeholder="订阅名称"></div>
            <div class="input-wrap"><input id="sub-edit-url-${esc(s.id)}" type="url" autocomplete="off" data-lpignore="true" data-1p-ignore="true" value="${esc(s.url || '')}" placeholder="订阅 URL（留空保持原内容）"></div>
            <div style="display:flex;justify-content:flex-end;gap:6px">
              <button type="button" class="btn btn-sm" data-action="cancel-edit-sub">取消</button>
              <button type="button" class="btn-primary btn-sm" data-action="save-sub" data-sub-id="${esc(s.id)}" data-sub-rev="${s.revision || 1}">保存</button>
            </div>
          </div>
        ` : ''}
        <div class="sub-card-meta">
          <span>上次刷新<b class="mono">${fmtSubTime(s.updated_at)}</b></span>
          <span>下次刷新<b class="mono">${s.url ? fmtSubTime(s.next_refresh_at) : '—'}</b></span>
          <span>剩余时间<b class="mono" data-sub-remain="${esc(s.id)}">${fmtSubRemaining(s)}</b></span>
        </div>
        ${isEditing ? '' : `
          <div class="sub-card-actions">
            <button type="button" class="btn btn-sm" data-action="edit-sub" data-sub-id="${esc(s.id)}">编辑</button>
            <button type="button" class="btn btn-sm" data-action="refresh-sub" data-sub-id="${esc(s.id)}">立即刷新</button>
            <button type="button" class="btn btn-sm btn-danger" data-action="delete-sub" data-sub-id="${esc(s.id)}">删除</button>
          </div>
        `}
      </div>`;
    }).join('') || '<div class="d-notice">当前暂无订阅源</div>';
    openDrawer('管理节点订阅', `
      <div class="d-card" style="display:grid;gap:10px">
        <div class="d-card-head" style="margin-bottom:0"><span>已配置订阅 (${SUB_DETAILS.length})</span><span class="mono muted" style="font-size:11px">周期 ${state.settings.refreshHours || 12} 小时</span></div>
        ${subsHtml}
      </div>
      <div class="d-card" style="display:grid;gap:12px">
        <div class="d-card-head" style="margin-bottom:0"><span>新增订阅或导入节点</span></div>
        <label class="field"><div class="field-label"><span>订阅名称</span></div><div class="input-wrap"><input id="sub-add-name" type="text" autocomplete="off" data-lpignore="true" data-1p-ignore="true" placeholder="例如：香港备用线路"></div></label>
        <label class="field"><div class="field-label"><span>订阅 URL（可选）</span></div><div class="input-wrap"><input id="sub-add-url" type="url" autocomplete="off" data-lpignore="true" data-1p-ignore="true" placeholder="https://example.com/sub"></div></label>
        <label class="field"><div class="field-label"><span>或直接粘贴节点列表（URI/YAML/Base64）</span></div><textarea id="sub-add-content" class="d-textarea" style="min-height:84px" placeholder="vless://... / trojan://... / Clash YAML"></textarea></label>
        <button type="button" class="btn-primary btn-sm" data-action="submit-add-sub">添加订阅 / 节点</button>
      </div>
    `, {
      avatar: icon('link', 16),
      pill: pill(`${SUB_DETAILS.length} 订阅`, 's5'),
      replace
    });
  }

  function buildLogPayload(e) {
    return JSON.stringify({
      log_id: e.id,
      time: e.time,
      category: e.type,
      status: e.status,
      level: e.level || (e.tone === 's1' ? 'ERROR' : e.tone === 's2' ? 'WARN' : 'INFO'),
      message: e.msg || '',
      detail: e.detail || '',
      meta: Object.fromEntries(e.extra || []),
      auth_header: '***MASKED***'
    }, null, 2);
  }

  function openLogDrawer(idx) {
    const e = LOGS[idx];
    if (!e) return;
    const isDailyPinned = !!(e.pinned || String(e.id || '').startsWith('auto-daily-'));
    const payload = buildLogPayload(e);
    const copyFoot = `
      <button class="btn btn-sm" data-action="copy-str" data-str="${esc(e.id)}">复制日志 ID</button>
      <button class="btn-primary btn-sm" data-action="copy-json" data-log-id-copy="${esc(e.id)}" data-log-idx-copy="${idx}">复制 JSON</button>
    `;

    if (isDailyPinned) {
      const meta = parseDailyExtraMap(e);
      const dayStr = meta['自然日'] || String(e.id || '').replace(/^auto-daily-/, '');
      const okN = Number(meta['完成'] ?? 0);
      const skipN = Number(meta['跳过'] ?? 0);
      const failN = Number(meta['失败'] ?? 0);
      const waitN = Number(meta['待回收'] ?? 0);
      const isoN = Number(meta['隔离'] ?? 0);
      const bonusStr = meta['今日收益'] || '+0';
      const bonusPos = Number(String(bonusStr).replace(/[^0-9.-]/g, '')) > 0;
      const isToday = dayStr === todayCstDayStr() && TASKS.some(t => t.key !== 'token');

      let tasksHtml = '';
      if (isToday) {
        tasksHtml = TASKS.map((t, ti) => {
          if (t.key === 'token') return '';
          const total = Math.max(1, Number(t.total || 0));
          const slots = Array.isArray(t.schedule_slots) ? t.schedule_slots : [];
          const tFail = slots.length
            ? slots.filter(s => s.state === 'failed' || s.state === 'node_timeout').length
            : Number(t.fail || 0);
          const tIso = slots.length
            ? slots.filter(s => s.state === 'isolated' || s.state === 'banned').length
            : Number(t.isolated_count ?? t.isolated?.length ?? 0);
          const tWait = t.key === 'travel' ? Number(t.waiting_claim ?? 0) : 0;
          const pOk = Math.min(100, (Number(t.processed || 0) / total) * 100);
          const pWait = Math.min(100 - pOk, (tWait / total) * 100);
          const pSkip = Math.min(100 - pOk - pWait, (Number(t.skip || 0) / total) * 100);
          const pFail = Math.min(100 - pOk - pWait - pSkip, (tFail / total) * 100);
          const pIso = Math.min(100 - pOk - pWait - pSkip - pFail, (tIso / total) * 100);
          return `
            <button type="button" class="lp-task-row" data-task-idx="${ti}">
              <div class="lp-task-top">
                <div class="lp-task-name"><b>${esc(t.name)}</b><span class="mono muted">${t.processed}/${t.total}</span></div>
                ${pill(t.state, t.tone)}
              </div>
              <div class="stacked-meter thin">
                ${pOk > 0 ? `<span class="sm-seg" style="width:${pOk.toFixed(1)}%;background:var(--accent)"></span>` : ''}
                ${pWait > 0 ? `<span class="sm-seg" style="width:${pWait.toFixed(1)}%;background:var(--sky)"></span>` : ''}
                ${pSkip > 0 ? `<span class="sm-seg" style="width:${pSkip.toFixed(1)}%;background:var(--task-skip)"></span>` : ''}
                ${pFail > 0 ? `<span class="sm-seg" style="width:${pFail.toFixed(1)}%;background:var(--err)"></span>` : ''}
                ${pIso > 0 ? `<span class="sm-seg" style="width:${pIso.toFixed(1)}%;background:rgba(214,90,98,0.45)"></span>` : ''}
              </div>
              <div class="lp-task-meta">
                <span class="lp-chip is-ok">成 ${t.processed}</span>
                <span class="lp-chip is-skip">跳 ${t.skip}</span>
                <span class="lp-chip ${tFail > 0 ? 'is-err' : 'is-dim'}">败 ${tFail}</span>
                ${tWait > 0 ? `<span class="lp-chip is-wait">待回收 ${tWait}</span>` : ''}
                ${tIso > 0 ? `<span class="lp-chip is-iso">隔离 ${tIso}</span>` : ''}
                <span class="lp-task-go">查看排程 ${icon('chev', 12)}</span>
              </div>
            </button>
          `;
        }).filter(Boolean).join('');
      } else {
        const lines = String(e.detail || '').split('\n').map(s => s.trim()).filter(Boolean);
        tasksHtml = lines.map(line => {
          const m = line.match(/^([^（(]+)[（(]([^）)]+)[）)]\s*·\s*(.+)$/);
          if (!m) return `<div class="lp-task-row is-static"><span style="font-size:13px;color:var(--ink-2)">${esc(line)}</span></div>`;
          const [, tName, tSt, tRest] = m;
          const stTone = tSt.includes('执行') ? 's3' : tSt.includes('完成') ? 's0' : tSt.includes('错') || tSt.includes('异常') ? 's1' : tSt.includes('停') ? 's4' : 's5';
          return `
            <div class="lp-task-row is-static">
              <div class="lp-task-top">
                <b>${esc(tName)}</b>
                ${pill(tSt, stTone)}
              </div>
              <div class="mono muted" style="font-size:12px">${esc(tRest)}</div>
            </div>
          `;
        }).join('') || '<div class="d-notice">当日暂无分项任务记录</div>';
      }

      const noticeParts = [];
      if (isoN > 0) noticeParts.push(`<span>隔离账号 <b class="red">${isoN}</b> 个（已按账号去重，不计入任务报错）</span>`);
      if (waitN > 0) noticeParts.push(`<span>猫猫旅行待回收 <b class="sky">${waitN}</b> 个</span>`);

      openDrawer(`每日任务汇总 · ${dayStr || '置顶'}`, `
        <div class="drawer-stats">
          <div class="d-stat is-time"><span>更新于</span><b>${esc(String(e.time || '—').slice(6))}</b></div>
          <div class="d-stat"><span>累计完成</span><b class="green">${okN}</b></div>
          <div class="d-stat"><span>跳过 / 报错</span><b><em class="amber" style="font-style:normal">${skipN}</em> <em style="font-style:normal;color:var(--ink)">/</em> <em class="${failN > 0 ? 'red' : 'muted'}" style="font-style:normal">${failN}</em></b></div>
          <div class="d-stat"><span>${isToday ? '今日收益' : '当日收益'}</span><b class="${bonusPos ? 'green' : 'muted'}">${esc(bonusStr)}</b></div>
        </div>
        ${noticeParts.length ? `<div class="lp-note-bar">${noticeParts.join('<span class="dim">·</span>')}</div>` : ''}
        <div class="d-card">
          <div class="d-card-head">
            <span>分项任务执行进度</span>
            <span class="mono muted">${isToday ? '实时同步 · 点击进入排程' : '历史快照'}</span>
          </div>
          <div class="lp-task-list">${tasksHtml}</div>
        </div>
        <details class="d-card d-json-fold" open>
          <summary class="d-card-head" style="margin-bottom:0;cursor:pointer"><span>原始脱敏 JSON</span><span class="mono muted">只读</span></summary>
          <pre class="d-json" style="margin-top:10px">${esc(payload)}</pre>
        </details>
      `, {
        pill: pill(e.status, e.tone),
        foot: copyFoot
      });
      return;
    }

    const rawDetail = String(e.detail || '').trim();
    const showDetail = rawDetail && rawDetail !== e.msg && rawDetail !== '仅记录实际发生变更的配置项。';
    const extraRows = (e.extra || []).map(([k, v]) => `<div class="kv-row"><span>${esc(k)}</span><b>${esc(v)}</b></div>`).join('');

    openDrawer(`日志 · ${e.id}`, `
      <div class="drawer-stats is-log-meta">
        <div class="d-stat is-time"><span>时间</span><b>${esc(e.time)}</b></div>
        <div class="d-stat"><span>分类</span><b>${esc(e.type)}</b></div>
        <div class="d-stat"><span>状态</span><b class="${e.tone === 's1' ? 'red' : e.tone === 's2' ? 'amber' : 'green'}">${esc(e.status)}</b></div>
        <div class="d-stat"><span>级别</span><b>${esc(e.level || (e.tone === 's1' ? 'ERROR' : e.tone === 's2' ? 'WARN' : 'INFO'))}</b></div>
      </div>
      <div class="d-card">
        <div class="d-card-head"><span>事件内容</span></div>
        <div class="log-msg-hero ${safeTone(e.tone)}">${esc(e.msg || '—')}</div>
        ${showDetail ? `<div class="d-notice" style="margin:0 0 ${extraRows ? '10px' : '0'}"><pre class="log-detail-pre">${esc(rawDetail)}</pre></div>` : ''}
        ${extraRows ? `<div class="log-kv-list">${extraRows}</div>` : ''}
      </div>
      <details class="d-card d-json-fold" open>
        <summary class="d-card-head" style="margin-bottom:0;cursor:pointer"><span>原始脱敏 JSON</span><span class="mono muted">只读</span></summary>
        <pre class="d-json" style="margin-top:10px">${esc(payload)}</pre>
      </details>
    `, {
      pill: pill(e.status, e.tone),
      foot: copyFoot
    });
  }

  /* ========================================================================
     7. NAVIGATION & EVENTS
     ======================================================================== */
  const RENDERERS = {
    overview: renderOverview, tasks: renderTasks, people: renderPeople,
    exit: renderExit, box: renderModels, pie: renderPoints,
    bar: renderUsage, logs: renderLogs, settings: renderSettings,
    plugin: renderPlugin, version: renderVersion
  };

  const NAV_ANIM = { overview: 'overview', tasks: 'tasks', people: 'people', exit: 'exit', box: 'box', pie: 'pie', bar: 'bar', logs: 'logs', settings: 'settings', plugin: 'plugin', version: 'version' };
  let menuBuilt = false;
  function syncNavSlider(animate = true) {
    const menu = $('menu'), slider = $('nav-slider');
    const active = menu?.querySelector('.navitem.active');
    if (!menu || !slider || !active) return;
    const top = active.getBoundingClientRect().top - menu.getBoundingClientRect().top + menu.scrollTop;
    const h = active.offsetHeight;
    if (!animate) slider.style.transition = 'none';
    slider.style.height = h + 'px';
    slider.style.transform = `translateY(${Math.round(top)}px)`;
    slider.style.opacity = '1';
    if (!animate) { void slider.offsetWidth; slider.style.transition = ''; }
  }
  function drawMenu(triggerAnim = false) {
    const menu = $('menu');
    const ctrlPlugins = getControlPlugins();
    const pluginsSig = ctrlPlugins.map(p => `${p.id}:${p.name}:${p.order ?? 0}`).join('|');
    const needRebuild = !menuBuilt || pluginsSig !== lastPluginsSig;
    if (needRebuild) {
      lastPluginsSig = pluginsSig;
      const baseHtml = NAV_GROUPS.map(([group, items]) => `
        <section>
          <h3>${group}</h3>
          ${items.map(([k, label]) => `
            <button type="button" class="navitem" data-nav="${k}" data-anim="${NAV_ANIM[k] || 'pop'}" title="${label}">
              ${navIcon(k, 17)}<span>${label}</span>
              ${k === 'people' ? `<span class="nav-badge" id="nav-badge-people">${state.accounts.length}</span>` : ''}
            </button>
          `).join('')}
        </section>
      `).join('');
      const pluginGroupHtml = ctrlPlugins.length ? `
        <section id="menu-plugins-section">
          <h3>插件</h3>
          ${ctrlPlugins.map(p => {
            const label = p.name || p.id;
            const icoKey = PLUGIN_ICON_MAP[p.id] || 'plugin';
            return `<button type="button" class="navitem" data-nav="plugin:${esc(p.id)}" data-anim="${icoKey}" title="${esc(label)}">${navIcon(icoKey, 17)}<span>${esc(label)}</span></button>`;
          }).join('')}
        </section>` : '';
      menu.innerHTML = `<div class="nav-slider" id="nav-slider" aria-hidden="true"></div>` + baseHtml + pluginGroupHtml;
      menuBuilt = true;
      lastNavCount = state.accounts.length;
    }
    const badge = $('nav-badge-people');
    if (badge && lastNavCount !== state.accounts.length) {
      lastNavCount = state.accounts.length;
      badge.textContent = String(state.accounts.length);
    }
    const pageChanged = lastNavPage !== state.page || needRebuild;
    if (pageChanged || triggerAnim) {
      lastNavPage = state.page;
      menu.querySelectorAll('.navitem').forEach(btn => {
        const isNow = btn.dataset.nav === state.page;
        btn.classList.toggle('active', isNow);
        if (isNow && triggerAnim) {
          btn.classList.remove('just-activated');
          void btn.offsetWidth;
          btn.classList.add('just-activated');
          setTimeout(() => btn.classList.remove('just-activated'), 850);
        }
      });
      requestAnimationFrame(() => syncNavSlider(triggerAnim && !needRebuild));
    }
  }

  let enterTimer = null;
  function navTo(key) {
    const isPluginItem = typeof key === 'string' && key.startsWith('plugin:');
    const pluginId = isPluginItem ? key.slice(7) : '';
    const pluginObj = isPluginItem ? findPluginById(pluginId) : null;
    if (isPluginItem && (!pluginObj || !pluginObj.enabled || !pluginObj.has_control_page)) return;
    if (!isPluginItem && !META[key]) return;
    const viewId = isPluginItem ? 'view-plugin-item' : ('view-' + key);
    const changed = state.page !== key;
    document.body.classList.remove('menu-open');
    if (state.page === 'overview' && key !== 'overview') stopRoutingEngine(true);
    state.page = key;
    if (isPluginItem) state.activePluginId = pluginId;
    document.querySelectorAll('.view').forEach(v => {
      const match = v.id === viewId;
      v.classList.toggle('active', match);
      v.classList.toggle('entering', match && changed);
    });
    clearTimeout(enterTimer);
    if (changed) {
      enterTimer = setTimeout(() => { $(viewId)?.classList.remove('entering'); }, 960);
    }
    $('crumb-group').textContent = isPluginItem ? '插件' : META[key][0];
    const cp = $('crumb-page');
    if (cp) {
      cp.textContent = isPluginItem ? (pluginObj.name || pluginObj.id) : META[key][1];
      if (changed && !reducedMotion()) {
        cp.classList.remove('crumb-roll');
        void cp.offsetWidth;
        cp.classList.add('crumb-roll');
      }
    }
    drawMenu(changed);
    if (isPluginItem) renderPluginControlPage(pluginId);
    else RENDERERS[key]();
    refreshOverflowFades($(viewId));
    if (changed) {
      drawerSavedScrollY = 0;
      triggerChartSweepLTR($(viewId));
      window.scrollTo({ top: 0, behavior: 'instant' });
    }
  }

  function openCmdk() { $('cmdk-input').value = ''; renderCmdList(''); if (!$('cmdk').open) $('cmdk').showModal(); $('cmdk-input').focus(); }
  function renderCmdList(q) {
    const term = q.trim().toLowerCase();
    const items = [
      ...NAV_GROUPS.flatMap(([g, arr]) => arr.map(([k, n]) => ({ label: n, sub: g, act: () => navTo(k) }))),
      ...getControlPlugins().map(p => ({ label: p.name || p.id, sub: '插件', act: () => navTo('plugin:' + p.id) })),
      ...state.accounts.map(a => ({ label: `${a.name} (${a.node})`, sub: accountPillMeta(a).text, act: () => { navTo('people'); openAccountDrawer(a.i); } })),
      ...MODELS.map(m => ({ label: m.name, sub: m.realm, act: () => { navTo('box'); openModelDrawer(m.id, m.realm); } }))
    ].filter(x => !term || (x.label + ' ' + x.sub).toLowerCase().includes(term)).slice(0, 12);
    $('cmdk-list').innerHTML = items.map((x, i) => `<button type="button" class="cmd-item ${i === 0 ? 'active' : ''}" data-cmd-idx="${i}"><span>${esc(x.label)}</span><small>${esc(x.sub)}</small></button>`).join('');
    $('cmdk-list')._items = items;
  }

  // Cursor spotlight tracking across all .spotlight panels
  document.addEventListener('pointermove', e => {
    const card = e.target.closest('.spotlight');
    if (card) {
      const r = card.getBoundingClientRect();
      card.style.setProperty('--mx', (e.clientX - r.left) + 'px');
      card.style.setProperty('--my', (e.clientY - r.top) + 'px');
    }
    const tip = e.target.closest('[data-tip]');
    if (tip) showTip(e, esc(tip.dataset.tip));
  });
  document.addEventListener('pointerout', e => { if (e.target.closest('[data-tip]')) hideTip(); });

  document.addEventListener('input', e => {
    if (e.target.matches('[data-set-input]')) {
      syncSettingsDirtyUi();
      return;
    }
    if (e.target.id === 'plugin-search-input') {
      state.pluginQuery = e.target.value;
      const list = Array.isArray(state.plugins) ? state.plugins : [];
      if (!list.length) return;
      const q = state.pluginQuery.trim().toLowerCase();
      const flt = state.pluginFilter || 'all';
      const filtered = list.filter(p => {
        if (flt === 'enabled' && !p.enabled) return false;
        if (flt === 'disabled' && p.enabled) return false;
        if (flt === 'attention' && !['untrusted', 'tampered', 'error'].includes(p.state)) return false;
        if (q && !`${p.id} ${p.name || ''} ${p.description || ''}`.toLowerCase().includes(q)) return false;
        return true;
      });
      const host = $('plugin-list-host');
      if (host) flipReorderGrid(host, '.plugin-row[data-plugin-row]', 'data-plugin-row', buildPluginRowsHtml(filtered));
      return;
    }
    if (e.target.id === 'plugin-ticket-search') {
      const pid = e.target.dataset.pluginTsearch;
      state.pluginTicketQuery[pid] = e.target.value;
      const schema = state.pluginUiCache[pid];
      const tSec = findTicketSection(schema);
      const host = $('plugin-tickets-host');
      if (tSec && host) host.innerHTML = buildPluginTicketsInner(pid, tSec.items || []);
    }
  });

  document.addEventListener('click', e => {
    const nav = e.target.closest('[data-nav]');
    if (nav) { navTo(nav.dataset.nav); return; }

    const cmd = e.target.closest('[data-cmd-idx]');
    if (cmd) { const fn = $('cmdk-list')._items?.[+cmd.dataset.cmdIdx]?.act; $('cmdk').close(); fn?.(); return; }

    const morphBtn = e.target.closest('[data-morph-toast]');
    if (morphBtn) { sonarPing(e.clientX, e.clientY); morphActionBtn(morphBtn, morphBtn.dataset.morphToast); return; }

    const execTaskBtn = (btn, idx, { onlyFailed = false, inDrawer = false } = {}) => {
      const t = TASKS[idx];
      if (!t || !window.WB_BRIDGE?.isLive) { sonner('未连接实时核心', 'error'); return; }
      if (!t.in_off_window) { sonner(`「${t.name}」当前不在官方执行窗（${t.offWin} CST）内，禁止执行`, 'error'); return; }
      if (btn.dataset.busy === '1') return;
      const origHtml = btn.innerHTML;
      btn.dataset.busy = '1';
      btn.disabled = true;
      btn.innerHTML = `<span class="spin-ring"></span>${onlyFailed ? '重试中…' : '执行中…'}`;
      sonner(`正在${onlyFailed ? '重试' : '执行'}「${t.name}」…`, 'ok');
      const cx = e.clientX, cy = e.clientY;
      window.WB_BRIDGE.runTask(t.key, { onlyFailed }).then(res => {
        burstSparks(cx, cy);
        const fc = Number(res.failed_count || 0), dc = Number(res.done_count || 0), sc = Number(res.skipped_count || 0);
        const firstErr = Array.isArray(res.errors) && res.errors[0] ? ` · ${res.errors[0]}` : '';
        const skipTxt = sc > 0 ? ` / 跳 ${sc}` : '';
        sonner(`「${t.name}」${onlyFailed ? '重试' : '执行'}完成 · 成 ${dc}${skipTxt} / 败 ${fc}${firstErr}`, fc > 0 ? 'error' : 'ok');
        hydrateFromRust({ rerender: false }).then(() => {
          updateTasksLiveInPlace();
          if (inDrawer && $('drawer').open) openTaskDrawer(idx, -1, null, true);
        });
      }).catch(err => {
        sonner(err.message || `任务${onlyFailed ? '重试' : '执行'}失败`, 'error');
      }).finally(() => {
        delete btn.dataset.busy;
        if (btn.isConnected) {
          btn.disabled = !TASKS[idx]?.in_off_window;
          btn.innerHTML = origHtml;
        }
      });
    };

    const retryTask = e.target.closest('[data-retry-task]');
    if (retryTask) { execTaskBtn(retryTask, +retryTask.dataset.retryTask, { onlyFailed: true, inDrawer: true }); return; }

    const runTask = e.target.closest('[data-run-task]');
    if (runTask) { execTaskBtn(runTask, +runTask.dataset.runTask, { onlyFailed: false, inDrawer: true }); return; }

    const ovVol = e.target.closest('[data-ov-vol]');
    if (ovVol) {
      const next = ovVol.dataset.ovVol;
      if (state.ovVolRange === next) return;
      const swCls = next === '24H' ? 'switching-right' : 'switching-left';
      state.ovVolRange = next;
      persistPreferences();
      const seg = $('ov-vol-seg'), tb = $('ov-vol-tbody');
      if (seg && tb) {
        seg.querySelectorAll('button').forEach(b => b.classList.toggle('on', b.dataset.ovVol === next));
        positionSegments(seg.parentElement);
        tb.classList.remove('switching-right', 'switching-left');
        const vol = USAGE_SETS[next] || USAGE_SETS['24H'];
        const buckets = Array.isArray(vol.buckets) ? vol.buckets : [];
        const maxB = Math.max(1, ...buckets.map(b => b[1] || 0));
        tb.innerHTML = buckets.length ? buckets.map(([slot, sum, ok, fail], ri) => `
          <tr style="--ri:${Math.min(ri, 10) * 24}ms">
            <td class="mono muted">${slot}</td>
            <td><div class="stacked-meter thin"><span class="sm-seg" style="width:${(ok / maxB * 100).toFixed(1)}%;background:var(--accent);--ri:${Math.min(ri, 10) * 24}ms"></span>${fail ? `<span class="sm-seg" style="width:${(fail / maxB * 100).toFixed(1)}%;background:var(--err);--ri:${Math.min(ri, 10) * 24 + 40}ms"></span>` : ''}</div></td>
            <td class="mono"><b class="fx-num-roll" style="--ri:${Math.min(ri, 10) * 24}ms">${sum}</b></td>
            <td class="mono green">${ok}</td>
            <td class="mono ${fail ? 'red' : 'muted'}">${fail}</td>
          </tr>
        `).join('') : '<tr><td colspan="5" class="muted" style="text-align:center;padding:18px 0">暂无分布统计</td></tr>';
        void tb.offsetWidth;
        if (!reducedMotion()) tb.classList.add(swCls);
        setTimeout(() => tb.classList.remove('switching-right', 'switching-left'), 560);
      } else renderOverview();
      return;
    }

    const accF = e.target.closest('[data-acc-filter]');
    if (accF) {
      const nextF = accF.dataset.accFilter;
      if (state.accFilter === nextF) return;
      const ord = { all: 0, issue: 1, ok: 2 };
      const slideDir = (ord[nextF] ?? 0) >= (ord[state.accFilter] ?? 0) ? 1 : -1;
      state.accFilter = nextF;
      renderPeople(true, false, slideDir);
      return;
    }
    const accDetail = e.target.closest('[data-acc-detail]');
    if (accDetail) { openAccountDrawer(+accDetail.dataset.accDetail); return; }
    const accSwap = e.target.closest('[data-acc-swap]');
    if (accSwap) { openSwapDrawer(+accSwap.dataset.accSwap); return; }
    const accToggle = e.target.closest('[data-acc-toggle]');
    if (accToggle) {
      const i = +accToggle.dataset.accToggle, a = getAcc(i);
      if (!a || !window.WB_BRIDGE?.isLive || !a.uid) return;
      if (a.s === 1 || a.s === 8 || a.banned) {
        sonner('该账号处于令牌隔离或封禁状态，无法直接切换，请重新授权登录恢复', 'error');
        return;
      }
      if (accToggle.dataset.busy === '1') return;
      accToggle.dataset.busy = '1';
      accToggle.disabled = true;
      const targetUid = a.uid;
      const nextDisabled = !(a.disabled || a.s === 4);
      window.WB_BRIDGE.updateAccount(targetUid, { disabled: nextDisabled }, a.revision).then(async res => {
        if (res && res.revision) a.revision = res.revision;
        await hydrateFromRust();
        if ($('drawer').open) {
          const freshIdx = state.accounts.findIndex(x => x.uid === targetUid);
          if (freshIdx >= 0) openAccountDrawer(freshIdx, true);
        }
        sonner(`${a.name} · ${nextDisabled ? '已停用' : '已启用'}`);
      }).catch(err => sonner(err.message || '账号状态更新失败', 'error'))
        .finally(() => { if (accToggle.isConnected) { delete accToggle.dataset.busy; accToggle.disabled = false; } });
      return;
    }
    const applyNode = e.target.closest('[data-apply-node]');
    if (applyNode) {
      const [ai, nj] = applyNode.dataset.applyNode.split(':').map(Number), a = getAcc(ai);
      const targetNode = ALL_NODES[nj];
      if (!a || !targetNode || !window.WB_BRIDGE?.isLive || !a.uid || !targetNode[3]) {
        sonner('改绑节点需要实机核心支持', 'error');
        return;
      }
      window.WB_BRIDGE.bindAccount(a.uid, targetNode[3], true, a.revision).then(() => {
        burstSparks(e.clientX, e.clientY);
        closeDrawer();
        hydrateFromRust();
        sonner(`${a.name} 已改绑至 ${targetNode[0]}`);
      }).catch(err => sonner(err.message || '改绑节点失败', 'error'));
      return;
    }

    const nsub = e.target.closest('[data-node-sub]');
    if (nsub) {
      const nextSub = nsub.dataset.nodeSub;
      if (state.nodeSub === nextSub) return;
      const prevIdx = SUB_LINKS.findIndex(x => x.id === (state.nodeSub || 'all'));
      const nextIdx = SUB_LINKS.findIndex(x => x.id === nextSub);
      const slideDir = nextIdx >= prevIdx ? 1 : -1;
      state.nodeSub = nextSub;
      renderExit(true, false, slideDir);
      return;
    }
    const nc = e.target.closest('[data-node-idx]');
    if (nc && !e.target.closest('[data-action]')) { openNodeDrawer(+nc.dataset.nodeIdx); return; }
    const mr = e.target.closest('[data-model-realm]');
    if (mr) {
      const nextR = mr.dataset.modelRealm;
      if (state.modelRealm === nextR) return;
      const ord = { ALL: 0, GLOBAL: 1, CN: 2 };
      const slideDir = (ord[nextR] ?? 0) >= (ord[state.modelRealm] ?? 0) ? 1 : -1;
      state.modelRealm = nextR;
      renderModels(true, false, slideDir);
      return;
    }
    const md = e.target.closest('[data-model]');
    if (md && !e.target.closest('[data-action]')) { openModelDrawer(md.dataset.model, md.dataset.modelRealmItem || null); return; }

    const pf = e.target.closest('[data-pts-filter]');
    if (pf) {
      const nextPf = pf.dataset.ptsFilter;
      if (state.ptsFilter === nextPf) return;
      const ord = { all: 0, urgent: 1 };
      const slideDir = (ord[nextPf] ?? 0) >= (ord[state.ptsFilter] ?? 0) ? 1 : -1;
      state.ptsFilter = nextPf;
      renderPoints(true, slideDir);
      return;
    }
    const phr = e.target.closest('[data-pts-hrange]');
    if (phr) {
      const next = phr.dataset.ptsHrange;
      if (state.ptsHeroRange === next) return;
      state.ptsHeroRange = next;
      persistPreferences();
      const updatePtsChart = () => {
        const box = $('pts-hero-chart-box'), seg = $('pts-hero-seg'), dEl = $('pts-hero-delta');
        if (!box || !seg) { renderPoints(); return; }
        seg.querySelectorAll('button').forEach(b => b.classList.toggle('on', b.dataset.ptsHrange === next));
        positionSegments(seg.parentElement);
        const hero = getPtsHeroData(next);
        if (dEl) {
          dEl.className = `trend-chip ${Number(hero.delta) >= 0 ? 'up' : 'down'}`;
          dEl.textContent = `${Number(hero.delta) >= 0 ? '+' : ''}${hero.delta}%`;
        }
        morphInteractiveLineChart(box, {
          values: hero.values,
          labels: hero.labels,
          color: '#3fb97a',
          unit: ' 分',
          w: 620,
          h: 170
        });
        if ($('pts-hero-axis')) {
          $('pts-hero-axis').innerHTML = hero.labels.map(l => `<span>${esc(l)}</span>`).join('');
        }
      };
      if (next === '30D' && state.creditHistory['30D'].length < 2 && window.WB_BRIDGE?.isLive) {
        window.WB_BRIDGE.getCreditHistory('30D').then(res => {
          if (Array.isArray(res?.points)) state.creditHistory['30D'] = res.points;
        }).catch(() => {}).finally(updatePtsChart);
      } else {
        updatePtsChart();
      }
      return;
    }
    const adr = e.target.closest('[data-acc-drange]');
    if (adr) {
      const [rng, idxRaw] = adr.dataset.accDrange.split(':');
      const idx = +idxRaw;
      if (state.accDrawerRange === rng) return;
      state.accDrawerRange = rng;
      const a = getAcc(idx);
      const box = $('acc-drawer-chart-box');
      const seg = $('acc-drawer-seg');
      if (!a || !box || !seg) { openAccountDrawer(idx); return; }
      seg.querySelectorAll('button').forEach(b => b.classList.toggle('on', b.dataset.accDrange === adr.dataset.accDrange));
      positionSegments(seg.parentElement);
      const trend = buildAccountCreditTrend(a, rng);
      if ($('acc-drawer-axis')) {
        $('acc-drawer-axis').innerHTML = trend.axisLabels.map(l => `<span>${esc(l)}</span>`).join('');
      }
      morphInteractiveLineChart(box, {
        values: trend.hasHist ? trend.values : [],
        labels: trend.labels,
        color: trend.color,
        unit: ' 积分',
        w: 460,
        h: 158,
        emptyText: '<div class="muted" style="text-align:center;font-size:12px">暂无足够历史余额轨迹</div>'
      });
      return;
    }
    const pa = e.target.closest('[data-pkg-acc]');
    if (pa) { openPackageDrawer(+pa.dataset.pkgAcc); return; }

    const accAddTab = e.target.closest('[data-acc-add-tab]');
    if (accAddTab) {
      const nextTab = accAddTab.dataset.accAddTab;
      if (state.accAddTab === nextTab) return;
      const dirCls = nextTab === 'file' ? 'win-slide-right' : 'win-slide-left';
      state.accAddTab = nextTab;
      const stage = $('acc-add-stage'), seg = $('acc-add-seg');
      if (stage && seg) {
        seg.querySelectorAll('button').forEach(b => b.classList.toggle('on', b.dataset.accAddTab === nextTab));
        positionSegments(seg.parentElement);
        stage.classList.remove('win-slide-right', 'win-slide-left');
        stage.innerHTML = renderAccAddStageContent();
        void stage.offsetWidth;
        if (!reducedMotion()) stage.classList.add(dirCls);
        const footEl = $('drawer')?.querySelector('.drawer-foot');
        if (nextTab === 'file' && !footEl && $('drawer')) {
          $('drawer').insertAdjacentHTML('beforeend', `<div class="drawer-foot"><button class="btn-primary btn-sm" data-action="submit-acc-file">确认导入文件</button></div>`);
        } else if (nextTab === 'oauth' && footEl) {
          footEl.remove();
        }
        const hPill = $('drawer')?.querySelector('.drawer-head .pill');
        if (hPill) hPill.textContent = nextTab === 'oauth' ? '授权登录' : '导入 / 导出';
      } else openAccountAddDrawer(true);
      return;
    }
    const oauthRealmBtn = e.target.closest('[data-oauth-realm]');
    if (oauthRealmBtn) {
      state.oauthRealm = oauthRealmBtn.dataset.oauthRealm;
      document.querySelectorAll('[data-oauth-realm]').forEach(b => b.classList.toggle('on', b === oauthRealmBtn));
      return;
    }
    const oauthNodeBtn = e.target.closest('[data-oauth-node]');
    if (oauthNodeBtn) {
      state.oauthNodeId = oauthNodeBtn.dataset.oauthNode;
      document.querySelectorAll('[data-oauth-node]').forEach(b => b.classList.toggle('on', b === oauthNodeBtn));
      return;
    }
    const uModel = e.target.closest('[data-usage-model]');
    if (uModel) { openUsageModelDrawer(uModel.dataset.usageModel); return; }
    const uMRng = e.target.closest('[data-usage-mrange]');
    if (uMRng) {
      const rawMr = String(uMRng.dataset.usageMrange || '');
      const sepMr = rawMr.indexOf(':');
      const rng = sepMr >= 0 ? rawMr.slice(0, sepMr) : rawMr;
      const mid = sepMr >= 0 ? rawMr.slice(sepMr + 1) : '';
      const box = $('usage-m-chart-box'), seg = $('usage-m-seg');
      if (!box || !seg) { openUsageModelDrawer(mid, rng); return; }
      seg.querySelectorAll('button').forEach(b => b.classList.toggle('on', b.dataset.usageMrange === uMRng.dataset.usageMrange));
      positionSegments(seg.parentElement);
      const is6 = rng === '6H';
      const set = USAGE_SETS[rng] || USAGE_SETS['24H'];
      const exact = (set.models || []).find(x => x.id === mid);
      const ref24 = (USAGE_SETS['24H']?.models || []).find(x => x.id === mid);
      const m = exact || {
        id: mid,
        name: ref24?.name || mid,
        req: 0,
        tokens_raw: 0,
        points: 0,
        points_estimated: false,
        color: ref24?.color || '#3fb97a',
        hourly_24h: is6 ? [] : (Array.isArray(ref24?.hourly_24h) ? ref24.hourly_24h : []),
        hourly_6h: Array(6).fill(0)
      };
      const vals = is6
        ? (Array.isArray(m.hourly_6h) && m.hourly_6h.length ? m.hourly_6h : Array(6).fill(0))
        : (Array.isArray(m.hourly_24h) && m.hourly_24h.length ? m.hourly_24h : Array(24).fill(0));
      const { hourLabels: lbls, axisLabels } = resolveUsageTimeLabels(rng, vals.length);
      const totalCalls = vals.reduce((s, v) => s + Number(v || 0), 0);
      if ($('usage-m-win')) $('usage-m-win').textContent = is6 ? '6 小时' : '24 小时';
      if ($('usage-m-calls')) $('usage-m-calls').textContent = `${fmt(totalCalls)} 次`;
      if ($('usage-m-tok')) $('usage-m-tok').textContent = fmtTok(m.tokens_raw || 0);
      if ($('usage-m-pts')) $('usage-m-pts').textContent = `${m.points_estimated ? '≈' : ''}${fmtPts(m.points || 0)}`;
      if ($('usage-m-axis')) $('usage-m-axis').innerHTML = axisLabels.map(l => `<span>${esc(l)}</span>`).join('');
      const hPill = $('drawer')?.querySelector('.drawer-head .pill');
      if (hPill) hPill.textContent = is6 ? '6H 调用' : '24H 调用';
      morphInteractiveLineChart(box, { values: vals, labels: lbls, color: m.color || '#3fb97a', unit: ' 次', w: 460, h: 162, yMinZero: true });
      return;
    }
    const uSort = e.target.closest('[data-usage-sort]');
    if (uSort) {
      const col = uSort.dataset.usageSort;
      if (state.usageSort === col) return;
      state.usageSort = col;
      state.usageDir = -1;
      renderUsage(true);
      return;
    }

    const qRetry = e.target.closest('[data-quick-retry]');
    if (qRetry) {
      e.stopPropagation();
      const idx = +qRetry.dataset.quickRetry, t = TASKS[idx];
      if (!t?.in_off_window) { sonner(`「${t?.name || '任务'}」当前不在官方执行窗内，禁止执行`, 'error'); return; }
      if (!window.WB_BRIDGE?.isLive) { sonner('未连接实时核心', 'error'); return; }
      if (qRetry.dataset.busy === '1') return;
      const origHtml = qRetry.innerHTML;
      qRetry.dataset.busy = '1';
      qRetry.disabled = true;
      qRetry.innerHTML = '<span class="spin-ring"></span>重试中…';
      sonner(`正在重试「${t.name}」…`, 'ok');
      window.WB_BRIDGE.runTask(t.key, { onlyFailed: true }).then(res => {
        burstSparks(e.clientX, e.clientY);
        const fc = Number(res.failed_count || 0), dc = Number(res.done_count || 0), sc = Number(res.skipped_count || 0);
        const firstErr = Array.isArray(res.errors) && res.errors[0] ? ` · ${res.errors[0]}` : '';
        const skipTxt = sc > 0 ? ` / 跳 ${sc}` : '';
        sonner(`「${t.name}」重试完成 · 成 ${dc}${skipTxt} / 败 ${fc}${firstErr}`, fc > 0 ? 'error' : 'ok');
        hydrateFromRust({ rerender: false }).then(() => updateTasksLiveInPlace());
      }).catch(err => sonner(err.message || '重跑任务被拒绝', 'error')).finally(() => {
        delete qRetry.dataset.busy;
        if (qRetry.isConnected) {
          qRetry.disabled = !TASKS[idx]?.in_off_window;
          qRetry.innerHTML = origHtml;
        }
      });
      return;
    }
    const qRun = e.target.closest('[data-quick-run]');
    if (qRun) {
      e.stopPropagation();
      const idx = +qRun.dataset.quickRun, t = TASKS[idx];
      if (!t?.in_off_window) { sonner(`「${t?.name || '任务'}」当前不在官方执行窗内，禁止执行`, 'error'); return; }
      if (!window.WB_BRIDGE?.isLive) { sonner('未连接实时核心', 'error'); return; }
      if (qRun.dataset.busy === '1') return;
      const origHtml = qRun.innerHTML;
      qRun.dataset.busy = '1';
      qRun.disabled = true;
      qRun.innerHTML = '<span class="spin-ring"></span>执行中…';
      sonner(`正在执行「${t.name}」…`, 'ok');
      window.WB_BRIDGE.runTask(t.key).then(res => {
        burstSparks(e.clientX, e.clientY);
        const fc = Number(res.failed_count || 0), dc = Number(res.done_count || 0), sc = Number(res.skipped_count || 0);
        const firstErr = Array.isArray(res.errors) && res.errors[0] ? ` · ${res.errors[0]}` : '';
        const skipTxt = sc > 0 ? ` / 跳 ${sc}` : '';
        sonner(`「${t.name}」执行完成 · 成 ${dc}${skipTxt} / 败 ${fc}${firstErr}`, fc > 0 ? 'error' : 'ok');
        hydrateFromRust({ rerender: false }).then(() => updateTasksLiveInPlace());
      }).catch(err => sonner(err.message || '执行任务被拒绝', 'error')).finally(() => {
        delete qRun.dataset.busy;
        if (qRun.isConnected) {
          qRun.disabled = !TASKS[idx]?.in_off_window;
          qRun.innerHTML = origHtml;
        }
      });
      return;
    }

    const tWinBtn = e.target.closest('[data-travel-win]');
    if (tWinBtn) {
      e.stopPropagation();
      const nextMode = tWinBtn.dataset.travelWin;
      const travelIdx = TASKS.findIndex(x => x.key === 'travel');
      if (travelIdx < 0) return;
      const prevMode = getEffectiveTravelWin(TASKS[travelIdx]);
      if (prevMode === nextMode) return;
      state.travelWinMode = nextMode;
      const unit = document.querySelector(`.task-row-unit[data-task-unit="${travelIdx}"]`);
      unit?.querySelectorAll('[data-travel-win]').forEach(b => b.classList.toggle('on', b.dataset.travelWin === nextMode));
      const listEl = $(`tq-list-${travelIdx}`);
      if (listEl) {
        const cls = nextMode === 'rec' ? 'win-slide-right' : 'win-slide-left';
        listEl.classList.remove('win-slide-right', 'win-slide-left');
        listEl.innerHTML = renderTaskQueueRows(TASKS[travelIdx], travelIdx);
        void listEl.offsetWidth;
        listEl.classList.add(cls);
      }
      return;
    }
    const tdWin = e.target.closest('[data-travel-drawer-win]');
    if (tdWin) {
      e.stopPropagation();
      const [tiStr, mode] = tdWin.dataset.travelDrawerWin.split(':');
      const ti = +tiStr, t = TASKS[ti];
      const listEl = $('drawer-sched-list');
      if (!t || !listEl) { openTaskDrawer(ti, -1, mode, true); return; }
      const prevMode = listEl.dataset.mode || getEffectiveTravelWin(t);
      if (prevMode === mode) return;
      listEl.dataset.mode = mode;
      const isRec = mode === 'rec';
      if ($('drawer-tl-head')) $('drawer-tl-head').textContent = isRec ? '回收窗时间轴' : '执行窗时间轴';
      if ($('drawer-sched-head')) $('drawer-sched-head').textContent = isRec ? '回收窗账号排程' : '执行窗账号排程';
      if ($('drawer-sched-col0')) $('drawer-sched-col0').textContent = isRec ? '回收时间' : '时间';
      $('drawer-tl-tabs')?.querySelectorAll('.tq-win-tab').forEach(b => b.classList.toggle('on', b.dataset.travelDrawerWin === `${ti}:${mode}`));
      $('drawer-tl-exec')?.classList.toggle('is-selected', !isRec);
      $('drawer-tl-rec')?.classList.toggle('is-selected', isRec);
      const rowsData = buildTaskDrawerRowsHtml(t, mode, -1);
      const cls = isRec ? 'win-slide-right' : 'win-slide-left';
      listEl.classList.remove('win-slide-right', 'win-slide-left');
      listEl.innerHTML = rowsData.html;
      void listEl.offsetWidth;
      listEl.classList.add(cls);
      refreshOverflowFades($('drawer'));
      return;
    }
    const tSched = e.target.closest('[data-task-sched]');
    if (tSched) {
      const [ti, ai] = tSched.dataset.taskSched.split(':').map(Number);
      openTaskScheduleDrawer(ti, isNaN(ai) ? -1 : ai, 'all', false);
      return;
    }
    const sFilt = e.target.closest('[data-sched-filter]');
    if (sFilt) {
      const [ti, ai, f] = sFilt.dataset.schedFilter.split(':');
      openTaskScheduleDrawer(+ti, +ai, f, true);
      return;
    }

    const tk = e.target.closest('[data-task-idx]');
    if (tk) {
      if (performance.now() < suppressTaskCardClickUntil) return;
      if (e.target.closest('[data-hold-action], [data-quick-retry], .task-quick-actions')) return;
      openTaskDrawer(+tk.dataset.taskIdx);
      return;
    }
    const ur = e.target.closest('[data-usage-range]');
    if (ur) { if (state.usageRange === ur.dataset.usageRange) return; state.usageRange = ur.dataset.usageRange; persistPreferences(); renderUsage(true); return; }
    const lf = e.target.closest('[data-log-filter]');
    if (lf) {
      const next = lf.dataset.logFilter;
      if (state.logFilter === next) return;
      state.logFilter = next;
      state.logPage = 1;
      renderLogs(true, false, 'filter');
      return;
    }
    const lp = e.target.closest('[data-log-page]');
    if (lp) {
      const act = lp.dataset.logPage;
      const prevPage = state.logPage;
      if (act === 'prev') state.logPage = Math.max(1, state.logPage - 1);
      else if (act === 'next') state.logPage = state.logPage + 1;
      if (state.logPage !== prevPage) renderLogs(true, false, state.logPage > prevPage ? 'page-next' : 'page-prev');
      return;
    }
    const lr = e.target.closest('[data-log-idx]');
    if (lr) { openLogDrawer(+lr.dataset.logIdx); return; }
    const st = e.target.closest('[data-set-tab]');
    if (st) {
      const next = st.dataset.setTab;
      if (state.settingsTab === next) return;
      const dir = next === 'mobile' ? 'right' : 'left';
      state.settingsTab = next; renderSettings(dir); return;
    }
    const pTab = e.target.closest('[data-plugin-tab], [data-plugin-tab-jump]');
    if (pTab) {
      const order = ['all', 'spec'];
      const next = pTab.dataset.pluginTab || pTab.dataset.pluginTabJump;
      if (!order.includes(next) || state.pluginTab === next) return;
      const dir = order.indexOf(next) > order.indexOf(state.pluginTab) ? 'right' : 'left';
      state.pluginTab = next; renderPlugin(dir); return;
    }
    const pFlt = e.target.closest('[data-plugin-filter]');
    if (pFlt) {
      const next = pFlt.dataset.pluginFilter;
      if (state.pluginFilter === next) return;
      state.pluginFilter = next;
      const list = Array.isArray(state.plugins) ? state.plugins : [];
      document.querySelectorAll('#view-plugin [data-plugin-filter]').forEach(b => b.classList.toggle('on', b.dataset.pluginFilter === next));
      if (list.length) {
        const q = String(state.pluginQuery || '').trim().toLowerCase();
        const filtered = list.filter(p => {
          if (next === 'enabled' && !p.enabled) return false;
          if (next === 'disabled' && p.enabled) return false;
          if (next === 'attention' && !['untrusted', 'tampered', 'error'].includes(p.state)) return false;
          if (q && !`${p.id} ${p.name || ''} ${p.description || ''}`.toLowerCase().includes(q)) return false;
          return true;
        });
        const host = $('plugin-list-host');
        if (host) flipReorderGrid(host, '.plugin-row[data-plugin-row]', 'data-plugin-row', buildPluginRowsHtml(filtered));
      }
      return;
    }
    const pOpen = e.target.closest('[data-plugin-open]');
    if (pOpen) { navTo('plugin:' + pOpen.dataset.pluginOpen); return; }
    const pDet = e.target.closest('[data-plugin-detail]');
    if (pDet) { openPluginDrawer(pDet.dataset.pluginDetail); return; }
    const pTrust = e.target.closest('[data-plugin-trust]');
    if (pTrust && window.WB_BRIDGE?.isLive) {
      if (pTrust.dataset.busy === '1') return;
      const pid = pTrust.dataset.pluginTrust;
      const origHtml = pTrust.innerHTML;
      pTrust.dataset.busy = '1';
      pTrust.disabled = true;
      pTrust.innerHTML = `<span class="spin-ring"></span><span>启用中</span>`;
      window.WB_BRIDGE.trustPlugin(pid, { enable: true, expectedRevision: state.pluginsRevision })
        .then(res => { applyPluginsSnapshot(res); sonner('已信任并启用插件'); })
        .catch(err => {
          if (err?.data?.latest?.plugins) {
            applyPluginsSnapshot(err.data.latest);
          } else {
            if (err?.data?.revision != null) state.pluginsRevision = Number(err.data.revision);
            if (err?.status === 409 || err?.status >= 500) {
              window.WB_BRIDGE.getPlugins().then(applyPluginsSnapshot).catch(() => {});
            }
          }
          if (pTrust.isConnected) {
            delete pTrust.dataset.busy;
            pTrust.disabled = false;
            pTrust.innerHTML = origHtml;
          }
          sonner(err.message || '启用失败', 'error');
        });
      return;
    }
    const pTog = e.target.closest('[data-plugin-toggle]');
    if (pTog && window.WB_BRIDGE?.isLive) {
      if (pTog.classList.contains('is-pending')) return;
      const pid = pTog.dataset.pluginToggle;
      const cur = findPluginById(pid);
      const prevEnabled = !!cur?.enabled;
      const nextEnabled = !prevEnabled;
      // 点击瞬间先做平滑乐观滑动，避免等后端进程启停造成按钮冻结感
      pTog.setAttribute('aria-checked', String(nextEnabled));
      pTog.classList.add('is-pending');
      pTog.disabled = true;
      window.WB_BRIDGE.updatePlugin(pid, { enabled: nextEnabled }, state.pluginsRevision)
        .then(res => { applyPluginsSnapshot(res); sonner(prevEnabled ? '已停用插件' : '已启用插件'); })
        .catch(err => {
          if (err?.data?.latest?.plugins) {
            applyPluginsSnapshot(err.data.latest);
          } else {
            if (err?.data?.revision != null) state.pluginsRevision = Number(err.data.revision);
            if (err?.status === 409 || err?.status >= 500) {
              window.WB_BRIDGE.getPlugins().then(applyPluginsSnapshot).catch(() => {});
            }
          }
          if (pTog.isConnected) {
            pTog.setAttribute('aria-checked', String(prevEnabled));
            pTog.classList.remove('is-pending');
            pTog.disabled = false;
          }
          sonner(err.message || '切换失败', 'error');
        });
      return;
    }
    const pCtrlTab = e.target.closest('[data-plugin-ctrl-tab]');
    if (pCtrlTab) {
      const pid = pCtrlTab.dataset.pluginCtrlTab;
      const next = pCtrlTab.dataset.tabId;
      const schema = state.pluginUiCache[pid];
      const tabs = Array.isArray(schema?.tabs) ? schema.tabs : [];
      const curId = state.pluginCtrlTabs[pid] || tabs[0]?.id;
      if (!next || curId === next) return;
      const order = tabs.map(t => t.id);
      const dir = order.indexOf(next) > order.indexOf(curId) ? 'right' : 'left';
      state.pluginCtrlTabs[pid] = next;
      patchPluginControlBody($('view-plugin-item'), pid, schema, dir);
      return;
    }
    const pTileFlt = e.target.closest('[data-plugin-tile-filter]');
    if (pTileFlt) {
      const fltKey = pTileFlt.dataset.pluginTileFilter;
      const pid = pTileFlt.dataset.pluginId;
      const secId = pTileFlt.dataset.secId;
      const secIdx = Number(pTileFlt.dataset.secIdx);
      const next = pTileFlt.dataset.val;
      if (!next) return;
      state.pluginTileFilter = state.pluginTileFilter || {};
      if (state.pluginTileFilter[fltKey] === next) return;
      state.pluginTileFilter[fltKey] = next;
      pTileFlt.parentElement?.querySelectorAll('[data-plugin-tile-filter]').forEach(b => b.classList.toggle('on', b.dataset.val === next));
      const schema = state.pluginUiCache[pid];
      const tabs = Array.isArray(schema?.tabs) ? schema.tabs : [];
      const curTab = tabs.find(t => t.id === (state.pluginCtrlTabs[pid] || tabs[0]?.id));
      const list = Array.isArray(curTab?.sections) ? curTab.sections : (Array.isArray(schema?.sections) ? schema.sections : []);
      const findSectionRec = (sections, targetId, targetIdx) => {
        if (!Array.isArray(sections)) return null;
        if (targetId) {
          for (const s of sections) {
            if (!s) continue;
            if (s.id === targetId) return s;
            if (Array.isArray(s.items)) {
              const nested = findSectionRec(s.items, targetId, -1);
              if (nested) return nested;
            }
            if (Array.isArray(s.sections)) {
              const nested = findSectionRec(s.sections, targetId, -1);
              if (nested) return nested;
            }
          }
          return null;
        }
        return sections[targetIdx] || null;
      };
      const sec = findSectionRec(list, secId, secIdx);
      const host = $(`plugin-tiles-host-${pid}-${secId || secIdx}`);
      if (sec && host) host.innerHTML = buildPluginTilesInner(sec, next);
      return;
    }
    const pTFlt = e.target.closest('[data-plugin-tfilter]');
    if (pTFlt) {
      const pid = pTFlt.dataset.pluginTfilter;
      const next = pTFlt.dataset.val;
      if (!next || state.pluginTicketFilter[pid] === next) return;
      state.pluginTicketFilter[pid] = next;
      document.querySelectorAll(`[data-plugin-tfilter="${pid}"]`).forEach(b => b.classList.toggle('on', b.dataset.val === next));
      const tSec = findTicketSection(state.pluginUiCache[pid]);
      const host = $('plugin-tickets-host');
      if (tSec && host) host.innerHTML = buildPluginTicketsInner(pid, tSec.items || []);
      return;
    }
    const pOpenTicket = e.target.closest('[data-plugin-open-ticket]');
    if (pOpenTicket && !e.target.closest('[data-plugin-act]')) {
      openPluginTicketDrawer(pOpenTicket.dataset.pluginOpenTicket, pOpenTicket.dataset.uid);
      return;
    }
    const pFormSw = e.target.closest('[data-plugin-form-switch]');
    if (pFormSw) {
      const next = pFormSw.getAttribute('aria-checked') !== 'true';
      pFormSw.setAttribute('aria-checked', String(next));
      const swName = String(pFormSw.dataset.pluginFormSwitch || '');
      const escName = typeof CSS !== 'undefined' && CSS.escape ? CSS.escape(swName) : swName.replace(/"/g, '\\"');
      const inp = pFormSw.parentElement?.querySelector(`input[name="${escName}"]`);
      if (inp) inp.value = String(next);
      return;
    }
    const pTGrp = e.target.closest('[data-plugin-tgroup]');
    if (pTGrp) {
      const pid = pTGrp.dataset.pluginTgroup;
      state.pluginTicketGroupByNode[pid] = !state.pluginTicketGroupByNode[pid];
      pTGrp.classList.toggle('btn-primary', !!state.pluginTicketGroupByNode[pid]);
      pTGrp.textContent = state.pluginTicketGroupByNode[pid] ? '按节点' : '按节点分组';
      const tSec = findTicketSection(state.pluginUiCache[pid]);
      const host = $('plugin-tickets-host');
      if (tSec && host) host.innerHTML = buildPluginTicketsInner(pid, tSec.items || []);
      return;
    }
    const pRefUi = e.target.closest('[data-plugin-refresh-ui]');
    if (pRefUi) { renderPluginControlPage(pRefUi.dataset.pluginRefreshUi); return; }
    const pAct = e.target.closest('[data-plugin-act]');
    if (pAct && window.WB_BRIDGE?.isLive) {
      const pid = pAct.dataset.pluginAct;
      const confirmMsg = pAct.dataset.confirm;
      if (confirmMsg && !window.confirm(confirmMsg)) return;
      const payload = { action: pAct.dataset.act };
      if (pAct.dataset.uid) payload.uid = pAct.dataset.uid;
      if (pAct.dataset.proxyId) payload.proxy_id = pAct.dataset.proxyId;
      if (pAct.dataset.count !== undefined && pAct.dataset.count !== '') {
        const parsedCnt = Number(pAct.dataset.count);
        if (Number.isFinite(parsedCnt)) payload.count = parsedCnt;
      }
      if (pAct.dataset.requestId) payload.request_id = pAct.dataset.requestId;
      pAct.disabled = true;
      window.WB_BRIDGE.invokePluginAction(pid, payload).then(res => {
        if (res?.copy_text) navigator.clipboard?.writeText(res.copy_text).catch(() => {});
        if (res?.download_file?.content != null) {
          const blob = new Blob([res.download_file.content], { type: res.download_file.mime || 'application/json' });
          const url = URL.createObjectURL(blob);
          const a = document.createElement('a');
          a.href = url; a.download = res.download_file.filename || 'plugin-export.json';
          document.body.appendChild(a); a.click(); a.remove();
          setTimeout(() => URL.revokeObjectURL(url), 1000);
        }
        sonner(res?.message || '操作已完成', 'ok');
        if (res?.refresh) renderPluginControlPage(pid);
      }).catch(err => sonner(err.message || '插件操作失败', 'error')).finally(() => { if (pAct.isConnected) pAct.disabled = false; });
      return;
    }
    const rpTo = e.target.closest('[data-route-page-to]');
    if (rpTo) {
      const next = Number(rpTo.dataset.routePageTo) === 1 ? 1 : 0;
      if (state.routePolicyPage === next) return;
      state.routePolicyPage = next;
      const seg = $('route-policy-seg');
      if (seg) {
        seg.querySelectorAll('button').forEach(b => {
          const on = Number(b.dataset.routePageTo) === next;
          b.classList.toggle('on', on);
          b.setAttribute('aria-selected', String(on));
        });
        positionSegments(seg.parentElement);
      }
      const stack = $('route-policy-stack');
      if (stack) {
        stack.querySelectorAll('[data-rp-pane]').forEach(p => {
          const on = Number(p.dataset.rpPane) === next;
          p.classList.toggle('on', on);
          p.setAttribute('aria-hidden', String(!on));
        });
      }
      return;
    }
    const dpTo = e.target.closest('[data-demote-page-to]');
    if (dpTo) {
      const next = Number(dpTo.dataset.demotePageTo) === 1 ? 1 : 0;
      if (state.demoteCardPage === next) return;
      state.demoteCardPage = next;
      const seg = $('demote-card-seg');
      if (seg) {
        seg.querySelectorAll('button').forEach(b => {
          const on = Number(b.dataset.demotePageTo) === next;
          b.classList.toggle('on', on);
          b.setAttribute('aria-selected', String(on));
        });
        positionSegments(seg.parentElement);
      }
      const stack = $('demote-card-stack');
      if (stack) {
        stack.querySelectorAll('[data-demote-pane]').forEach(p => {
          const on = Number(p.dataset.demotePane) === next;
          p.classList.toggle('on', on);
          p.setAttribute('aria-hidden', String(!on));
        });
      }
      return;
    }
    const concBtn = e.target.closest('[data-conc-strategy]');
    if (concBtn) {
      const next = concBtn.dataset.concStrategy === 'sticky' ? 'sticky' : 'spread';
      if (state.settings.concurrencyStrategy === next) return;
      state.settings.concurrencyStrategy = next;
      document.querySelectorAll('[data-conc-strategy]').forEach(b => {
        const on = b.dataset.concStrategy === next;
        b.classList.toggle('on', on);
        b.setAttribute('aria-checked', String(on));
      });
      syncSettingsDirtyUi();
      return;
    }
    const busyBtn = e.target.closest('[data-busy-mode]');
    if (busyBtn) {
      const next = ['wait_only', 'switch_only'].includes(busyBtn.dataset.busyMode) ? busyBtn.dataset.busyMode : 'wait_then_switch';
      if (state.settings.queueBusyMode === next) return;
      state.settings.queueBusyMode = next;
      document.querySelectorAll('[data-busy-mode]').forEach(b => {
        const on = b.dataset.busyMode === next;
        b.classList.toggle('on', on);
        b.setAttribute('aria-checked', String(on));
      });
      syncBusyConflictUi();
      syncSettingsDirtyUi();
      return;
    }
    const nbFlt = e.target.closest('[data-nb-filter]');
    if (nbFlt) {
      state.nodeBindFilter = nbFlt.dataset.nbFilter === 'all' ? 'all' : 'free';
      openNodeDrawer(+nbFlt.dataset.nodeIdx, true);
      return;
    }
    const nbPick = e.target.closest('[data-nb-pick]');
    if (nbPick) {
      const uid = nbPick.dataset.nbPick || '';
      state.nodeBindTargetUid = uid;
      const host = $('drawer');
      if (host) {
        host.querySelectorAll('.nb-acc-tile').forEach(el => el.classList.toggle('is-selected', el.dataset.nbPick === uid));
      }
      const moving = nbPick.dataset.nbMoving === '1';
      const btn = $('nb-bind-btn');
      if (btn) {
        btn.disabled = !uid;
        btn.textContent = moving ? '切换绑定至此出口' : '绑定至当前出口';
      }
      return;
    }
    const swToggle = e.target.closest('[data-toggle-setting]');
    if (swToggle) {
      const k = swToggle.dataset.toggleSetting;
      if (k === 'soft_cooldown' || k === 'autoRepairContext') return;
      if (state.settings[k] === undefined) state.settings[k] = false;
      state.settings[k] = !state.settings[k];
      swToggle.setAttribute('aria-checked', String(state.settings[k]));
      syncSettingsDirtyUi();
      return;
    }
    const rd = e.target.closest('[data-revoke-dev]');
    if (rd) { revokeDeviceWithParticles(rd.dataset.revokeDev, rd); return; }
    const sv = e.target.closest('[data-sel-ver]');
    if (sv) {
      const ver = sv.dataset.selVer;
      if (state.selVer === ver) return;
      const relList = Array.isArray(state.versionInfo?.releases) ? state.versionInfo.releases : [];
      const oldIdx = relList.findIndex(r => r.ver === state.selVer);
      const newIdx = relList.findIndex(r => r.ver === ver);
      const dirCls = newIdx > oldIdx ? 'win-slide-right' : 'win-slide-left';
      state.selVer = ver;
      const tabs = $('ver-tabs'), box = $('ver-detail-box'), stage = $('ver-detail-stage');
      if (tabs && box && stage) {
        tabs.querySelectorAll('.ver-tab').forEach(b => b.classList.toggle('on', b.dataset.selVer === ver));
        if (typeof tabs._cancelWheel === 'function') tabs._cancelWheel();
        const maxLeft = Math.max(0, tabs.scrollWidth - tabs.clientWidth);
        const goalLeft = Math.round(Math.max(0, Math.min(maxLeft, sv.offsetLeft - (tabs.clientWidth - sv.offsetWidth) / 2)));
        tabs.scrollTo({ left: goalLeft, behavior: reducedMotion() ? 'auto' : 'smooth' });
        box.scrollTop = 0;
        stage.classList.remove('win-slide-right', 'win-slide-left');
        stage.innerHTML = renderVersionDetail(ver);
        void stage.offsetWidth;
        if (!reducedMotion()) {
          stage.classList.add(dirCls);
          stage.addEventListener('animationend', () => {
            stage.classList.remove('win-slide-right', 'win-slide-left');
          }, { once: true });
        }
      } else renderVersion();
      return;
    }

    const actEl = e.target.closest('[data-action]');
    if (actEl) {
      const act = actEl.dataset.action;
      if (act === 'refresh-ov') {
        sonarPing(e.clientX, e.clientY);
        if (window.WB_BRIDGE?.isLive) {
          window.WB_BRIDGE.refreshSnapshot().then(() => hydrateFromRust({ rerender: false })).then(() => {
            if (state.page === 'overview') renderOverview();
          }).catch(() => {});
        }
        animateCountUps($('view-overview'));
        morphActionBtn(actEl, '已刷新本地快照');
      }
      else if (act === 'refresh-tasks') {
        sonarPing(e.clientX, e.clientY);
        if (window.WB_BRIDGE?.isLive) { window.WB_BRIDGE.refreshSnapshot().then(() => hydrateFromRust({ rerender: false })).then(() => updateTasksLiveInPlace(false)).catch(() => {}); }
        animateCountUps($('view-tasks'));
        morphActionBtn(actEl, '已刷新今日任务计划');
      }
      else if (act === 'refresh-people') {
        sonarPing(e.clientX, e.clientY);
        const runWave = () => {
          document.querySelectorAll('#view-people .heatmap').forEach(hm => {
            hm.classList.remove('wave'); void hm.offsetWidth; hm.classList.add('wave');
            setTimeout(() => hm.classList.remove('wave'), 900);
          });
        };
        runWave();
        if (window.WB_BRIDGE?.isLive) {
          window.WB_BRIDGE.refreshSnapshot().then(() => hydrateFromRust({ rerender: false })).then(() => {
            if (computeAccSig() !== lastAccSig) renderPeople(true, true);
          }).catch(() => {});
        }
        morphActionBtn(actEl, '已刷新账号池状态');
      }
      else if (act === 'refresh-points') {
        sonarPing(e.clientX, e.clientY);
        state.creditHistory['30D'] = [];
        if (window.WB_BRIDGE?.isLive) {
          window.WB_BRIDGE.refreshSnapshot().then(() => hydrateFromRust({ rerender: false })).then(() => {
            if (state.page === 'pie') renderPoints(false);
          }).catch(() => {});
        }
        morphActionBtn(actEl, '已刷新积分构成');
      }
      else if (act === 'toggle-model-disabled') {
        const mid = actEl.dataset.modelId;
        const realm = actEl.dataset.modelRealm || 'CN';
        const nextDis = actEl.dataset.disabled === '1';
        if (!mid || !window.WB_BRIDGE?.isLive) return;
        actEl.disabled = true;
        window.WB_BRIDGE.updateModelPolicy({ id: mid, realm, disabled: nextDis })
          .then(() => hydrateFromRust({ rerender: false }))
          .then(() => {
            if (state.page === 'box') renderModels(true, true);
            if ($('drawer')?.open) openModelDrawer(mid, realm, true);
            sonner(nextDis ? `已禁用模型「${mid}」` : `已启用模型「${mid}」`);
          })
          .catch(err => {
            actEl.disabled = false;
            sonner(err.message || '更新模型策略失败', 'error');
          });
      }
      else if (act === 'refresh-exit' || act === 'refresh-usage' || act === 'refresh-logs') {
        sonarPing(e.clientX, e.clientY);
        if (window.WB_BRIDGE?.isLive) {
          window.WB_BRIDGE.refreshSnapshot().then(() => hydrateFromRust({ rerender: false })).then(() => {
            if (act === 'refresh-exit' && computeExitSig() !== lastExitSig) renderExit(true, true);
            else if (act === 'refresh-usage' && state.page === 'bar') renderUsage(true);
            else if (act === 'refresh-logs' && computeLogSig() !== lastLogSig) renderLogs(true, true);
          }).catch(() => {});
        }
        morphActionBtn(actEl, '已同步实时数据');
      }
      else if (act === 'export-account') {
        const acc = getAcc(+actEl.dataset.accId);
        if (!acc || !acc.uid || !window.WB_BRIDGE?.isLive) { sonner('未连接实时核心', 'error'); return; }
        window.WB_BRIDGE.exportAccount(acc.uid).then(res => {
          const files = Array.isArray(res?.files) ? res.files : [];
          if (!files.length) { sonner('没有可导出的账号快照', 'error'); return; }
          files.forEach((f, idx) => {
            setTimeout(() => {
              const blob = new Blob([JSON.stringify(f.content, null, 2)], { type: 'application/json;charset=utf-8' });
              const url = URL.createObjectURL(blob);
              const link = document.createElement('a');
              link.href = url;
              link.download = f.filename || `${acc.name}-${f.kind || idx}.json`;
              document.body.appendChild(link);
              link.click();
              link.remove();
              setTimeout(() => URL.revokeObjectURL(url), 1000);
            }, idx * 240);
          });
          sonner(res.identical ? '快照与初始一致，已导出 1 份 JSON' : `已导出 ${files.length} 份 JSON（初始 + 当前）`);
        }).catch(err => sonner(err.message || '导出账号失败', 'error'));
      }
      else if (act === 'refresh-account-credits') {
        const acc = getAcc(+actEl.dataset.accId);
        if (!acc || !acc.uid || !window.WB_BRIDGE?.isLive) {
          sonner('未连接实时核心', 'error');
          return;
        }
        window.WB_BRIDGE.refreshAccountCredits(acc.uid).then(() => {
          burstSparks(e.clientX, e.clientY);
          hydrateFromRust().then(() => {
            const curUid = $('drawer')?.open ? drawerStack[drawerStack.length - 1]?.opts?._accUid : null;
            if (curUid === acc.uid) {
              const fresh = state.accounts.find(x => x.uid === acc.uid);
              if (fresh) openAccountDrawer(fresh.i, true);
            }
          });
          sonner(`「${acc.name}」余额已校准完成`);
        }).catch(err => sonner(err.message || '余额拉取失败', 'error'));
      }
      else if (act === 'force-enable-account') {
        const acc = getAcc(+actEl.dataset.accId);
        const enable = actEl.dataset.enable === '1';
        if (!acc || !acc.uid || !window.WB_BRIDGE?.isLive) return;
        window.WB_BRIDGE.forceEnableAccount(acc.uid, enable, acc.revision).then(() => {
          burstSparks(e.clientX, e.clientY);
          hydrateFromRust().then(() => {
            const curUid = $('drawer')?.open ? drawerStack[drawerStack.length - 1]?.opts?._accUid : null;
            if (curUid === acc.uid) {
              const fresh = state.accounts.find(x => x.uid === acc.uid);
              if (fresh) openAccountDrawer(fresh.i, true);
            }
          });
          sonner(enable ? `已强行启用「${acc.name}」` : `已恢复「${acc.name}」低额保护检查`);
        }).catch(err => sonner(err.message || '操作失败', 'error'));
      }
      else if (act === 'save-acc-notes') {
        const acc = getAcc(+actEl.dataset.accId);
        const notes = ($('acc-notes-input')?.value || '').trim();
        if (!acc || !acc.uid || !window.WB_BRIDGE?.isLive) return;
        window.WB_BRIDGE.updateAccount(acc.uid, { notes }, acc.revision).then(res => {
          acc.history = notes;
          if (res && res.revision) acc.revision = res.revision;
          sonner(`已保存「${acc.name}」备注`);
        }).catch(err => sonner(err.message || '保存备注失败', 'error'));
      }
      else if (act === 'unbind-account-node') {
        const acc = getAcc(+actEl.dataset.accId);
        if (!acc || !acc.uid || !window.WB_BRIDGE?.isLive) return;
        window.WB_BRIDGE.bindAccount(acc.uid, null, false, acc.revision).then(() => {
          burstSparks(e.clientX, e.clientY);
          closeDrawer();
          hydrateFromRust();
          sonner(`${acc.name} 已解除节点绑定`);
        }).catch(err => sonner(err.message || '解绑失败', 'error'));
      }
      else if (act === 'bind-node-to-acc') {
        const nid = actEl.dataset.nodeId;
        const uid = state.nodeBindTargetUid || '';
        const acc = state.accounts.find(x => x.uid === uid);
        if (!nid || !acc || !window.WB_BRIDGE?.isLive) return;
        const prevOwner = state.accounts.find(x => x.nodeId === nid && x.uid !== uid);
        window.WB_BRIDGE.bindAccount(uid, nid, true, acc.revision).then(() => {
          burstSparks(e.clientX, e.clientY);
          state.nodeBindTargetUid = '';
          hydrateFromRust().then(() => {
            const nextIdx = ALL_NODES.findIndex(x => x[3] === nid);
            if ($('drawer').open && nextIdx >= 0) openNodeDrawer(nextIdx, true);
          });
          sonner(prevOwner
            ? `已绑定账号「${acc.name}」（原账号「${prevOwner.name}」已释放为未绑定）`
            : `已绑定账号「${acc.name}」`);
        }).catch(err => sonner(err.message || '节点绑定失败', 'error'));
      }
      else if (act === 'unbind-node-acc') {
        const uid = actEl.dataset.accUid;
        const idx = +actEl.dataset.nodeIdx;
        const acc = state.accounts.find(x => x.uid === uid);
        const nid = acc?.nodeId || ALL_NODES[idx]?.[3] || '';
        if (!acc || !window.WB_BRIDGE?.isLive) return;
        window.WB_BRIDGE.bindAccount(uid, null, false, acc.revision).then(() => {
          burstSparks(e.clientX, e.clientY);
          state.nodeBindTargetUid = '';
          hydrateFromRust().then(() => {
            const nextIdx = nid ? ALL_NODES.findIndex(x => x[3] === nid) : idx;
            if ($('drawer').open && nextIdx >= 0) openNodeDrawer(nextIdx, true);
            else if ($('drawer').open) closeDrawer();
          });
          sonner(`已解除「${acc.name}」绑定`);
        }).catch(err => sonner(err.message || '解绑失败', 'error'));
      }
      else if (act === 'open-sub-manage') { state.editingSubId = null; openSubscriptionDrawer(false); }
      else if (act === 'edit-sub') { state.editingSubId = actEl.dataset.subId; openSubscriptionDrawer(true); }
      else if (act === 'cancel-edit-sub') { state.editingSubId = null; openSubscriptionDrawer(true); }
      else if (act === 'save-sub') {
        const sid = actEl.dataset.subId;
        const rev = +actEl.dataset.subRev || 1;
        const name = ($(`sub-edit-name-${sid}`)?.value || '').trim();
        const url = ($(`sub-edit-url-${sid}`)?.value || '').trim();
        if (!sid || !window.WB_BRIDGE?.isLive) return;
        const patch = {};
        if (name) patch.name = name;
        if (url) patch.url = url;
        if (!Object.keys(patch).length) { sonner('请填写需修改的字段', 'error'); return; }
        window.WB_BRIDGE.updateSubscription(sid, patch, rev).then(() => {
          state.editingSubId = null;
          hydrateFromRust({ rerender: false }).then(() => {
            renderExit(true);
            openSubscriptionDrawer(true);
          });
          sonner('订阅信息已更新');
        }).catch(err => sonner(err.message || '更新订阅失败', 'error'));
      }
      else if (act === 'submit-add-sub') {
        const name = ($('sub-add-name')?.value || '').trim();
        const url = ($('sub-add-url')?.value || '').trim();
        const content = ($('sub-add-content')?.value || '').trim();
        if (!url && !content) { sonner('请填写订阅 URL 或粘贴节点内容', 'error'); return; }
        if (!window.WB_BRIDGE?.isLive) return;
        window.WB_BRIDGE.addSubscription({ name: name || undefined, url: url || undefined, content: content || undefined }).then(res => {
          burstSparks(e.clientX, e.clientY);
          hydrateFromRust({ rerender: false }).then(() => {
            renderExit(true);
            openSubscriptionDrawer(true);
          });
          sonner(`订阅「${res.name || name || '自定义'}」已添加 · ${res.node_count ?? 0} 个节点`);
        }).catch(err => sonner(err.message || '添加订阅失败', 'error'));
      }
      else if (act === 'refresh-sub') {
        const sid = actEl.dataset.subId;
        if (!sid || !window.WB_BRIDGE?.isLive) return;
        window.WB_BRIDGE.refreshSubscription(sid).then(res => {
          burstSparks(e.clientX, e.clientY);
          hydrateFromRust({ rerender: false }).then(() => {
            renderExit(true);
            openSubscriptionDrawer(true);
          });
          sonner(`订阅已刷新 · ${res.node_count ?? 0} 个节点`);
        }).catch(err => sonner(err.message || '刷新订阅失败', 'error'));
      }
      else if (act === 'delete-sub') {
        const sid = actEl.dataset.subId;
        if (!sid || !window.WB_BRIDGE?.isLive) return;
        const oldIdx = SUB_LINKS.findIndex(x => x.id === sid);
        const fallbackId = oldIdx > 0 ? (SUB_LINKS[oldIdx - 1]?.id || 'all') : 'all';
        window.WB_BRIDGE.deleteSubscription(sid).then(() => {
          closeDrawer();
          if (state.page !== 'exit') navTo('exit');
          const chip = document.querySelector(`[data-node-sub="${CSS.escape(sid)}"]`);
          const finalize = () => {
            state.nodeSub = fallbackId;
            hydrateFromRust({ rerender: false }).then(() => {
              renderExit(false, true);
            });
            sonner('已删除订阅并回退至上一条');
          };
          if (chip && !reducedMotion() && typeof disintegrateElement === 'function') {
            disintegrateElement(chip, { mode: 'row', direction: 'up-right', accent: '#e56565', erodeDur: 340, particleLife: 480, onEroded: finalize });
          } else {
            finalize();
          }
        }).catch(err => sonner(err.message || '删除订阅失败', 'error'));
      }
      else if (act === 'test-node') {
        const idx = +actEl.dataset.nodeIdx;
        const entry = ALL_NODES[idx];
        if (!entry || !entry[3] || !window.WB_BRIDGE?.isLive) return;
        window.WB_BRIDGE.testNode(entry[3]).then(() => {
          burstSparks(e.clientX, e.clientY);
          hydrateFromRust().then(() => {
            const curTitle = $('drawer')?.open ? (drawerStack[drawerStack.length - 1]?.title || '') : '';
            const nextIdx = ALL_NODES.findIndex(x => x[3] === entry[3]);
            if (nextIdx >= 0 && curTitle.includes(entry[0])) openNodeDrawer(nextIdx, true);
          });
          sonner(`${entry[0]} 测速完成`);
        }).catch(err => sonner(err.message || '节点测速失败', 'error'));
      }
      else if (act === 'check-version' || act === 'apply-version-update') {
        if (!window.WB_BRIDGE?.isLive) return;
        const setRowProgress = (pct, msg, phase = 'updating') => {
          clearTimeout(state.verTimer);
          state.verCheckPhase = phase;
          state.verUpdatePct = pct;
          state.verUpdateMsg = msg;
          syncVersionActionBar();
        };
        if (act === 'check-version') {
          if (state.verCheckPhase === 'checking' || state.verCheckPhase === 'updating') return;
          clearTimeout(state.verTimer);
          state.verCheckPhase = 'checking';
          syncVersionActionBar();
          const t0 = Date.now();
          window.WB_BRIDGE.checkVersion()
            .then(chk => window.WB_BRIDGE.getVersion().then(res => ({ chk, res })))
            .then(({ chk, res }) => {
              state.versionInfo = res;
              const waitMs = Math.max(0, 420 - (Date.now() - t0));
              state.verTimer = setTimeout(() => {
                const lc = $('ver-last-checked');
                if (lc && res?.last_checked) lc.textContent = res.last_checked;
                const ok = chk.integrity_ok !== false;
                const hasUpdate = Boolean(chk && chk.update_available);
                if (!ok) {
                  state.verCheckPhase = 'err';
                  syncVersionActionBar();
                  sonner('完整性校验异常，请检查运行日志', 'error');
                  state.verTimer = setTimeout(() => {
                    if (state.verCheckPhase === 'err') { state.verCheckPhase = 'idle'; syncVersionActionBar(); }
                  }, 2800);
                  return;
                }
                if (hasUpdate) {
                  state.verLatestTag = chk.latest || '';
                  state.verCheckPhase = 'available';
                  syncVersionActionBar();
                  sonner(`发现可用更新 ${chk.latest || ''}，点击即可更新并重启`, 'ok');
                } else if (chk && chk.remote_error) {
                  state.verLatestTag = '';
                  state.verCheckPhase = 'err';
                  syncVersionActionBar();
                  sonner(`检查更新异常：${chk.remote_error}`, 'error');
                  state.verTimer = setTimeout(() => {
                    if (state.verCheckPhase === 'err') { state.verCheckPhase = 'idle'; syncVersionActionBar(); }
                  }, 2800);
                } else {
                  state.verLatestTag = '';
                  state.verCheckPhase = 'latest';
                  syncVersionActionBar();
                  sonner(`已是最新版本 · SHA-256 一致 · WAL v${chk.db_revision || '—'}`, 'ok');
                  state.verTimer = setTimeout(() => {
                    if (state.verCheckPhase === 'latest') { state.verCheckPhase = 'idle'; syncVersionActionBar(); }
                  }, 2400);
                }
              }, waitMs);
            })
            .catch(err => {
              const waitMs = Math.max(0, 320 - (Date.now() - t0));
              state.verTimer = setTimeout(() => {
                state.verCheckPhase = 'err';
                syncVersionActionBar();
                sonner(err.message || '版本检查失败', 'error');
                state.verTimer = setTimeout(() => {
                  if (state.verCheckPhase === 'err') { state.verCheckPhase = 'idle'; syncVersionActionBar(); }
                }, 2600);
              }, waitMs);
            });
        } else {
          if (state.verCheckPhase !== 'available') return;
          setRowProgress(12, '正在校验更新包…', 'updating');
          requestAnimationFrame(() => {
            if (state.verCheckPhase === 'updating') setRowProgress(26, '正在校验更新包…', 'updating');
          });
          setTimeout(() => {
            if (state.verCheckPhase === 'updating') setRowProgress(54, '正在应用更新并优雅重启…', 'updating');
          }, 280);
          window.WB_BRIDGE.applyVersionUpdate()
            .then(res => {
              setRowProgress(78, res.message || '等待服务重连…', 'updating');
              let tries = 0;
              if (state.waitBackAbort) { try { state.waitBackAbort.abort(); } catch {} }
              const pollBack = () => {
                if (state.verCheckPhase !== 'updating' || document.body.classList.contains('console-locked')) return;
                tries++;
                const pct = Math.min(95, 78 + tries * 3);
                setRowProgress(pct, '正在等待服务重启恢复…', 'updating');
                const ctrl = typeof AbortController !== 'undefined' ? new AbortController() : null;
                state.waitBackAbort = ctrl;
                const tmo = ctrl ? setTimeout(() => ctrl.abort(), 2000) : null;
                fetch('/healthz', { cache: 'no-store', signal: ctrl?.signal })
                  .then(r => {
                    if (tmo) clearTimeout(tmo);
                    if (r.ok && tries >= 2) {
                      setRowProgress(100, '服务已恢复，正在刷新…', 'done');
                      setTimeout(() => location.reload(), 650);
                      return true;
                    }
                    return false;
                  })
                  .catch(() => { if (tmo) clearTimeout(tmo); return false; })
                  .then(done => {
                    if (done) return;
                    if (tries >= 20) {
                      setRowProgress(100, '重连超时，请手动刷新', 'update-err');
                      state.verTimer = setTimeout(() => {
                        state.verCheckPhase = 'available';
                        syncVersionActionBar();
                      }, 3200);
                    } else {
                      state.verTimer = setTimeout(pollBack, 1100);
                    }
                  });
              };
              state.verTimer = setTimeout(pollBack, 1100);
            })
            .catch(err => {
              setRowProgress(100, err.message || '更新或重启失败', 'update-err');
              sonner(err.message || '更新或重启失败', 'error');
              state.verTimer = setTimeout(() => {
                state.verCheckPhase = 'available';
                syncVersionActionBar();
              }, 2600);
            });
        }
      }
      else if (act === 'acc-sort') { state.accDir = state.accSort === 'credit' ? -state.accDir : -1; state.accSort = 'credit'; persistPreferences(); renderPeople(true); }
      else if (act === 'open-acc-add') { stopOAuthPolling(); state.oauthLink = ''; state.oauthSessionId = ''; state.oauthStatus = ''; state.uploadedFileName = ''; state.uploadedFileObj = null; state.uploadedFiles = []; state.exportSelectedUids = null; openAccountAddDrawer(false); }
      else if (act === 'export-iso-all') {
        const all = state.accounts.filter(a => a.s === 1 && a.uid).map(a => a.uid);
        state.exportSelectedUids = all;
        document.querySelectorAll('[data-export-uid]').forEach(cb => { cb.checked = true; });
        const chip = $('export-iso-count'); if (chip) chip.textContent = `已选 ${all.length}/${all.length}`;
        const btn = $('export-iso-zip-btn'); if (btn) btn.disabled = all.length === 0;
      }
      else if (act === 'export-iso-none') {
        const total = state.accounts.filter(a => a.s === 1 && a.uid).length;
        state.exportSelectedUids = [];
        document.querySelectorAll('[data-export-uid]').forEach(cb => { cb.checked = false; });
        const chip = $('export-iso-count'); if (chip) chip.textContent = `已选 0/${total}`;
        const btn = $('export-iso-zip-btn'); if (btn) btn.disabled = true;
      }
      else if (act === 'export-isolated-zip') {
        if (!window.WB_BRIDGE?.isLive) { sonner('未连接实时核心', 'error'); return; }
        const uids = Array.isArray(state.exportSelectedUids) ? state.exportSelectedUids.slice() : [];
        if (!uids.length) { sonner('请先勾选至少一个令牌隔离账号', 'error'); return; }
        if (actEl.dataset.busy === '1') return;
        const origHtml = actEl.innerHTML;
        actEl.dataset.busy = '1';
        actEl.disabled = true;
        actEl.innerHTML = '<span class="spin-ring"></span>打包中…';
        window.WB_BRIDGE.exportAccountsZip(uids).then(({ blob, filename }) => {
          const url = URL.createObjectURL(blob);
          const link = document.createElement('a');
          link.href = url;
          link.download = filename;
          document.body.appendChild(link);
          link.click();
          link.remove();
          setTimeout(() => URL.revokeObjectURL(url), 1500);
          sonner(`已打包下载 ${uids.length} 个隔离账号：${filename}`);
        }).catch(err => {
          sonner(err.message || '导出 ZIP 失败', 'error');
        }).finally(() => {
          delete actEl.dataset.busy;
          if (actEl.isConnected) {
            actEl.disabled = !(state.exportSelectedUids?.length);
            actEl.innerHTML = origHtml;
          }
        });
      }
      else if (act === 'gen-oauth-link') {
        if (!window.WB_BRIDGE?.isLive) { sonner('未连接实时核心', 'error'); return; }
        const realm = state.oauthRealm || 'cn_personal';
        const nodeId = state.oauthNodeId || '';
        const name = ($('oauth-acc-name')?.value || '').trim();
        state.oauthRealm = realm;
        stopOAuthPolling();
        window.WB_BRIDGE.startOAuth({ realm, node_id: nodeId || undefined, name: name || undefined }).then(res => {
          state.oauthLink = res.url || '';
          state.oauthSessionId = res.id || res.state || '';
          state.oauthStatus = '等待授权中…';
          burstSparks(e.clientX, e.clientY);
          openAccountAddDrawer(true);
          sonner('已生成 OAuth 授权链接，正在后台自动轮询');
          if (state.oauthSessionId) {
            let oauthPollInFlight = false;
            const pollSid = state.oauthSessionId;
            oauthPollTimer = setInterval(() => {
              if (oauthPollInFlight || state.oauthSessionId !== pollSid) return;
              oauthPollInFlight = true;
              window.WB_BRIDGE.pollOAuth(pollSid).then(p => {
                if (p && p.done) {
                  stopOAuthPolling();
                  state.oauthStatus = '授权成功';
                  closeDrawer();
                  hydrateFromRust();
                  sonner(`OAuth 授权成功：${p.name || p.uid}`);
                }
              }).catch(err => {
                if (err && err.status === 404) {
                  stopOAuthPolling();
                  state.oauthStatus = '会话已过期，请重新生成';
                  sonner('OAuth 会话已过期，请重新生成授权链接', 'error');
                }
              }).finally(() => { oauthPollInFlight = false; });
            }, 3000);
          }
        }).catch(err => sonner(err.message || '生成授权链接失败', 'error'));
      }
      else if (act === 'pick-acc-file') { $('acc-file-input')?.click(); }
      else if (act === 'submit-acc-file') {
        const files = (state.uploadedFiles && state.uploadedFiles.length)
          ? state.uploadedFiles
          : (state.uploadedFileObj ? [state.uploadedFileObj] : []);
        if (!files.length) { sonner('请先选择本地账号文件', 'error'); return; }
        if (!window.WB_BRIDGE?.isLive) { sonner('未连接实时核心', 'error'); return; }
        readImportItemsFromFiles(files).then(items => {
          if (!items.length) throw new Error('未在所选文件中解析到有效的账号 JSON');
          return window.WB_BRIDGE.importAccountsBatch(items);
        }).then(res => {
          state.uploadedFileName = '';
          state.uploadedFileObj = null;
          state.uploadedFiles = [];
          burstSparks(e.clientX, e.clientY);
          closeDrawer();
          hydrateFromRust();
          const n = (res.imported || []).length;
          const ov = (res.overwritten || []).length;
          const skList = Array.isArray(res.skipped) ? res.skipped : [];
          const sk = skList.length;
          const skReason = sk && skList[0]?.reason ? `（${skList[0].reason}）` : '';
          sonner(`文件导入完成：新增 ${n} 个${ov ? `，覆盖 ${ov} 个` : ''}${sk ? `，跳过 ${sk} 个${skReason}` : ''}`);
        }).catch(err => sonner(err.message || '账号文件解析或导入失败', 'error'));
      }
      else if (act === 'delete-account') {
        const delAcc = getAcc(+actEl.dataset.accId);
        if (!delAcc) return;
        const delUid = delAcc.uid;
        if (window.WB_BRIDGE?.isLive) {
          actEl.disabled = true;
          window.WB_BRIDGE.deleteAccount(delUid).then(() => {
            const cur = state.accounts.find(a => a.uid === delUid);
            if (cur) deleteAccountWithParticles(cur.i);
          }).catch(err => {
            actEl.disabled = false;
            sonner(err.message || '删除账号失败', 'error');
          });
        } else {
          deleteAccountWithParticles(delAcc.i);
        }
      }
      else if (act === 'toggle-hide-timeout') {
        const next = !state.hideTimeoutNodes;
        state.hideTimeoutNodes = next;
        persistPreferences();
        actEl.setAttribute('aria-checked', String(next));
        const grid = $('node-grid-host');
        if (!grid) { renderExit(true); return; }
        const cards = [...grid.querySelectorAll('.node-card')];
        if (!cards.length) { renderExit(true); return; }
        const flipFrom = firstRectsMap => {
          if (reducedMotion()) return;
          const moving = [];
          cards.forEach(c => {
            if (c.classList.contains('is-hidden-node')) return;
            const f = firstRectsMap.get(c);
            const l = c.getBoundingClientRect();
            if (f) {
              const dx = f.left - l.left;
              const dy = f.top - l.top;
              if (Math.abs(dx) > 0.5 || Math.abs(dy) > 0.5) {
                c.style.transition = 'none';
                c.style.transform = `translate3d(${dx}px, ${dy}px, 0)`;
                moving.push(c);
              }
            }
          });
          if (moving.length) {
            void grid.offsetHeight;
            requestAnimationFrame(() => {
              moving.forEach(c => {
                c.style.transition = 'transform 0.38s cubic-bezier(0.22, 1, 0.36, 1)';
                c.style.transform = 'translate3d(0, 0, 0)';
                const clean = () => { c.style.transition = ''; c.style.transform = ''; c.removeEventListener('transitionend', clean); };
                c.addEventListener('transitionend', clean);
                setTimeout(clean, 430);
              });
            });
          }
        };
        if (next) {
          const timeoutCards = cards.filter(c => c.classList.contains('is-timeout') && !c.classList.contains('is-hidden-node'));
          if (timeoutCards.length && !reducedMotion()) {
            timeoutCards.forEach(c => { c.classList.remove('timeout-entering'); c.classList.add('timeout-leaving'); });
            setTimeout(() => {
              const firstRects = new Map();
              cards.forEach(c => { if (!c.classList.contains('is-hidden-node')) firstRects.set(c, c.getBoundingClientRect()); });
              timeoutCards.forEach(c => { c.classList.remove('timeout-leaving'); c.classList.add('is-hidden-node'); });
              flipFrom(firstRects);
            }, 250);
          } else {
            timeoutCards.forEach(c => c.classList.add('is-hidden-node'));
          }
          return;
        }
        const firstRects = new Map();
        cards.forEach(c => { if (!c.classList.contains('is-hidden-node')) firstRects.set(c, c.getBoundingClientRect()); });
        cards.forEach(c => {
          if (c.classList.contains('is-timeout')) {
            c.classList.remove('timeout-leaving', 'is-hidden-node');
            if (!reducedMotion()) {
              c.classList.remove('timeout-entering');
              void c.offsetWidth;
              c.classList.add('timeout-entering');
              setTimeout(() => c.classList.remove('timeout-entering'), 360);
            }
          }
        });
        flipFrom(firstRects);
      }
      else if (act === 'download-logs') {
        const lines = LOGS.map(l => `[${l.time}] [${l.tone === 's1' ? 'ERROR' : l.tone === 's2' ? 'WARN' : 'INFO'}] [${l.type}] ${l.id} - ${l.msg} (${l.status})`).join('\n');
        const blob = new Blob([lines], { type: 'text/plain;charset=utf-8' });
        const a = document.createElement('a');
        a.href = URL.createObjectURL(blob);
        a.download = `workbuddy-console-${new Date(Date.now() + 8 * 3600000).toISOString().slice(0, 10)}.log`;
        a.click();
        setTimeout(() => URL.revokeObjectURL(a.href), 1500);
        burstSparks(e.clientX, e.clientY);
        sonner('已开始下载日志文件');
      }
      else if (act === 'toggle-daily') {
        state.settings.dailyTasks = !state.settings.dailyTasks;
        actEl.setAttribute('aria-checked', String(state.settings.dailyTasks));
        const ph = $('daily-status-pill');
        if (ph) ph.innerHTML = pill(state.settings.dailyTasks ? '已开启' : '已暂停', state.settings.dailyTasks ? 's0' : 's4');
        syncSettingsDirtyUi();
      }
      else if (act === 'toggle-lock-search') {
        state.settings.lockSearchInputs = !state.settings.lockSearchInputs;
        actEl.setAttribute('aria-checked', String(state.settings.lockSearchInputs));
        syncSettingsDirtyUi();
      }
      else if (act === 'set-think-fb') {
        syncThinkFallbackUi(actEl.dataset.val, true);
        syncSettingsDirtyUi();
      }
      else if (act === 'save-all-settings') {
        const norm = computeSettingsFormNormalized();
        Object.assign(state.settings, norm);
        state.lockSearchInputs = !!norm.lockSearchInputs;
        if (state.lockSearchInputs) {
          state.accQuery = '';
          state.nodeQuery = '';
          state.pluginQuery = '';
          state.pluginTicketQuery = {};
        }
        const payload = { ...norm };
        if (window.WB_BRIDGE?.isLive) {
          actEl.disabled = true;
          window.WB_BRIDGE.saveSettings(payload).then(() => {
            captureSettingsBaseline();
            persistPreferences();
            const sb = $('save-settings-btn');
            if (sb) sb.textContent = '保存设置';
            state.maintMeta.paused = !state.settings.dailyTasks;
            state.logMeta.retentionDays = norm.logRetentionDays;
            state.logMeta.minDiskFreeGb = norm.minDiskFreeGb;
            burstSparks(e.clientX, e.clientY);
            hydrateFromRust({ rerender: false });
            sonner('系统设置已持久化至 SQLite WAL 并热生效');
          }).catch(err => {
            sonner(err.message || '保存设置失败', 'error');
          }).finally(() => {
            actEl.disabled = false;
          });
        } else {
          captureSettingsBaseline();
          const sb = $('save-settings-btn');
          if (sb) sb.textContent = '保存设置';
          burstSparks(e.clientX, e.clientY);
          sonner('已更新本地设置');
        }
      }
      else if (act === 'change-admin-password') {
        const cur = ($('s-cur-pwd')?.value || '').trim();
        const next = ($('s-new-pwd')?.value || '').trim();
        if (!cur) { sonner('请输入当前访问密钥', 'error'); return; }
        if (next.length < 6) { sonner('新访问密钥长度不能少于 6 位', 'error'); return; }
        if (!window.WB_BRIDGE?.isLive) { sonner('未连接实时核心', 'error'); return; }
        actEl.disabled = true;
        window.WB_BRIDGE.changePassword(cur, next).then(() => {
          if ($('s-cur-pwd')) $('s-cur-pwd').value = '';
          if ($('s-new-pwd')) $('s-new-pwd').value = '';
          loginInitialized = true;
          sonner('访问密钥已更新，请重新登录');
          return window.WB_BRIDGE.logout().catch(() => {}).then(() => openLogin());
        }).catch(err => {
          sonner(err.message || '密钥更新失败', 'error');
        }).finally(() => {
          actEl.disabled = false;
        });
      }
      else if (act === 'rotate-pair') {
        if (!window.WB_BRIDGE?.isLive) { sonner('未连接实时核心', 'error'); return; }
        window.WB_BRIDGE.createPairingCode().then(res => {
          state.settings.pairCode = res.pair_code || state.settings.pairCode;
          burstSparks(e.clientX, e.clientY);
          const boxes = document.querySelectorAll('#otp-row .otp-box');
          if (boxes.length === 6) {
            boxes.forEach((b, k) => {
              setTimeout(() => { b.classList.add('flipping'); b.textContent = state.settings.pairCode[k]; setTimeout(() => b.classList.remove('flipping'), 400); }, k * 55);
            });
          } else renderSettings();
          sonner('60s WBS2 配对码已生成');
        }).catch(err => sonner(err.message, 'error'));
      }
      else if (act === 'edit-mobile-endpoint') {
        state.settings.endpointEditing = true;
        renderSettings();
        setTimeout(() => $('mobile-public-endpoint')?.focus(), 40);
      }
      else if (act === 'cancel-mobile-endpoint') {
        state.settings.endpointEditing = false;
        renderSettings();
      }
      else if (act === 'restore-mobile-endpoint') {
        const target = state.settings.autoEndpointUrl;
        if (!window.WB_BRIDGE?.isLive) { sonner('未连接实时核心', 'error'); return; }
        actEl.disabled = true;
        window.WB_BRIDGE.updatePairing(target).then(res => {
          state.settings.endpoint = res?.endpoint || target;
          state.settings.autoEndpointUrl = res?.auto_endpoint || state.settings.autoEndpointUrl;
          state.settings.endpointEditing = false;
          burstSparks(e.clientX, e.clientY);
          renderSettings();
          sonner('已恢复自动检测接入地址');
        }).catch(err => {
          sonner(err.message || '恢复接入地址失败', 'error');
        }).finally(() => { actEl.disabled = false; });
      }
      else if (act === 'save-mobile-endpoint') {
        const val = ($('mobile-public-endpoint')?.value || '').trim().replace(/\/+$/, '');
        if (!val || (!val.startsWith('https://') && !val.startsWith('http://'))) {
          sonner('请输入以 https:// 或 http:// 开头的有效地址', 'error');
          return;
        }
        if (!window.WB_BRIDGE?.isLive) { sonner('未连接实时核心', 'error'); return; }
        actEl.disabled = true;
        window.WB_BRIDGE.updatePairing(val).then(res => {
          state.settings.endpoint = res?.endpoint || val;
          state.settings.autoEndpointUrl = res?.auto_endpoint || state.settings.autoEndpointUrl;
          state.settings.endpointEditing = false;
          burstSparks(e.clientX, e.clientY);
          renderSettings();
          sonner('安卓端接入地址已保存');
        }).catch(err => {
          sonner(err.message || '保存接入地址失败', 'error');
        }).finally(() => { actEl.disabled = false; });
      }
      else if (act === 'begin-mobile-tls-rotate') {
        state.settings.tlsConfirm = true;
        renderSettings();
      }
      else if (act === 'cancel-mobile-tls-rotate') {
        state.settings.tlsConfirm = false;
        renderSettings();
      }
      else if (act === 'confirm-mobile-tls-rotate') {
        if (actEl.dataset.busy === '1') return;
        actEl.dataset.busy = '1';
        actEl.disabled = true;
        state.settings.tlsConfirm = false;
        if (!window.WB_BRIDGE?.isLive) { sonner('未连接实时核心', 'error'); return; }
        window.WB_BRIDGE.rotateSpki().then(res => {
          state.settings.spki = res.spki || state.settings.spki;
          state.settings.pairCode = '------';
          burstSparks(e.clientX, e.clientY);
          renderSettings();
          const box = $('mobile-spki-box');
          if (box) { box.classList.add('rotating'); setTimeout(() => box.classList.remove('rotating'), 700); }
          sonner('TLS 1.3 证书已热轮换，新 SPKI 指纹已生效');
        }).catch(err => sonner(err.message, 'error'))
          .finally(() => { if (actEl.isConnected) { delete actEl.dataset.busy; actEl.disabled = false; } });
      }
      else if (act === 'rescan-plugins' && window.WB_BRIDGE?.isLive) {
        window.WB_BRIDGE.rescanPlugins().then(res => { applyPluginsSnapshot(res); sonner(`已扫描：${(res?.plugins || []).length} 个插件`); }).catch(err => sonner(err.message || '扫描失败', 'error'));
      }
      else if (act === 'copy-sha') { burstSparks(e.clientX, e.clientY); navigator.clipboard?.writeText(actEl.dataset.sha || '').then(() => sonner('已复制 SHA-256 校验值')).catch(() => sonner('已复制校验值')); }
      else if (act === 'copy-plugin-manifest') { burstSparks(e.clientX, e.clientY); navigator.clipboard?.writeText(PLUGIN_MANIFEST_TEMPLATE).then(() => sonner('已复制 plugin.json v1 模板')).catch(() => sonner('已复制模板')); }
      else if (act === 'open-plugin-import') { state.pluginUploadFile = null; state.pluginUploadMeta = null; state.pluginUploadBusy = false; openPluginImportDrawer(false); }
      else if (act === 'pick-plugin-file') { $('plugin-file-input')?.click(); }
      else if (act === 'clear-plugin-file') { state.pluginUploadFile = null; state.pluginUploadMeta = null; state.pluginUploadBusy = false; openPluginImportDrawer(true); }
      else if (act === 'submit-plugin-file') {
        const m = state.pluginUploadMeta;
        if (!state.pluginUploadFile || !m || m.status === 'error') { sonner('请先选择通过本地预检的插件包', 'error'); return; }
        const kindLabel = m.kind === 'json'
          ? '本地清单预检通过；当前版本暂不支持网页直传安装，请将完整插件目录放至服务器 data/plugins/ 后点击「扫描」信任启用'
          : '本地压缩包预检通过；当前版本暂不支持网页直传安装，请解压至服务器 data/plugins/ 后点击「扫描」信任启用';
        sonner(kindLabel, 'ok');
      }
      else if (act === 'copy-str') { burstSparks(e.clientX, e.clientY); navigator.clipboard?.writeText(actEl.dataset.str || '').then(() => sonner('已复制到剪贴板')).catch(() => sonner('已复制')); }
      else if (act === 'copy-json') {
        const lid = actEl.dataset.logIdCopy;
        const lg = (lid ? LOGS.find(x => x.id === lid) : null) || LOGS[+actEl.dataset.logIdxCopy];
        const payload = lg ? buildLogPayload(lg) : '';
        burstSparks(e.clientX, e.clientY);
        navigator.clipboard?.writeText(payload).then(() => sonner('已复制脱敏 JSON')).catch(() => sonner('已复制 JSON'));
      }
    }
  });

  function normalizeImportItemsFromParsed(parsed, seedBase) {
    const list = Array.isArray(parsed) ? parsed : (Array.isArray(parsed?.accounts) ? parsed.accounts : [parsed]);
    return list.filter(raw => raw && typeof raw === 'object').map((raw, k) => {
      const uid = raw.uid || raw.account?.uid || raw.user_id || raw.userId || raw.id || `imp_${seedBase}_${k}`;
      const name = raw.name || raw.account?.name || raw.account?.nickname || '';
      const phone = raw.phone || raw.account?.phone || undefined;
      const mobile = raw.mobile || raw.account?.mobile || undefined;
      const email = raw.email || raw.account?.email || undefined;
      const username = raw.username || raw.account?.username || undefined;
      const nickname = raw.nickname || raw.account?.nickname || undefined;
      const realm = raw.realm || raw.auth?.realm || 'cn_personal';
      const domain = raw.domain || raw.auth?.domain || undefined;
      const enterprise_id = raw.enterprise_id || raw.enterpriseId || raw.account?.enterpriseId || undefined;
      const restore_deleted = typeof raw.restore_deleted === 'boolean' ? raw.restore_deleted : undefined;
      const access_token = raw.access_token || raw.accessToken || raw.auth?.accessToken || raw.auth?.access_token || '';
      const refresh_token = raw.refresh_token || raw.refreshToken || raw.auth?.refreshToken || raw.auth?.refresh_token || undefined;
      return { uid, name: name || undefined, phone, mobile, email, username, nickname, realm, domain, enterprise_id, restore_deleted, access_token, refresh_token, credits: raw.credits ?? undefined };
    });
  }

  let _crc32Table = null;
  function crc32IeeeBytes(bytes) {
    if (!_crc32Table) {
      _crc32Table = new Uint32Array(256);
      for (let i = 0; i < 256; i++) {
        let c = i;
        for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
        _crc32Table[i] = c >>> 0;
      }
    }
    let crc = 0xffffffff;
    for (let i = 0; i < bytes.length; i++) crc = _crc32Table[(crc ^ bytes[i]) & 0xff] ^ (crc >>> 8);
    return (crc ^ 0xffffffff) >>> 0;
  }

  async function extractJsonEntriesFromZip(buffer) {
    const bytes = new Uint8Array(buffer);
    const dv = new DataView(buffer);
    const minEocd = 22;
    if (bytes.length < minEocd) throw new Error('ZIP 文件损坏或过小');
    const searchStart = Math.max(0, bytes.length - 22 - 65535);
    let eocdPos = -1;
    for (let i = bytes.length - minEocd; i >= searchStart; i--) {
      if (dv.getUint32(i, true) === 0x06054b50) { eocdPos = i; break; }
    }
    if (eocdPos < 0) throw new Error('未找到有效的 ZIP 中央目录');
    const totalEntries = dv.getUint16(eocdPos + 10, true);
    const cdSize = dv.getUint32(eocdPos + 12, true);
    const cdOffset = dv.getUint32(eocdPos + 16, true);
    if (totalEntries === 0xffff || cdOffset === 0xffffffff || cdSize === 0xffffffff) throw new Error('暂不支持 ZIP64 格式');
    if (cdOffset + cdSize > bytes.length) throw new Error('ZIP 中央目录边界异常');

    const utf8Strict = new TextDecoder('utf-8', { fatal: true });
    const entries = [];
    let pos = cdOffset;
    const MAX_JSON_FILES = 500;
    const MAX_ENTRY_BYTES = 8 * 1024 * 1024;
    for (let idx = 0; idx < totalEntries; idx++) {
      if (pos + 46 > bytes.length || dv.getUint32(pos, true) !== 0x02014b50) {
        throw new Error('ZIP 目录项结构损坏');
      }
      const flags = dv.getUint16(pos + 8, true);
      const method = dv.getUint16(pos + 10, true);
      const expectedCrc = dv.getUint32(pos + 16, true);
      const compSize = dv.getUint32(pos + 20, true);
      const uncompSize = dv.getUint32(pos + 24, true);
      const nameLen = dv.getUint16(pos + 28, true);
      const extraLen = dv.getUint16(pos + 30, true);
      const commentLen = dv.getUint16(pos + 32, true);
      const localOffset = dv.getUint32(pos + 42, true);
      const nameBytes = bytes.subarray(pos + 46, pos + 46 + nameLen);
      let entryName;
      try {
        entryName = utf8Strict.decode(nameBytes);
      } catch {
        throw new Error('ZIP 条目文件名不是合法 UTF-8 编码');
      }
      pos += 46 + nameLen + extraLen + commentLen;

      if (!entryName || entryName.endsWith('/') || entryName.startsWith('__MACOSX/') || entryName.includes('/__MACOSX/')) continue;
      if (!/\.json$/i.test(entryName)) continue;
      if (entries.length >= MAX_JSON_FILES) throw new Error(`ZIP 内 JSON 文件数量超过上限（${MAX_JSON_FILES}）`);
      if ((flags & 0x01) !== 0) throw new Error(`ZIP 文件「${entryName}」已加密，暂不支持直接导入`);
      if ((flags & 0x08) !== 0) throw new Error(`ZIP 条目「${entryName}」使用暂不支持的流式 Data Descriptor 格式`);
      if (compSize === 0xffffffff || uncompSize === 0xffffffff) throw new Error(`ZIP 条目「${entryName}」为 ZIP64 格式，暂不支持`);
      if (uncompSize > MAX_ENTRY_BYTES) throw new Error(`ZIP 内文件「${entryName}」超过 8MB 上限`);
      if (localOffset + 30 > bytes.length || dv.getUint32(localOffset, true) !== 0x04034b50) {
        throw new Error(`ZIP 条目「${entryName}」本地头损坏`);
      }
      const localNameLen = dv.getUint16(localOffset + 26, true);
      const localExtraLen = dv.getUint16(localOffset + 28, true);
      const dataStart = localOffset + 30 + localNameLen + localExtraLen;
      const dataEnd = dataStart + compSize;
      if (dataEnd > bytes.length) throw new Error(`ZIP 条目「${entryName}」数据被截断`);
      const compBytes = bytes.subarray(dataStart, dataEnd);
      let rawBytes;
      if (method === 0) {
        if (compSize !== uncompSize) throw new Error(`ZIP 条目「${entryName}」STORE 长度不一致`);
        rawBytes = compBytes;
      } else if (method === 8) {
        if (typeof DecompressionStream !== 'function') {
          throw new Error('当前浏览器不支持 DEFLATE 解压，请升级浏览器或改用无压缩 ZIP / 直接导入 JSON');
        }
        const stream = new Blob([compBytes]).stream().pipeThrough(new DecompressionStream('deflate-raw'));
        const reader = stream.getReader();
        const chunks = [];
        let total = 0;
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
          total += value.byteLength;
          if (total > MAX_ENTRY_BYTES) {
            try { await reader.cancel(); } catch {}
            throw new Error(`解压后文件「${entryName}」超过 8MB 上限`);
          }
          chunks.push(value);
        }
        rawBytes = new Uint8Array(total);
        let offset = 0;
        for (const ch of chunks) { rawBytes.set(ch, offset); offset += ch.byteLength; }
      } else {
        throw new Error(`ZIP 条目「${entryName}」压缩算法不支持（method=${method}）`);
      }
      if (crc32IeeeBytes(rawBytes) !== expectedCrc) {
        throw new Error(`ZIP 条目「${entryName}」CRC-32 校验失败，文件可能已损坏`);
      }
      let text;
      try {
        text = utf8Strict.decode(rawBytes);
      } catch {
        throw new Error(`ZIP 条目「${entryName}」不是合法 UTF-8 JSON 文件`);
      }
      entries.push({ name: entryName, text });
    }
    // 确保导出的 *-initial.json 先于 *-current.json 导入，后者自然覆盖前者
    const rank = n => /-initial\.json$/i.test(n) ? 0 : /-current\.json$/i.test(n) ? 2 : 1;
    entries.sort((a, b) => rank(a.name) - rank(b.name) || a.name.localeCompare(b.name));
    return entries;
  }

  async function readImportItemsFromFiles(files) {
    const allItems = [];
    const nowSeed = Date.now();
    const utf8Strict = new TextDecoder('utf-8', { fatal: true });
    let seq = 0;
    for (const file of files) {
      const buf = await file.arrayBuffer();
      const head = new Uint8Array(buf, 0, Math.min(4, buf.byteLength));
      const isZip = /\.zip$/i.test(file.name)
        || (head.length >= 4 && head[0] === 0x50 && head[1] === 0x4b && head[2] === 0x03 && head[3] === 0x04);
      if (isZip) {
        const entries = await extractJsonEntriesFromZip(buf);
        if (!entries.length) throw new Error(`压缩包「${file.name}」内未找到 .json 账号文件`);
        for (const ent of entries) {
          let parsed;
          try { parsed = JSON.parse(ent.text.replace(/^\uFEFF/, '')); } catch { continue; }
          const items = normalizeImportItemsFromParsed(parsed, `${nowSeed}_${seq++}`);
          if (items.length) allItems.push(...items);
        }
      } else {
        let txt;
        try { txt = utf8Strict.decode(new Uint8Array(buf)).replace(/^\uFEFF/, ''); }
        catch { throw new Error(`文件「${file.name}」不是合法 UTF-8 编码`); }
        const parsed = JSON.parse(txt);
        allItems.push(...normalizeImportItemsFromParsed(parsed, `${nowSeed}_${seq++}`));
      }
    }
    return allItems;
  }

  document.addEventListener('change', e => {
    if (e.target.id === 'acc-file-input' && e.target.files?.length) {
      const files = [...e.target.files];
      state.uploadedFiles = files;
      state.uploadedFileObj = files[0];
      state.uploadedFileName = files.length === 1 ? files[0].name : `${files[0].name} 等 ${files.length} 个文件`;
      openAccountAddDrawer(true);
      sonner(`已选择文件：${state.uploadedFileName}`);
      return;
    }
    if (e.target.id === 'plugin-file-input' && e.target.files?.length) {
      handlePickedPluginFile(e.target.files[0]);
      e.target.value = '';
      return;
    }
    if (e.target.matches('select[data-highlight-zero]')) {
      const tile = e.target.closest('.plugin-field-tile');
      if (!tile) return;
      const isUnlim = e.target.value === '0';
      tile.classList.toggle('is-unlimited', isUnlim);
      const top = tile.querySelector('.plugin-field-tile-top');
      if (top) {
        const old = top.querySelector('.pill');
        if (isUnlim && !old) top.insertAdjacentHTML('beforeend', '<span class="pill s5 mono">∞</span>');
        if (!isUnlim && old) old.remove();
      }
    }
  });
  document.addEventListener('submit', e => {
    const pf = e.target.closest('form[data-plugin-form]');
    if (!pf || !window.WB_BRIDGE?.isLive) return;
    e.preventDefault();
    const pid = pf.dataset.pluginForm;
    const payload = { action: pf.dataset.formAction || 'save_config' };
    pf.querySelectorAll('input[type="checkbox"][name]').forEach(cb => { payload[cb.name] = cb.checked; });
    new FormData(pf).forEach((v, k) => {
      const el = pf.elements.namedItem(k);
      if (el && el.type === 'checkbox') return;
      if (el && el.dataset?.boolField === '1') {
        payload[k] = String(v) === 'true' || String(v) === '1';
      } else {
        payload[k] = el && el.type === 'number' ? Number(v) : String(v ?? '');
      }
    });
    const btn = pf.querySelector('button[type="submit"]');
    if (btn) btn.disabled = true;
    window.WB_BRIDGE.invokePluginAction(pid, payload)
      .then(res => {
        sonner(res?.message || '已保存', 'ok');
        if (res?.refresh) renderPluginControlPage(pid);
      })
      .catch(err => sonner(err.message || '保存失败', 'error'))
      .finally(() => { if (btn && btn.isConnected) btn.disabled = false; });
  });
  document.addEventListener('dragover', e => {
    const dz = e.target.closest('#acc-dropzone, #plugin-dropzone');
    if (dz) { e.preventDefault(); dz.classList.add('dragover'); }
  });
  document.addEventListener('dragleave', e => {
    const dz = e.target.closest('#acc-dropzone, #plugin-dropzone');
    if (dz) dz.classList.remove('dragover');
  });
  document.addEventListener('drop', e => {
    const dz = e.target.closest('#acc-dropzone, #plugin-dropzone');
    if (!dz) return;
    e.preventDefault(); dz.classList.remove('dragover');
    const files = e.dataTransfer?.files?.length ? [...e.dataTransfer.files] : [];
    if (!files.length) return;
    if (dz.id === 'plugin-dropzone') {
      handlePickedPluginFile(files[0]);
      return;
    }
    state.uploadedFiles = files;
    state.uploadedFileObj = files[0];
    state.uploadedFileName = files.length === 1 ? files[0].name : `${files[0].name} 等 ${files.length} 个文件`;
    openAccountAddDrawer(true);
    sonner(`已拖入文件：${state.uploadedFileName}`);
  });

  function syncLimitTile(id, rawVal) {
    const tile = document.querySelector(`[data-limit-tile="${id}"]`);
    const disp = $(id + '-disp');
    const rng = $(id + '-rng');
    if (!tile || !disp) return;
    if (String(rawVal ?? '').trim() === '') return;
    const noInf = tile.dataset.noInf === '1';
    const num = Number(rawVal);
    const rawMin = Number(tile.dataset.min);
    const minVal = (tile.dataset.min !== undefined && tile.dataset.min !== '' && Number.isFinite(rawMin)) ? rawMin : 1;
    const maxVal = Number(tile.dataset.max || 100);
    const inpMax = Number(tile.dataset.inputMax || maxVal);
    const infVal = Number(tile.dataset.infVal || maxVal);
    if (noInf) {
      const clamped = isNaN(num) ? minVal : Math.min(inpMax, Math.max(minVal, num));
      if (rng) {
        const cVal = Math.min(maxVal, Math.max(minVal, clamped));
        const pct = (((cVal - minVal) / Math.max(0.001, maxVal - minVal)) * 100).toFixed(1);
        rng.value = String(cVal);
        rng.style.setProperty('--pct', pct + '%');
      }
      disp.innerHTML = `${clamped} <small>${tile.dataset.unit}</small>`;
      if (id === 's-busy-wait') syncBusyConflictUi();
      return;
    }
    const isInf = !isNaN(num) && num <= 0;
    if (rng) {
      const cVal = isInf ? infVal : (isNaN(num) ? minVal : Math.min(maxVal, Math.max(minVal, num)));
      const pct = (((cVal - minVal) / Math.max(0.001, infVal - minVal)) * 100).toFixed(1);
      rng.value = String(cVal);
      rng.style.setProperty('--pct', pct + '%');
    }
    const wasInf = tile.classList.contains('unlimited');
    tile.classList.toggle('unlimited', isInf);
    if (isInf) {
      if (!wasInf) {
        disp.innerHTML = INF_SVG;
        tile.classList.remove('inf-impact'); void tile.offsetWidth; tile.classList.add('inf-impact');
        setTimeout(() => tile.classList.remove('inf-impact'), 560);
        const r = disp.getBoundingClientRect();
        burstSparks(r.left + r.width / 2, r.top + r.height / 2);
        sonarPing(r.left + r.width / 2, r.top + r.height / 2);
      }
    } else {
      const clamped = isNaN(num) ? rawVal : Math.min(inpMax, Math.max(minVal, num));
      disp.innerHTML = `${clamped} <small>${tile.dataset.unit}</small>`;
    }
  }

  document.addEventListener('input', e => {
    const tfb = e.target.closest('[data-think-fb-range]');
    if (tfb) {
      syncThinkFallbackUi(tfb.value, true);
      syncSettingsDirtyUi();
      return;
    }
    const rng = e.target.closest('[data-limit-range]');
    if (rng) {
      const id = rng.dataset.limitRange, inp = $(id);
      const tile = document.querySelector(`[data-limit-tile="${id}"]`);
      const noInf = tile?.dataset.noInf === '1';
      const infVal = Number(tile?.dataset.infVal || rng.max);
      const nextVal = (!noInf && Number(rng.value) >= infVal) ? '0' : rng.value;
      if (inp) inp.value = nextVal;
      syncLimitTile(id, nextVal);
      syncSettingsDirtyUi();
      return;
    }
    const lin = e.target.closest('[data-limit-input]');
    if (lin) {
      const id = lin.dataset.limitInput;
      syncLimitTile(id, lin.value);
      syncSettingsDirtyUi();
    }
  });

  // Hold-to-Confirm tactile progress with cross-tab state persistence
  let holdTimer = null;
  let holdActiveBtn = null;
  let holdStartedAt = 0;
  let holdSeq = 0;
  const holdStates = new Map();

  function ensureHoldCheckIcon(btn) {
    const ring = btn?.querySelector('.hold-ring');
    if (ring && !ring.querySelector('.hold-check')) {
      const chk = document.createElementNS('http://www.w3.org/2000/svg', 'path');
      chk.setAttribute('d', 'M5.5 9.2 L7.9 11.6 L12.6 6.8');
      chk.setAttribute('class', 'hold-check');
      ring.appendChild(chk);
    }
  }

  function restoreHoldBtn(btn) {
    if (!btn) return;
    btn.classList.remove('holding', 'is-busy', 'done', 'hold-cancel');
    const lbl = btn.querySelector('span');
    if (lbl && btn.dataset.origLabel) lbl.textContent = btn.dataset.origLabel;
  }

  function syncHoldBtnUi(act) {
    const btns = document.querySelectorAll(`[data-hold-action="${CSS.escape(act)}"]`);
    if (!btns.length) return;
    const st = holdStates.get(act);
    btns.forEach(btn => {
      const lbl = btn.querySelector('span');
      if (lbl && !btn.dataset.origLabel) btn.dataset.origLabel = lbl.textContent;
      if (!st) {
        if (!btn.classList.contains('holding')) restoreHoldBtn(btn);
        return;
      }
      if (st.phase === 'busy') {
        btn.classList.remove('holding', 'done', 'hold-cancel');
        btn.classList.add('is-busy');
        if (lbl) lbl.textContent = st.label || '处理中…';
      } else if (st.phase === 'done') {
        ensureHoldCheckIcon(btn);
        btn.classList.remove('holding', 'is-busy', 'hold-cancel');
        btn.classList.add('done');
        if (lbl) lbl.textContent = st.label || '已完成';
      }
    });
  }

  function markHoldDone(act, viewId, seq) {
    if (seq != null && holdStates.get(act)?.seq !== seq) return;
    const curSeq = seq ?? ++holdSeq;
    holdStates.set(act, { phase: 'done', label: '已完成', seq: curSeq });
    syncHoldBtnUi(act);
    setTimeout(() => {
      if (holdStates.get(act)?.seq === curSeq) {
        holdStates.delete(act);
        document.querySelectorAll(`[data-hold-action="${CSS.escape(act)}"]`).forEach(restoreHoldBtn);
      }
    }, 1500);
    if (viewId && $(viewId) && act !== 'pull-models' && act !== 'reset-basic') {
      triggerComponentRefreshFx($(viewId));
    }
  }

  document.addEventListener('change', e => {
    const cb = e.target.closest('[data-export-uid]');
    if (!cb) return;
    const uid = cb.dataset.exportUid;
    const total = state.accounts.filter(a => a.s === 1 && a.uid).length;
    const cur = new Set(Array.isArray(state.exportSelectedUids) ? state.exportSelectedUids : []);
    if (cb.checked) cur.add(uid); else cur.delete(uid);
    state.exportSelectedUids = [...cur];
    const chip = $('export-iso-count'); if (chip) chip.textContent = `已选 ${cur.size}/${total}`;
    const btn = $('export-iso-zip-btn'); if (btn) btn.disabled = cur.size === 0;
  });

  let suppressTaskCardClickUntil = 0;
  let holdPointerId = null;
  document.addEventListener('pointerdown', e => {
    const hb = e.target.closest('[data-hold-action]');
    if (!hb || hb.classList.contains('done') || hb.classList.contains('is-busy') || hb.disabled) return;
    if (hb.dataset.holdAction.startsWith('run-task:')) {
      e.stopPropagation();
      suppressTaskCardClickUntil = performance.now() + 900;
    }
    const actCheck = hb.dataset.holdAction;
    if (holdStates.get(actCheck)?.phase === 'busy') return;
    const lbl = hb.querySelector('span');
    if (lbl && !hb.dataset.origLabel) hb.dataset.origLabel = lbl.textContent;
    if (lbl) lbl.textContent = '保持按住…';
    hb.classList.remove('hold-cancel');
    hb.classList.add('holding');
    holdActiveBtn = hb;
    holdPointerId = e.pointerId ?? null;
    holdStartedAt = performance.now();
    clearTimeout(holdTimer);
    holdTimer = setTimeout(() => {
      if (!hb.isConnected || hb.disabled) {
        holdActiveBtn = null;
        holdPointerId = null;
        hb.classList.remove('holding');
        return;
      }
      holdActiveBtn = null;
      holdPointerId = null;
      const act = hb.dataset.holdAction;
      if (act.startsWith('run-task:')) suppressTaskCardClickUntil = performance.now() + 900;
      const busyLabel = act === 'scan-nodes' ? '扫描中…' : (act === 'run-all-tasks' || act.startsWith('run-task:')) ? '执行中…' : act === 'pull-models' ? '同步中…' : '处理中…';
      const seq = ++holdSeq;
      holdStates.set(act, { phase: 'busy', label: busyLabel, seq });
      syncHoldBtnUi(act);
      const rect = hb.getBoundingClientRect();
      burstSparks(rect.left + rect.width / 2, rect.top + rect.height / 2);
      const failHold = (errMsg) => {
        if (holdStates.get(act)?.seq === seq) holdStates.delete(act);
        document.querySelectorAll(`[data-hold-action="${CSS.escape(act)}"]`).forEach(restoreHoldBtn);
        sonner(errMsg, 'error');
      };
      if (act.startsWith('run-task:')) {
        const idx = +act.split(':')[1], t = TASKS[idx];
        if (!t?.in_off_window) { failHold(`「${t?.name || '任务'}」当前不在官方执行窗内，禁止执行`); return; }
        if (!window.WB_BRIDGE?.isLive) { failHold('未连接实时核心'); return; }
        window.WB_BRIDGE.runTask(t.key).then(res => {
          const fc = Number(res.failed_count || 0), dc = Number(res.done_count || 0), sc = Number(res.skipped_count || 0);
          const firstErr = Array.isArray(res.errors) && res.errors[0] ? ` · ${res.errors[0]}` : '';
          const skipTxt = sc > 0 ? ` / 跳 ${sc}` : '';
          sonner(`「${t.name}」执行完成 · 成 ${dc}${skipTxt} / 败 ${fc}${firstErr}`, fc > 0 ? 'error' : 'ok');
          hydrateFromRust({ rerender: false }).then(() => {
            if (state.page === 'tasks') updateTasksLiveInPlace();
            if ($('drawer').open) openTaskDrawer(idx, -1, null, true);
            markHoldDone(act, 'view-tasks', seq);
          });
        }).catch(err => failHold(err.message || '执行任务被拒绝'));
      } else if (act === 'run-all-tasks') {
        if (!window.WB_BRIDGE?.isLive) { failHold('未连接实时核心'); return; }
        window.WB_BRIDGE.runAllTasks().then(res => {
          hydrateFromRust({ rerender: false }).then(() => {
            if (state.page === 'tasks') updateTasksLiveInPlace();
            markHoldDone(act, 'view-tasks', seq);
          });
          const fc = Number(res.failed_count || 0), dc = Number(res.done_count || 0), sc = Number(res.skipped_count || 0);
          const firstErr = Array.isArray(res.errors) && res.errors[0] ? ` · ${res.errors[0]}` : '';
          const skipTxt = sc > 0 ? ` / 跳 ${sc}` : '';
          sonner(`全量维护完成 · 成 ${dc}${skipTxt} / 败 ${fc}${firstErr}`, fc > 0 ? 'error' : 'ok');
        }).catch(err => failHold(err.message || '全量巡检触发失败'));
      } else if (act === 'scan-nodes') {
        if (!window.WB_BRIDGE?.isLive) { failHold('未连接实时核心'); return; }
        window.WB_BRIDGE.testAllNodes({ refreshSubs: true }).then(res => {
          hydrateFromRust({ rerender: false }).then(() => {
            if (state.page === 'exit') renderExit(true, true);
            markHoldDone(act, 'view-exit', seq);
          });
          const extra = res.skipped_readonly ? ` · 保留脱敏快照 ${res.skipped_readonly}` : '';
          const subTxt = res.subs_refreshed ? `刷新 ${res.subs_refreshed} 个订阅 · ` : '';
          const subFailTxt = res.subs_failed ? `（${res.subs_failed} 个订阅拉取失败）` : '';
          sonner(`${subTxt}探测完成 · 正常 ${res.ok ?? 0} / 超时 ${res.timeout ?? 0}${extra}${subFailTxt}`);
        }).catch(err => failHold(err.message || '节点延迟扫描失败'));
      } else if (act === 'pull-models') {
        if (!window.WB_BRIDGE?.isLive) { failHold('未连接实时核心'); return; }
        window.WB_BRIDGE.refreshModels().then(res => {
          hydrateFromRust({ rerender: false }).then(() => {
            if (state.page === 'box' && computeModelSig() !== lastModelSig) renderModels(true, true);
            markHoldDone(act, 'view-box', seq);
          });
          const extraGrace = res.missing_grace ? ` · 宽限保留 ${res.missing_grace}` : '';
          const extraPruned = res.pruned_expired ? ` · 满24h清理 ${res.pruned_expired}` : '';
          sonner(`模型目录已同步 · ${MODELS.length} 个模型${res.fetched_live ? ` (拉取 ${res.fetched_live})` : ''}${extraGrace}${extraPruned}`);
        }).catch(err => failHold(err.message || '模型目录刷新受限'));
      } else if (act === 'reset-basic') {
        const defaults = {
          threshold: 100, refreshHours: 12, dailyTasks: true, autoAssignNode: false,
          maxBodyMb: 32, maxConcurrent: 16, minDiskFreeGb: 1, queueTimeoutSec: 30, stickySessionHours: 12,
          concurrencyStrategy: 'spread',
          autoFailoverRetries: 2, queueBusyWaitSec: 20, queueBusyMode: 'wait_then_switch', egressJitterMinMs: 250, egressJitterExtraMaxMs: 150, midStreamDemoteThreshold: 2, midStreamDemoteMins: 30, consecutiveFailThreshold: 5, invalidThinkingFallback: 'max', logRetentionDays: 1, lockSearchInputs: false,
          soft_cooldown: true, autoRepairContext: true, starvedRescue: true, logging_enabled: true
        };
        const commitLocal = () => {
          Object.assign(state.settings, defaults);
          state.lockSearchInputs = false;
          state.maintMeta.paused = !defaults.dailyTasks;
          state.logMeta.retentionDays = defaults.logRetentionDays;
          state.logMeta.minDiskFreeGb = defaults.minDiskFreeGb;
          captureSettingsBaseline();
          renderSettings();
          if (window.WB_BRIDGE?.isLive) hydrateFromRust({ rerender: false });
          markHoldDone(act, 'view-settings', seq);
          sonner('设置已恢复默认并持久化');
        };
        if (window.WB_BRIDGE?.isLive) {
          window.WB_BRIDGE.saveSettings(defaults)
            .then(() => Promise.resolve(persistPreferences()))
            .then(commitLocal)
            .catch(err => failHold(err.message || '恢复默认落盘失败'));
        } else {
          commitLocal();
        }
      }
    }, 400);
  });

  const cancelHold = ev => {
    if (ev && typeof ev.pointerId === 'number' && holdPointerId !== null && ev.pointerId !== holdPointerId) return;
    holdPointerId = null;
    clearTimeout(holdTimer);
    if (holdActiveBtn && holdActiveBtn.dataset.holdAction?.startsWith('run-task:')) {
      suppressTaskCardClickUntil = performance.now() + 700;
    }
    if (holdActiveBtn && holdActiveBtn.classList.contains('holding')) {
      const btn = holdActiveBtn;
      const elapsed = performance.now() - holdStartedAt;
      holdActiveBtn = null;
      btn.classList.remove('holding');
      const lbl = btn.querySelector('span');
      if (elapsed > 60) {
        btn.classList.add('hold-cancel');
        if (lbl) lbl.textContent = '长按满 0.4s';
        setTimeout(() => {
          btn.classList.remove('hold-cancel');
          if (lbl && btn.dataset.origLabel && !btn.classList.contains('holding') && !btn.classList.contains('done')) {
            lbl.textContent = btn.dataset.origLabel;
          }
        }, 680);
      } else if (lbl && btn.dataset.origLabel) {
        lbl.textContent = btn.dataset.origLabel;
      }
    }
    document.querySelectorAll('.hold-btn.holding').forEach(b => b.classList.remove('holding'));
  };
  document.addEventListener('pointerup', cancelHold);
  document.addEventListener('pointercancel', cancelHold);
  window.addEventListener('blur', () => cancelHold());
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      cancelHold();
      stopRoutingEngine(true);
    } else if (state.page === 'overview' && state.ovTab === 'core') {
      startRoutingEngine();
    }
  });

  document.addEventListener('keydown', e => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
      if (!document.body.classList.contains('console-locked')) { e.preventDefault(); openCmdk(); }
    } else if (e.key === 'Escape') {
      if ($('drawer')?.open && !($('cmdk')?.open)) {
        e.preventDefault();
        popDrawer();
      } else {
        document.body.classList.remove('menu-open');
      }
    }
  });
  $('cmdk-input').oninput = e => renderCmdList(e.target.value);
  $('cmdk').addEventListener('click', e => { if (e.target === $('cmdk')) $('cmdk').close(); });

  $('fold-menu').innerHTML = icon('side', 17);
  $('open-menu').innerHTML = icon('menu', 17);
  $('cmdk-find-ico').innerHTML = icon('find', 16);
  $('toggle-pwd').innerHTML = icon('eye', 16);

  let foldSettleTimer = null;
  let foldRafId = null;
  $('fold-menu').onclick = () => {
    document.body.classList.add('is-folding');
    document.body.classList.toggle('fold');
    persistPreferences();
    if (foldRafId) { cancelAnimationFrame(foldRafId); foldRafId = null; }
    const startTs = performance.now();
    const track = () => {
      const menu = $('menu'), slider = $('nav-slider');
      const active = menu?.querySelector('.navitem.active');
      if (menu && slider && active) {
        const top = active.getBoundingClientRect().top - menu.getBoundingClientRect().top + menu.scrollTop;
        slider.style.height = active.offsetHeight + 'px';
        slider.style.transform = `translateY(${top.toFixed(1)}px)`;
        slider.style.opacity = '1';
      }
      if (performance.now() - startTs < 320) {
        foldRafId = requestAnimationFrame(track);
      } else {
        foldRafId = null;
      }
    };
    foldRafId = requestAnimationFrame(track);
    clearTimeout(foldSettleTimer);
    foldSettleTimer = setTimeout(() => {
      if (foldRafId) { cancelAnimationFrame(foldRafId); foldRafId = null; }
      syncNavSlider(false);
      document.body.classList.remove('is-folding');
      if (state.page === 'overview') syncSvgViewBox();
      positionSegments();
      positionSubnav();
    }, 330);
  };
  $('open-menu').onclick = () => document.body.classList.toggle('menu-open');
  $('veil').onclick = () => document.body.classList.remove('menu-open');

  let loginAnimToken = 0;
  let loginInitialized = true;
  let loginLockTimer = null;
  const clearLoginLockTimer = () => {
    if (loginLockTimer) {
      clearInterval(loginLockTimer);
      loginLockTimer = null;
    }
  };
  const fmtMmSs = sec => {
    const s = Math.max(0, Math.ceil(sec));
    const m = Math.floor(s / 60);
    const r = s % 60;
    return `${String(m).padStart(2, '0')}:${String(r).padStart(2, '0')}`;
  };
  const applyLoginModeUi = () => {
    const h = $('login-heading');
    const p = $('login-pwd');
    const b = $('login-submit');
    if (!loginInitialized) {
      if (h) h.textContent = '首次设置管理员密钥（至少 6 位）';
      if (p) { p.placeholder = '设置管理员访问密钥（至少 6 位）'; p.setAttribute('autocomplete', 'new-password'); }
      if (b && !loginLockTimer) b.textContent = '设置密钥并进入控制台';
    } else {
      if (h) h.textContent = 'WorkBuddy Gateway 4.0';
      if (p) { p.placeholder = '输入访问密钥'; p.setAttribute('autocomplete', 'current-password'); }
      if (b && !loginLockTimer) b.textContent = '解锁并进入控制台';
    }
  };
  const startLoginLockCountdown = seconds => {
    clearLoginLockTimer();
    let rem = Math.max(1, Math.ceil(Number(seconds) || 0));
    const b = $('login-submit');
    const errEl = $('login-err');
    const tick = () => {
      if (rem <= 0) {
        clearLoginLockTimer();
        if (b) {
          b.disabled = false;
          applyLoginModeUi();
        }
        if (errEl) errEl.textContent = '';
        return;
      }
      if (b) b.disabled = true;
      if (errEl) errEl.textContent = `该 IP 已锁定，请等待 ${fmtMmSs(rem)} 后重试`;
      rem--;
    };
    tick();
    loginLockTimer = setInterval(tick, 1000);
  };
  const resetLoginSlots = () => {
    loginAnimToken++;
    document.querySelectorAll('#login-key-dots .lk-slot').forEach(el => {
      el.classList.remove('lit', 'waiting', 'err');
    });
  };
  const openLogin = () => {
    stopRoutingEngine(true);
    try { stopOAuthPolling(); } catch {}
    if (state.waitBackAbort) { try { state.waitBackAbort.abort(); } catch {} state.waitBackAbort = null; }
    const cmdkEl = $('cmdk');
    if (cmdkEl?.open) { try { cmdkEl.close(); } catch {} }
    const drawerEl = $('drawer');
    if (drawerEl?.open) {
      drawerEl.classList.remove('closing');
      try { drawerEl.close(); } catch {}
      drawerStack.length = 0;
      document.body.classList.remove('drawer-open');
      if (drawerScrollLocked) {
        drawerScrollLocked = false;
        document.body.style.position = '';
        document.body.style.top = '';
        document.body.style.left = '';
        document.body.style.right = '';
        document.body.style.width = '';
      }
    }
    const ov = $('login-overlay');
    if ($('login-hud-host')) $('login-hud-host').textContent = location.host || 'localhost';
    ov.classList.remove('splitting');
    $('login-card').classList.remove('unlocked');
    document.body.classList.add('console-locked');
    ov.classList.add('open');
    ov.setAttribute('aria-hidden', 'false');
    $('login-err').textContent = '';
    $('login-pwd-wrap')?.classList.remove('invalid');
    resetLoginSlots();
    applyLoginModeUi();
    setTimeout(() => $('login-pwd').focus(), 40);
  };
  if (window.WB_BRIDGE) {
    window.WB_BRIDGE.onAuthExpired = () => {
      if (!document.body.classList.contains('console-locked')) openLogin();
    };
  }
  const closeLogin = (animated = true) => {
    const ov = $('login-overlay');
    if (!ov.classList.contains('open') || ov.classList.contains('splitting')) return;
    const syncLayoutAfterUnlock = () => {
      requestAnimationFrame(() => {
        syncNavSlider(false);
        positionSegments();
        positionSubnav();
        if (state.page === 'overview') syncSvgViewBox();
      });
    };
    if (!animated || reducedMotion()) {
      ov.classList.remove('open', 'splitting');
      ov.setAttribute('aria-hidden', 'true');
      $('login-card').classList.remove('unlocked');
      document.body.classList.remove('console-locked');
      syncLayoutAfterUnlock();
      return;
    }
    $('login-card').classList.add('unlocked');
    setTimeout(() => {
      ov.classList.add('splitting');
      document.body.classList.remove('console-locked');
      syncLayoutAfterUnlock();
    }, 70);
    setTimeout(() => {
      ov.classList.remove('open', 'splitting');
      ov.setAttribute('aria-hidden', 'true');
      $('login-card').classList.remove('unlocked');
    }, 740);
  };
  $('login-overlay').addEventListener('mousemove', e => { $('login-overlay').style.setProperty('--lx', e.clientX + 'px'); $('login-overlay').style.setProperty('--ly', e.clientY + 'px'); });
  $('toggle-pwd').onclick = () => {
    const i = $('login-pwd');
    const show = i.type === 'password';
    i.type = show ? 'text' : 'password';
    $('toggle-pwd').innerHTML = icon(show ? 'eyeOff' : 'eye', 16);
  };
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  $('login-form').onsubmit = async e => {
    e.preventDefault();
    if (loginLockTimer) return;
    const val = $('login-pwd').value.trim();
    if (!val) {
      $('login-pwd-wrap').classList.add('invalid');
      $('login-err').textContent = loginInitialized ? '请输入访问密钥' : '请设置至少 6 位管理员密钥';
      return;
    }
    if (!loginInitialized && val.length < 6) {
      $('login-pwd-wrap').classList.add('invalid');
      $('login-err').textContent = '密码长度不能少于 6 位';
      return;
    }
    $('login-pwd-wrap').classList.remove('invalid');
    $('login-err').textContent = '';
    const b = $('login-submit');
    b.disabled = true;
    b.innerHTML = `<span class="spin-ring"></span><span>${loginInitialized ? '校验密钥…' : '初始化密钥…'}</span>`;

    const token = ++loginAnimToken;
    const slots = [...document.querySelectorAll('#login-key-dots .lk-slot')];
    const lastIdx = slots.length - 1;
    slots.forEach(el => el.classList.remove('lit', 'waiting', 'err'));

    let settled = false;
    let authOk = false;
    let authErr = null;
    let hydrateReq = null;

    // 点击提交后立即发起后端密码校验（不等槽位翻转完毕）
    const loginReq = (async () => {
      if (window.WB_BRIDGE) {
        await window.WB_BRIDGE.login(val);
        hydrateReq = hydrateFromRust();
      }
    })().then(() => {
      settled = true;
      authOk = true;
    }).catch(err => {
      settled = true;
      authOk = false;
      authErr = err;
    });

    // 0 -> 4 匀速依次翻转（55ms 间隔）
    for (let k = 0; k < lastIdx; k++) {
      if (token !== loginAnimToken) return;
      slots[k].classList.add('flipping', 'lit');
      setTimeout(() => slots[k]?.classList.remove('flipping'), 320);
      await sleep(55);
    }
    if (token !== loginAnimToken) return;

    // 校验等待期间最后一个方块保持静止不翻转；成功后翻白，失败后翻红并完整回退
    if (!settled) {
      await loginReq;
    }
    if (token !== loginAnimToken) return;

    if (authOk) {
      slots[lastIdx].classList.add('flipping', 'lit');
      setTimeout(() => slots[lastIdx]?.classList.remove('flipping'), 320);
      loginInitialized = true;
      clearLoginLockTimer();
      $('login-pwd').value = '';
      if (hydrateReq) {
        try { await hydrateReq; } catch {}
      }
      await sleep(160);
      if (token !== loginAnimToken) return;
      if (state.page !== 'overview') navTo('overview');
      closeLogin(true);
      setTimeout(() => {
        b.disabled = false;
        applyLoginModeUi();
        resetLoginSlots();
        sonner('验证通过，已接入 WorkBuddy Rust 4.0 核心');
      }, 650);
    } else {
      // Failure: ONLY the last slot turns red, hold briefly, then full reverse rollback 5 -> 0
      slots[lastIdx].classList.add('err');
      $('login-pwd-wrap').classList.add('invalid');
      const retrySec = Number(authErr?.data?.retry_after_sec || 0);
      if (authErr?.status === 429 && retrySec > 0) {
        startLoginLockCountdown(retrySec);
      } else {
        $('login-err').textContent = authErr?.message || '访问密钥错误';
      }
      await sleep(340);
      if (token !== loginAnimToken) return;
      for (let k = lastIdx; k >= 0; k--) {
        slots[k].classList.remove('err', 'lit', 'waiting', 'flipping');
        await sleep(55);
        if (token !== loginAnimToken) return;
      }
      if (!loginLockTimer) {
        b.disabled = false;
        applyLoginModeUi();
      }
    }
  };

  setInterval(() => {
    if (state.page === 'overview' && $('ov-uptime')) {
      $('ov-uptime').textContent = fmtUptime(state.startedAt);
    }
  }, 1000);

  let globalSyncBusy = false;
  async function runGlobalSyncTick() {
    if (globalSyncBusy || document.hidden || !window.WB_BRIDGE?.isLive) return;
    if (document.body.classList.contains('console-locked')) return;
    globalSyncBusy = true;
    const myEpoch = ++syncEpoch;
    try {
      const snap = await window.WB_BRIDGE.pollLive(state.page, {
        canUpdateSettingsRevision: () => !state.settingsDirty,
        canUpdatePairingRevision: () => !state.settings.endpointEditing,
      });
      if (!snap || myEpoch !== syncEpoch) return;
      if (snap.__authExpired) {
        if (!document.body.classList.contains('console-locked')) openLogin();
        return;
      }
      const tel = snap.telemetry || {};
      const ov = snap.overview || {};
      checkStaleWebRev(ov.web_rev);

      // Host telemetry & side RSS
      if (ov.host && Array.isArray(ov.host.mem) && ov.host.mem.length > 0) {
        state.host.cpu = (ov.host.cpu || []).slice(-24);
        state.host.mem = ov.host.mem.slice(-24);
        state.host.memTotal = Number(ov.host.mem_total || tel.host_mem_total_mb || state.host.memTotal || 2048);
        state.host.up = (ov.host.up || []).slice(-24);
        state.host.down = (ov.host.down || []).slice(-24);
      } else if (tel.rss_mb != null) {
        const cpuVal = Number(tel.host_cpu_percent ?? tel.cpu_percent ?? 0);
        const memVal = Number(tel.rss_mb || 0);
        state.host.cpu.push(+cpuVal.toFixed(1));
        if (state.host.cpu.length > 24) state.host.cpu.shift();
        state.host.mem.push(+memVal.toFixed(2));
        if (state.host.mem.length > 24) state.host.mem.shift();
        state.host.up.push(+Number(tel.net_up_kbps || 0).toFixed(1));
        if (state.host.up.length > 24) state.host.up.shift();
        state.host.down.push(+Number(tel.net_down_kbps || 0).toFixed(1));
        if (state.host.down.length > 24) state.host.down.shift();
      }
      if (state.versionInfo?.version && $('side-ver-label')) {
        const vStr = String(state.versionInfo.version).trim();
        $('side-ver-label').textContent = /^[vV]/.test(vStr) ? vStr : `V${vStr}`;
      }

      // Overview accounts, cache, usage, routing
      if (ov.cache) {
        state.cache = {
          input_tokens: Number(ov.cache.input_tokens || 0),
          cached_tokens: Number(ov.cache.cached_tokens || 0),
          points: Number(ov.cache.points || 0),
          points_estimated: !!ov.cache.points_estimated
        };
      }
      if (ov.credits_estimated != null) {
        state.creditsEstimated = !!ov.credits_estimated;
      }
      if (ov.usage && ov.usage['24H'] && ov.usage['6H']) {
        USAGE_SETS['24H'] = ov.usage['24H'];
        USAGE_SETS['6H'] = ov.usage['6H'];
      }
      if (ov.request_stats_24h && typeof ov.request_stats_24h === 'object') {
        state.requestStats24h = ov.request_stats_24h;
      } else if (ov.requests_24h != null) {
        state.requestStats24h = {
          req: Number(ov.requests_24h || 0),
          ok: Number(ov.success_24h || 0),
          fail: Math.max(0, Number(ov.requests_24h || 0) - Number(ov.success_24h || 0))
        };
      }
      if (Array.isArray(ov.accounts)) {
        PACKAGES.length = 0;
        state.accounts = ov.accounts.map((a, idx) => {
          const sCode = statusFromRust(a.status);
          const hist7 = Array.isArray(a.hist7) && a.hist7.length >= 2 ? a.hist7 : [];
          const hist30 = Array.isArray(a.hist30) && a.hist30.length >= 2 ? a.hist30 : [];
          PACKAGES[idx] = Array.isArray(a.packages) ? a.packages.filter(p => Number(p.remaining ?? 0) > 0).map(p => ({ name: p.name, remain: p.remaining, total: p.total, days: p.days })) : [];
          return {
            i: idx, uid: a.uid, revision: a.revision || 1, name: a.name || a.uid,
            realm: a.realm || 'cn_personal',
            node: a.node_name || '', nodeId: a.node_id || null, s: sCode,
            banned: !!a.banned || a.status === 'banned',
            importCooldown: !!a.import_cooldown || a.status === 'import_cooldown',
            deletionPending: !!a.deletion_pending,
            manualDisabled: !!a.manual_disabled,
            systemDisabled: !!a.system_disabled,
            disabledReason: a.disabled_reason || '',
            disabled: !!a.disabled, forceEnabled: !!a.force_enabled,
            credit: a.credits, bonus: a.today_bonus || 0, ok: a.ok || 0, bad: a.failed || 0,
            time: a.last_seen || '', lastSeenAt: a.last_seen_at || null,
            accountCreatedAt: a.account_created_at || null,
            credentialCreatedAt: a.credential_created_at || null,
            credentialExpiresAt: a.credential_expires_at || null,
            accountAgeSec: (a.account_age_sec === 0 || a.account_age_sec) ? Number(a.account_age_sec) : null,
            credentialAgeSec: (a.credential_age_sec === 0 || a.credential_age_sec) ? Number(a.credential_age_sec) : null,
            ping: a.latency_ms, source: a.source || '',
            creditsEstimated: Boolean(a.credits_estimated || a.source === '估算'),
            hist7, hist30,
            dailyCredits: (a.daily_credits && typeof a.daily_credits === 'object') ? a.daily_credits : {},
            hourly_24h: Array.isArray(a.hourly_24h) ? a.hourly_24h : [], history: a.notes || '',
            cooldownUntil: a.cooldown_until || null,
            cooldownUntilCst: a.cooldown_until_cst || '',
            cooldownRemainingSec: Number(a.cooldown_remaining_sec || 0),
            demoted: !!a.demoted,
            demotedUntil: a.demoted_until || null,
            demotedUntilCst: a.demoted_until_cst || '',
            demotedRemainingSec: Number(a.demoted_remaining_sec || 0),
            hardCooldown: !!a.hard_cooldown,
            modelCooldowns: Array.isArray(a.model_cooldowns) ? a.model_cooldowns : []
          };
        });
      }
      if (ov.routing) {
        applyRoutingSnapshot(ov.routing, state.page === 'overview' && state.ovTab === 'core');
      }

      // Tasks (always synced every 2s for real-time lighting & rotation)
      if (Array.isArray(snap.maintenance?.tasks)) {
        const uidToIdx = new Map(state.accounts.map((a, idx) => [a.uid, idx]));
        TASKS.length = 0;
        snap.maintenance.tasks.forEach(t => {
          const slots = Array.isArray(t.schedule_slots) ? t.schedule_slots : [];
          const done = [], running = [], waiting = [], skipped = [], failed = [], isolated = [], disabled = [];
          slots.forEach(s => {
            const idx = uidToIdx.get(s.uid);
            if (idx == null) return;
            if (s.state === 'done') done.push(idx);
            else if (s.state === 'running') running.push(idx);
            else if (s.state === 'failed' || s.state === 'node_timeout') failed.push(idx);
            else if (s.state === 'isolated' || s.state === 'banned') isolated.push(idx);
            else if (s.state === 'disabled') disabled.push(idx);
            else if (s.state === 'skipped' || s.state === 'cooldown') skipped.push(idx);
            else if (t.key === 'travel' && (s.state === 'waiting_claim' || s.state === 'traveling')) waiting.push(idx);
          });
          TASKS.push({
            key: t.key, name: t.name, meaning: t.meaning || '',
            offWin: t.offWin || '00:00–24:00', owl: t.owl ?? 0, oww: t.oww ?? 100,
            sysWin: t.sysWin || '05:00–22:30', wl: t.wl ?? 20.83, ww: t.ww ?? 72.92,
            owl2: t.owl2 ?? null, wl2: t.wl2 ?? null, ww2: t.ww2 ?? null,
            recWin: t.recWin, recWl: t.recWl, recWw: t.recWw,
            processed: t.processed ?? done.length, total: t.total ?? state.accounts.length,
            skip: t.skip ?? skipped.length, fail: t.fail ?? (failed.length + isolated.length),
            disabled_count: t.disabled_count ?? disabled.length,
            isolated_count: t.isolated ?? isolated.length,
            waiting_claim: t.key === 'travel' ? (t.waiting_claim ?? waiting.length) : 0,
            duration: t.duration || '—', state: t.state || '待执行', tone: t.tone || 's4',
            display_state: t.display_state || 'waiting',
            in_window: !!t.in_window, in_off_window: t.in_off_window !== false, in_sys_window: !!t.in_sys_window, in_rec_window: !!t.in_rec_window,
            sys_lit: !!t.sys_lit, rec_lit: !!t.rec_lit, is_active: !!t.is_active,
            done, running, skipped, failed, isolated, disabled, waiting,
            prev: t.prev || '昨日 0/0', schedule_slots: slots
          });
        });
      }

      if (Array.isArray(snap.egress?.subscriptions)) {
        SUB_DETAILS.length = 0;
        SUB_LINKS.length = 0;
        SUB_LINKS.push({ id: 'all', name: '全部订阅' });
        snap.egress.subscriptions.forEach(s => {
          SUB_DETAILS.push(s);
          SUB_LINKS.push({ id: s.id, name: `${s.name} (${s.node_count ?? 0})` });
        });
        if (state.nodeSub !== 'all' && !SUB_LINKS.some(x => x.id === state.nodeSub)) {
          state.nodeSub = 'all';
        }
      }
      if (snap.egress?.nodes && Array.isArray(snap.egress.nodes)) {
        ALL_NODES.length = 0;
        snap.egress.nodes.forEach(n => {
          ALL_NODES.push([n.name, n.latency_ms == null ? null : n.latency_ms, n.uri || '', n.id, n.subscription_id || '', n.region || '', n.protocol || '', Array.isArray(n.node_history) ? n.node_history : []]);
        });
      }
      if (snap.models?.models && Array.isArray(snap.models.models)) {
        MODELS.length = 0;
        snap.models.models.forEach(m => {
          MODELS.push({
            id: m.id, name: m.name || m.id, realm: m.realm || 'CN', tier: m.tier || 'Auto',
            ctx: m.ctx || '—', out: m.out || '—', ttft: m.ttft || 0, color: m.color || '#6b9bd2',
            trend: Array.isArray(m.trend) && m.trend.length ? m.trend : [m.ttft || 0],
            synced: m.synced || '', request_count: Number(m.request_count || 0),
            disabled: !!m.disabled,
            context_length_override: m.context_length_override || null,
            hourly_ttft_24h: Array.isArray(m.hourly_ttft_24h) ? m.hourly_ttft_24h : [],
            thinking_supported: m.thinking_supported,
            thinking_can_disable: !!m.thinking_can_disable,
            thinking_efforts: Array.isArray(m.thinking_efforts) ? m.thinking_efforts : [],
            thinking_default: m.thinking_default || '',
            thinking_source: m.thinking_source || '',
            missing_since: m.missing_since || null,
            last_seen_at: m.last_seen_at || null
          });
        });
        MODELS.sort((a, b) => (b.request_count - a.request_count) || ((b.ttft > 0) - (a.ttft > 0)));
      }
      if (snap.logs?.logs && Array.isArray(snap.logs.logs)) {
        if (snap.logs.retention_days != null) state.logMeta.retentionDays = Math.min(7, Math.max(1, Math.round(Number(snap.logs.retention_days) || 1)));
        if (snap.logs.min_disk_free_gb != null) state.logMeta.minDiskFreeGb = Number(snap.logs.min_disk_free_gb || 1);
        if (snap.logs.disk_free_bytes != null) state.logMeta.diskFreeBytes = Number(snap.logs.disk_free_bytes || 0);
        if (typeof snap.logs.disk_guard_ok === 'boolean') state.logMeta.diskGuardOk = snap.logs.disk_guard_ok;
        const rustLogs = snap.logs.logs.map(l => ({ id: l.id, time: l.time || '—', level: l.level || 'INFO', pinned: !!l.pinned, type: l.type || l.category || '系统', msg: l.msg || l.message || '', status: l.status || '完成', tone: l.tone || 's0', detail: l.detail || l.msg || '', extra: Array.isArray(l.extra) ? l.extra : [] }));
        LOGS.splice(0, LOGS.length, ...rustLogs);
      }

      // Silent in-place refresh for current page (never interrupts typing/open drawers)
      const isTyping = !!document.activeElement?.matches?.('input, textarea, select');
      if (snap.settings && snap.settings.threshold != null && !state.settingsDirty && !isTyping) {
        const st = snap.settings;
        state.settings.threshold = st.threshold;
        state.settings.refreshHours = st.refreshHours ?? state.settings.refreshHours;
        state.settings.dailyTasks = st.dailyTasks ?? state.settings.dailyTasks;
        if (typeof st.autoAssignNode === 'boolean') state.settings.autoAssignNode = st.autoAssignNode;
        state.settings.maxBodyMb = st.maxBodyMb ?? state.settings.maxBodyMb;
        state.settings.maxConcurrent = st.maxConcurrent ?? state.settings.maxConcurrent;
        state.settings.minDiskFreeGb = st.minDiskFreeGb ?? state.settings.minDiskFreeGb;
        state.settings.queueTimeoutSec = st.queueTimeoutSec ?? state.settings.queueTimeoutSec;
        state.settings.stickySessionHours = st.stickySessionHours ?? state.settings.stickySessionHours;
        if (st.concurrencyStrategy != null) state.settings.concurrencyStrategy = String(st.concurrencyStrategy).toLowerCase() === 'sticky' ? 'sticky' : 'spread';
        if (st.autoFailoverRetries != null) state.settings.autoFailoverRetries = Math.min(8, Math.max(0, Math.round(Number(st.autoFailoverRetries) || 0)));
        if (st.queueBusyWaitSec != null) state.settings.queueBusyWaitSec = Math.min(60, Math.max(0, Math.round(Number(st.queueBusyWaitSec) || 0)));
        if (st.queueBusyMode != null) state.settings.queueBusyMode = ['wait_only', 'switch_only'].includes(String(st.queueBusyMode).toLowerCase()) ? String(st.queueBusyMode).toLowerCase() : 'wait_then_switch';
        if (st.egressJitterMinMs != null) state.settings.egressJitterMinMs = Math.min(2000, Math.max(0, Math.round(Number(st.egressJitterMinMs) || 0)));
        if (st.egressJitterExtraMaxMs != null) state.settings.egressJitterExtraMaxMs = Math.min(2000, Math.max(0, Math.round(Number(st.egressJitterExtraMaxMs) || 0)));
        if (st.midStreamDemoteThreshold != null) state.settings.midStreamDemoteThreshold = Math.min(3, Math.max(1, Math.round(Number(st.midStreamDemoteThreshold) || 2)));
        if (st.midStreamDemoteMins != null) state.settings.midStreamDemoteMins = Math.min(120, Math.max(5, Math.round(Number(st.midStreamDemoteMins) || 30)));
        if (st.consecutiveFailThreshold != null) state.settings.consecutiveFailThreshold = Math.min(10, Math.max(3, Math.round(Number(st.consecutiveFailThreshold) || 5)));
        if (st.invalidThinkingFallback != null) state.settings.invalidThinkingFallback = normThinkFallback(st.invalidThinkingFallback);
        if (st.logRetentionDays != null) state.settings.logRetentionDays = Math.min(7, Math.max(1, Math.round(Number(st.logRetentionDays) || 1)));
        if (typeof st.lockSearchInputs === 'boolean') {
          state.settings.lockSearchInputs = st.lockSearchInputs;
          state.lockSearchInputs = st.lockSearchInputs;
        }
        state.settings.soft_cooldown = true;
        state.settings.autoRepairContext = true;
        if (st.starvedRescue != null) state.settings.starvedRescue = !!st.starvedRescue;
        if (st.logging_enabled != null) state.settings.logging_enabled = !!st.logging_enabled;
        captureSettingsBaseline();
      }
      if (snap.pairing && snap.pairing.spki) {
        const pr = snap.pairing;
        state.settings.spki = pr.spki;
        state.settings.endpoint = pr.endpoint || state.settings.endpoint;
        state.settings.autoEndpointUrl = pr.auto_endpoint || state.settings.autoEndpointUrl;
        state.settings.pairCode = pr.pair_code || '------';
        const otpRow = $('otp-row');
        if (otpRow && state.page === 'settings') {
          const boxes = otpRow.querySelectorAll('.otp-box');
          if (boxes.length === 6) {
            state.settings.pairCode.split('').forEach((ch, idx) => {
              if (boxes[idx] && boxes[idx].textContent !== ch) boxes[idx].textContent = ch;
            });
          } else {
            otpRow.innerHTML = state.settings.pairCode.split('').map(d => `<span class="otp-box">${esc(d)}</span>`).join('');
          }
        }
        if (Array.isArray(pr.devices)) {
          state.settings.devices = pr.devices.map(d => ({
            id: d.id,
            name: d.name,
            platform: d.platform || 'Android',
            maskedIp: d.masked_ip || '127.0.*.*',
            lastSeen: d.last_seen ? new Date(d.last_seen).toLocaleString('zh-CN', { hour12: false }).slice(5, 16) : '刚刚'
          }));
        }
      }
      if (snap.maintenance) {
        if (typeof snap.maintenance.paused === 'boolean') state.maintMeta.paused = snap.maintenance.paused;
        if (typeof snap.maintenance.night_window_active === 'boolean') state.maintMeta.night_window_active = snap.maintenance.night_window_active;
        if (snap.maintenance.today_credits_gained != null) state.maintMeta.today_credits_gained = Number(snap.maintenance.today_credits_gained || 0);
        if (snap.maintenance.server_cst_date) state.maintMeta.server_cst_date = snap.maintenance.server_cst_date;
      }
      drawMenu(false);
      const openAccUid = $('drawer')?.open ? drawerStack[drawerStack.length - 1]?.opts?._accUid : null;
      if (openAccUid) {
        const freshAcc = state.accounts.find(a => a.uid === openAccUid);
        if (freshAcc) updateAccountDrawerCooldowns(freshAcc);
      }
      const setTxtDiff = (id, val, rawNum = null) => {
        const el = $(id);
        if (!el) return;
        const s = String(val);
        if (el.textContent !== s) {
          // 仅对实际发生变化的数值触发轻量微滚动反馈，未变化数值保持绝对静止
          const oldClean = parseFloat(String(el.textContent || '').replace(/[≈,]/g, ''));
          const newClean = rawNum != null ? Number(rawNum) : NaN;
          const pfx = s.startsWith('≈') ? '≈' : '';
          if (Number.isFinite(oldClean) && Number.isFinite(newClean) && Math.abs(newClean - oldClean) > 0 && !reducedMotion()) {
            if (el._txtRaf) cancelAnimationFrame(el._txtRaf);
            const dec = String(val).includes('.') ? (String(val).split('.')[1]?.length || 0) : 0;
            const t0 = performance.now();
            const dur = 360;
            const tick = now => {
              const p = Math.min(1, (now - t0) / dur);
              const e = 1 - Math.pow(1 - p, 3);
              const cur = oldClean + (newClean - oldClean) * e;
              el.textContent = pfx + (dec > 0 ? cur.toFixed(dec) : fmt(Math.round(cur)));
              if (p < 1) el._txtRaf = requestAnimationFrame(tick);
              else { el._txtRaf = 0; el.textContent = s; }
            };
            el._txtRaf = requestAnimationFrame(tick);
          } else {
            if (el._txtRaf) { cancelAnimationFrame(el._txtRaf); el._txtRaf = 0; }
            el.textContent = s;
          }
          if (!reducedMotion()) {
            el.classList.remove('live-val-tick');
            void el.offsetWidth;
            el.classList.add('live-val-tick');
            setTimeout(() => el.classList.remove('live-val-tick'), 380);
          }
        }
        if (el.dataset.countTo != null) {
          const nextNum = String(rawNum != null ? rawNum : String(val).replace(/,/g, ''));
          if (el.dataset.countTo !== nextNum) el.dataset.countTo = nextNum;
        }
      };
      if (state.page === 'overview') {
        renderHostCharts(false, true);
        const t = totals();
        const ov24 = getOverview24hStats();
        const availPct = state.accounts.length ? Math.round((t.available / state.accounts.length) * 100) : 0;
        setTxtDiff('ov-avail-pct', `${availPct}% 在线`);
        setTxtDiff('ov-avail-num', t.available, t.available);
        setTxtDiff('ov-avail-tot', `/ ${state.accounts.length}`);
        setTxtDiff('ov-req-num', fmt(ov24.req), ov24.req);
        const reqSparkEl = $('ov-req-spark');
        if (reqSparkEl) {
          const reqVals = ov24.trend.length >= 2
            ? ov24.trend.slice(-24)
            : (Array.isArray(USAGE_SETS['24H']?.trend) && USAGE_SETS['24H'].trend.length >= 2
              ? USAGE_SETS['24H'].trend.slice(-24)
              : [ov24.req || 0]);
          const nextReqSig = reqVals.join(',');
          if (reqSparkEl.dataset.sig !== nextReqSig) {
            reqSparkEl.dataset.sig = nextReqSig;
            reqSparkEl.innerHTML = sparkSvg(reqVals, '#6b9bd2');
          }
        }
        setTxtDiff('ov-rate-num', ov24.rate.toFixed(1), ov24.rate.toFixed(1));
        const rateSparkEl = $('ov-rate-spark');
        if (rateSparkEl) {
          const rateVals = ov24.rate_trend.length >= 2
            ? ov24.rate_trend.slice(-24)
            : (Array.isArray(USAGE_SETS['24H']?.rate_trend) && USAGE_SETS['24H'].rate_trend.length >= 2
              ? USAGE_SETS['24H'].rate_trend.slice(-24)
              : [ov24.rate || 0]);
          const rateColor = ov24.rate >= 95 ? '#3fb97a' : ov24.rate >= 80 ? '#d99b38' : '#d65a62';
          const nextRateSig = `${rateVals.join(',')}:${rateColor}`;
          if (rateSparkEl.dataset.sig !== nextRateSig) {
            rateSparkEl.dataset.sig = nextRateSig;
            rateSparkEl.innerHTML = sparkRateSvg(rateVals, rateColor);
          }
          rateSparkEl.dataset.tip = `成功 ${fmt(ov24.ok)} / 总计 ${fmt(ov24.req)}`;
        }
        setTxtDiff('ov-credit-num', fmtTotalCredit(t.credit), Math.round(t.credit));
        setTxtDiff('ov-bonus-chip', `今日 +${fmt(t.bonus)}`);
        const ovSrcConfirmed = state.accounts.filter(a => a.credit !== null && a.credit !== undefined && !isAccEstimated(a)).length;
        setTxtDiff('ov-src-pair', `${ovSrcConfirmed} / ${Math.max(0, state.accounts.length - ovSrcConfirmed)}`);
        const inpTok = state.cache.input_tokens || 0;
        const hitTok = state.cache.cached_tokens || 0;
        const cacheRate = inpTok > 0 ? +((hitTok / inpTok) * 100).toFixed(1) : 0;
        const ringCirc = 2 * Math.PI * 36;
        setTxtDiff('ov-cache-rate', `${cacheRate}%`);
        const arc = $('ov-cache-arc');
        if (arc) {
          const dashOff = (ringCirc * (1 - Math.min(100, cacheRate) / 100)).toFixed(1);
          if (arc.getAttribute('stroke-dashoffset') !== dashOff) arc.setAttribute('stroke-dashoffset', dashOff);
        }
        setTxtDiff('ov-inp-tok', fmtTok(inpTok));
        setTxtDiff('ov-hit-tok', fmtTok(hitTok));
        setTxtDiff('ov-cache-pts', fmtOverviewSpentPts());
        const volTb = $('ov-vol-tbody');
        if (volTb && ov.usage) {
          const bks = (USAGE_SETS[state.ovVolRange] || USAGE_SETS['24H'])?.buckets || [];
          const maxB = Math.max(1, ...bks.map(b => Number(b[1] || 0)));
          const nextVolHtml = bks.length ? bks.map(([slot, sum, ok, fail]) => `
              <tr>
                <td class="mono muted">${esc(slot)}</td>
                <td><div class="stacked-meter thin"><span class="sm-seg" style="width:${(ok / maxB * 100).toFixed(1)}%;background:var(--accent)"></span>${fail ? `<span class="sm-seg" style="width:${(fail / maxB * 100).toFixed(1)}%;background:var(--err)"></span>` : ''}</div></td>
                <td class="mono"><b>${sum}</b></td>
                <td class="mono green">${ok}</td>
                <td class="mono ${fail ? 'red' : 'muted'}">${fail}</td>
              </tr>
            `).join('') : '<tr><td colspan="5" class="muted" style="text-align:center;padding:18px 0">暂无分布统计</td></tr>';
          if (volTb.dataset.sig !== nextVolHtml) {
            volTb.dataset.sig = nextVolHtml;
            volTb.innerHTML = nextVolHtml;
          }
        }
      } else if (state.page === 'tasks') {
        updateTasksLiveInPlace(true);
      } else if (state.page === 'people' && !isTyping) {
        const t = totals();
        setTxtDiff('people-avail-chip', `${t.available}/${state.accounts.length}`);
        setTxtDiff('people-credit-chip', `已知积分 ${fmtTotalCredit(t.credit)}`);
        setTxtDiff('people-all-btn', `全部 ${state.accounts.length}`);
        setTxtDiff('people-issue-btn', `需关注 ${state.accounts.length - t.available}`);
        setTxtDiff('people-ok-btn', `正常 ${t.available}`);
        const nextSig = computeAccSig();
        if (nextSig !== lastAccSig) {
          renderPeople(true, true);
        }
      } else if (state.page === 'exit' && !isTyping && snap.egress) {
        const pillWrap = document.querySelector('#view-exit .sub-link-pills');
        if (pillWrap && Array.isArray(snap.egress.subscriptions)) {
          const nextPills = SUB_LINKS.map(s => `<button type="button" class="s-chip ${state.nodeSub === s.id ? 'on' : ''}" data-node-sub="${esc(s.id)}">${icon('link', 13)}${esc(s.name)}</button>`).join('');
          if (pillWrap.dataset.sig !== nextPills) {
            pillWrap.dataset.sig = nextPills;
            pillWrap.innerHTML = nextPills;
          }
        }
        if (computeExitSig() !== lastExitSig) {
          renderExit(true, true);
        }
      } else if (state.page === 'box' && !isTyping && snap.models) {
        if (computeModelSig() !== lastModelSig) {
          renderModels(true, true);
        }
      } else if (state.page === 'logs' && !isTyping && snap.logs) {
        if (computeLogSig() !== lastLogSig) {
          renderLogs(true, true);
        }
      } else if (state.page === 'settings' && !isTyping && !state.settingsDirty && !state.settings.endpointEditing && !state.settings.tlsConfirm && (snap.settings || snap.pairing)) {
        const nextSetSig = JSON.stringify({
          s: state.settingsBaseline,
          spki: state.settings.spki,
          ep: state.settings.endpoint,
          devs: (state.settings.devices || []).map(d => d.id + ':' + d.lastSeen)
        });
        if (state.lastRenderedSetSig !== nextSetSig) {
          state.lastRenderedSetSig = nextSetSig;
          renderSettings();
        }
      }
    } catch {} finally {
      globalSyncBusy = false;
    }
  }
  setInterval(runGlobalSyncTick, 2000);

  window.addEventListener('resize', () => { positionSegments(); positionSubnav(); refreshOverflowFades(); });
  (async () => {
    if ($('login-hud-host')) $('login-hud-host').textContent = location.host || 'localhost';
    if (window.WB_BRIDGE) {
      const s = await window.WB_BRIDGE.getSession();
      if (s && s.initialized === false) {
        loginInitialized = false;
      } else {
        loginInitialized = true;
      }
      if (s && s.authenticated) {
        if (reducedMotion()) {
          await hydrateFromRust({ rerender: true });
          closeLogin(false);
          return;
        }
        const btn = $('login-submit');
        const pwd = $('login-pwd');
        if (btn) {
          btn.disabled = true;
          btn.innerHTML = '<span class="spin-ring"></span><span>会话已验证 · 正在进入…</span>';
        }
        if (pwd) pwd.readOnly = true;
        const token = ++loginAnimToken;
        const hydrateTask = hydrateFromRust({ rerender: true });
        const slots = [...document.querySelectorAll('#login-key-dots .lk-slot')];
        slots.forEach(el => el.classList.remove('lit', 'waiting', 'err'));
        for (let k = 0; k < slots.length; k++) {
          if (token !== loginAnimToken) return;
          slots[k].classList.add('flipping', 'lit');
          setTimeout(() => slots[k]?.classList.remove('flipping'), 320);
          if (k < slots.length - 1) await sleep(38);
        }
        try { await hydrateTask; } catch {}
        if (token !== loginAnimToken) return;
        await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
        if (token !== loginAnimToken) return;
        closeLogin(true);
        setTimeout(() => {
          if (btn) {
            btn.disabled = false;
            applyLoginModeUi();
          }
          if (pwd) pwd.readOnly = false;
          resetLoginSlots();
        }, 760);
        return;
      }
    }
    openLogin();
  })();
})();
