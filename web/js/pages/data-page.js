import { createPage, openDataDrawer, mutate, notice } from './shared.js';
import {
  esc,
  fmt,
  empty,
  head,
  refreshButton,
  statusTag,
  pill,
  timeText,
  delegate
} from '../core/dom.js';
import { sparkSvg, mountLine } from '../core/charts.js';
import { disintegrate } from '../core/motion.js';

const configs = {
  tasks: {
    title: '任务管理',
    key: 'maintenance',
    items: (d) => d.tasks || [],
    columns: [
      ['任务', 'name'],
      ['状态', (x) => pill(x.state, x.tone || 's4')],
      ['进度', (x) => `${fmt(x.processed)} / ${fmt(x.total)}`],
      ['执行窗', 'sysWin'],
      ['官方窗', 'offWin']
    ],
    rowActions: (x) => (x.key === 'token' ? [] : ['runTask']),
    headerActions: [
      ['runAllTasks', '全部增量执行', 'btn-primary'],
      ['pauseTasks', '暂停 / 恢复', '']
    ]
  },
  accounts: {
    title: '账号池',
    key: 'accounts',
    items: (d) => d.accounts || [],
    columns: [
      ['账号', (x) => `<b>${esc(x.name)}</b> <small class="muted mono">${esc(x.uid)}</small>`],
      ['区域', (x) => pill(x.realm === 'cn_personal' ? 'CN' : 'GLOBAL', x.realm === 'cn_personal' ? 's0' : 's3')],
      ['状态', statusTag],
      ['出口节点', (x) => esc(x.node_name || '默认出口')],
      ['额度', (x) => (x.credits == null ? '待校准' : fmt(x.credits))],
      [
        '24h 活跃',
        (x) =>
          '<div class="heatmap">' +
          (x.hourly_24h || [])
            .map((h) => `<i class="hm-cell ${h.failed > 0 ? 'k2' : h.ok > 0 ? 'k1' : ''}" title="${esc(h.hour)}:00 · ${fmt(h.ok)} 次成功 / ${fmt(h.failed)} 次失败"></i>`)
            .join('') +
          '</div>'
      ]
    ],
    rowActions: () => ['bindAccount', 'updateAccount', 'getAccount', 'deleteAccount'],
    headerActions: [['importAccounts', '导入账号', 'btn-primary']]
  },
  exit: {
    title: '账号出口',
    key: 'egress',
    items: (d) => d.nodes || [],
    columns: [
      ['节点', (x) => `<b>${esc(x.name)}</b> <small class="muted mono">${esc(x.id)}</small>`],
      ['协议', (x) => pill(x.protocol || 'direct', 's3')],
      ['区域', 'region'],
      ['状态', (x) => pill(x.status, x.status === 'timeout' ? 's1' : x.status === 'occupied' ? 's0' : 's4')],
      ['绑定账号', (x) => esc(x.account_name || x.account_uid || '空闲')],
      ['延迟', (x) => (x.latency_ms == null ? '—' : `${fmt(x.latency_ms)} ms`)]
    ],
    rowActions: () => ['testNode', 'getNode'],
    headerActions: [
      ['importNode', '导入节点', 'btn-primary'],
      ['addSubscription', '添加订阅', ''],
      ['testAllNodes', '全节点测速', '']
    ]
  },
  models: {
    title: '模型查看',
    key: 'models',
    items: (d) => d.models || [],
    columns: [
      ['模型', (x) => `<b>${esc(x.name)}</b> <small class="muted mono">${esc(x.id)}</small>`],
      ['区域', (x) => pill(x.realm, 's3')],
      ['TTFT', (x) => (x.ttft ? `${fmt(x.ttft)} ms` : '—')],
      ['上下文 / 输出', (x) => `${esc(x.ctx)} / ${esc(x.out)}`],
      ['趋势', (x) => sparkSvg(x.trend, x.color)]
    ],
    rowActions: () => ['getModelProbes'],
    headerActions: [['refreshModels', '刷新模型列表 (2m 冷却)', 'btn-primary']]
  },
  points: {
    title: '积分构成',
    key: 'points',
    items: (d) => d.accounts || [],
    columns: [
      ['账号', 'name'],
      ['当前余额', (x) => (x.credits == null ? '待校准' : fmt(x.credits))],
      ['来源', (x) => pill(x.source || '待校准', x.source === '已确认' ? 's0' : 's2')],
      ['今日奖励', (x) => fmt(x.today_bonus)],
      ['状态', statusTag]
    ],
    rowActions: () => ['getAccount'],
    headerActions: []
  },
  usage: {
    title: '积分用量',
    key: 'usage',
    items: (d) => d.models || [],
    columns: [
      ['模型', 'name'],
      ['请求', (x) => fmt(x.req)],
      ['成功率', (x) => `${fmt(x.rate)}%`],
      ['TTFT', (x) => (x.ttft ? `${fmt(x.ttft)} ms` : '—')],
      ['Token', 'tokens']
    ],
    rowActions: () => [],
    headerActions: []
  },
  logs: {
    title: '日志记录',
    key: 'logs',
    items: (d) => d.logs || [],
    columns: [
      ['时间', (x) => esc(timeText(x.created_at))],
      ['分类', (x) => pill(x.category || x.type || '系统', 's3')],
      ['状态', (x) => pill(x.status || x.level || 'INFO', x.tone || 's0')],
      ['内容', (x) => esc(x.message || x.msg)]
    ],
    rowActions: () => ['getLog'],
    headerActions: []
  },
  version: {
    title: '版本管理',
    key: 'version',
    items: (d) => d.components || [],
    columns: [
      ['组件', 'name'],
      ['版本', 'version'],
      ['状态', (x) => pill(x.status, 's0')]
    ],
    rowActions: () => [],
    headerActions: [['checkVersion', '只读检查更新', 'btn-primary']]
  }
};

const ACTION_LABELS = {
  runTask: '增量执行',
  updateAccount: '启停',
  bindAccount: '绑定出口',
  deleteAccount: '12段删除',
  testNode: '测速',
  getAccount: '详情',
  getNode: '详情',
  getModelProbes: '探针只读',
  getLog: '详情'
};

const pick = (x, v) => (typeof v === 'function' ? v(x) : esc(x?.[v] ?? '—'));

export function mountDataPage(ctx, type) {
  const cfg = configs[type];
  let usageRange = '24H';
  let creditRange = '7D';
  let modelRefreshAt = 0;

  const loader = async (o) => {
    if (cfg.key === 'usage') return ctx.provider.getUsage({ ...o, query: { range: usageRange } });
    if (cfg.key === 'points') {
      const [pts, hist] = await Promise.all([
        ctx.provider.getPoints(o),
        ctx.provider.getCreditHistory({ ...o, query: { range: creditRange } })
      ]);
      return { ...pts, history: hist };
    }
    const method = 'get' + cfg.key[0].toUpperCase() + cfg.key.slice(1);
    return ctx.provider[method](o);
  };

  const page = createPage(ctx, {
    key: () => (cfg.key === 'usage' ? `usage:${usageRange}` : cfg.key === 'points' ? `points:${creditRange}` : cfg.key),
    load: loader,
    render(data, scope) {
      const rows = cfg.items(data);
      if (type === 'models') modelRefreshAt = Math.max(modelRefreshAt, Date.parse(data.refresh_available_at) || 0);
      const hdrBtns =
        cfg.headerActions
          .map(
            ([act, label, cls]) =>
              `<button type="button" class="btn ${cls}" data-header-act="${act}">${esc(label)}</button>`
          )
          .join('') + refreshButton;

      let extraTop = '';
      if (type === 'usage') {
        extraTop =
          `<div class="seg">` +
          `<button type="button" data-usage-range="6H" class="${usageRange === '6H' ? 'on' : ''}">6H</button>` +
          `<button type="button" data-usage-range="24H" class="${usageRange === '24H' ? 'on' : ''}">24H</button>` +
          `</div>` +
          `<div class="health-strip">` +
          [
            ['窗口请求数', fmt(data.req)],
            ['成功请求', fmt(data.ok)],
            ['失败请求', fmt(data.fail)],
            ['今日任务奖励', fmt(data.bonus)]
          ]
            .map(([k, v]) => `<div class="health-box"><span>${esc(k)}</span><b>${esc(v)}</b></div>`)
            .join('') +
          `</div>` +
          `<section class="panel chart-card"><div class="card-head"><h2>请求趋势 · ${esc(usageRange)}</h2></div><div class="chart svg-box mini-chart"></div></section>`;
      } else if (type === 'points') {
        const hist = data.history || { points: [], collecting: true };
        extraTop =
          `<div class="seg">` +
          `<button type="button" data-credit-range="7D" class="${creditRange === '7D' ? 'on' : ''}">7D</button>` +
          `<button type="button" data-credit-range="30D" class="${creditRange === '30D' ? 'on' : ''}">30D</button>` +
          `</div>` +
          `<div class="health-strip">` +
          [
            ['账号总余额', fmt(data.total)],
            ['今日奖励', fmt(data.today_bonus)],
            ['快照天数', fmt(hist.points?.length || 0)]
          ]
            .map(([k, v]) => `<div class="health-box"><span>${esc(k)}</span><b>${esc(v)}</b></div>`)
            .join('') +
          `</div>` +
          `<section class="panel chart-card"><div class="card-head"><h2>余额走势 · ${esc(creditRange)}</h2></div>${hist.collecting ? notice('仅展示真实日快照（不伪造历史曲线），积累两天后自动绘制走势。') : ''}<div class="chart svg-box mini-chart"></div></section>`;
      } else if (type === 'tasks') {
        extraTop =
          '<div class="health-strip">' +
          [
            ['已完成', data.summary?.completed],
            ['已跳过', data.summary?.skipped],
            ['失败', data.summary?.failed],
            ['待刷新工单', data.pending_refreshes ?? 0],
            ['真实排程槽', data.schedule_slots?.length || 0]
          ]
            .map(([k, v]) => `<div class="health-box"><span>${esc(k)}</span><b>${fmt(v)}</b></div>`)
            .join('') +
          '</div>';
      } else if (type === 'exit' && (data.subscriptions || []).length) {
        extraTop =
          '<section class="panel chart-card"><div class="card-head"><h2>已配置订阅源</h2></div><div class="health-strip">' +
          data.subscriptions
            .map(
              (sub) =>
                `<div class="health-box"><span>${esc(sub.name)}</span><b>${fmt(sub.node_count)} 节点</b></div>`
            )
            .join('') +
          '</div></section>';
      } else if (type === 'version') {
        extraTop =
          '<div class="health-strip">' +
          [
            ['当前版本', data.version],
            ['运行平台', data.platform],
            ['构建标识', data.build],
            ['自更新能力', '二期能力门控（当前只读）']
          ]
            .map(([k, v]) => `<div class="health-box"><span>${esc(k)}</span><b>${esc(v)}</b></div>`)
            .join('') +
          '</div>';
      }

      const hasRowActions = rows.some((r) => cfg.rowActions(r).length > 0);
      const tableHtml =
        '<div class="panel"><div class="table-wrap"><table class="data-table"><thead><tr>' +
        cfg.columns.map((c) => `<th>${esc(c[0])}</th>`).join('') +
        (hasRowActions ? '<th>操作</th>' : '') +
        '</tr></thead><tbody>' +
        rows
          .map((x, i) => {
            const acts = cfg.rowActions(x);
            const rowId = esc(x.uid || x.id || x.key || '');
            return (
              `<tr data-row="${i}">` +
              cfg.columns.map((c) => `<td>${pick(x, c[1])}</td>`).join('') +
              (hasRowActions
                ? '<td>' +
                  acts
                    .map(
                      (a) =>
                        `<button type="button" class="btn btn-sm" data-act="${a}" data-id="${rowId}">${esc(ACTION_LABELS[a] || a)}</button>`
                    )
                    .join(' ') +
                  '</td>'
                : '') +
              '</tr>'
            );
          })
          .join('') +
        '</tbody></table></div>' +
        (!rows.length ? empty('暂无记录', '可通过右上角操作导入或等待真实数据采集。') : '') +
        '</div>';

      const extraBottom =
        type === 'tasks'
          ? '<section class="panel chart-card"><div class="card-head"><h2>24h 真实执行时间轴 (schedule_slots)</h2></div>' +
            ((data.schedule_slots || [])
              .map(
                (x) =>
                  `<span class="pill s4">${esc(x.time || x.scheduled_at)} · ${esc(x.task)} · ${esc(x.name || x.uid)} · ${esc(x.state)}</span>`
              )
              .join(' ') || empty('暂无排程槽', '导入账号后自动生成 24 张去昨日化排程槽。')) +
            '</section>'
          : '';

      const components = '<div class="comp-matrix">' + rows.map(x => `<article class="comp-item"><div class="comp-item-top"><b>${esc(x.name)}</b>${pill(x.status, 's0')}</div><small class="mono">${esc(x.version)}</small></article>`).join('') + '</div>';
      ctx.root.innerHTML = head(cfg.title, hdrBtns, rows.length) + extraTop + (type === 'version' ? components : tableHtml) + extraBottom;

      if (type === 'models') {
        const button = ctx.root.querySelector('[data-header-act="refreshModels"]');
        const update = () => {
          const remaining = Math.max(0, Math.ceil((modelRefreshAt - Date.now()) / 1000));
          button.disabled = remaining > 0;
          button.textContent = remaining ? `刷新模型列表 (${remaining}s)` : '刷新模型列表 (2m 冷却)';
        };
        update(); scope.interval(update, 1000);
      }

      if (type === 'points') {
        const pts = data.history?.points || [];
        mountLine(
          ctx.root.querySelector('.chart'),
          { values: pts.map((p) => p.balance), labels: pts.map((p) => p.date) },
          scope
        );
      } else if (type === 'usage') {
        mountLine(
          ctx.root.querySelector('.chart'),
          { values: data.trend || [], labels: data.labels || [], zero: true },
          scope
        );
      }
    }
  });

  delegate(ctx.scope, ctx.root, 'click', '[data-usage-range]', (_, b) => {
    usageRange = b.dataset.usageRange;
    page.refresh();
  });

  delegate(ctx.scope, ctx.root, 'click', '[data-credit-range]', (_, b) => {
    creditRange = b.dataset.creditRange;
    page.refresh();
  });

  delegate(ctx.scope, ctx.root, 'click', '[data-header-act]', async (_, b) => {
    if (b.disabled) return;
    b.disabled = true;
    const act = b.dataset.headerAct;
    try {
      if (act === 'runAllTasks') {
        await mutate(ctx, 'maintenance', (o) => ctx.provider.runAllTasks(o), ['overview', 'logs']);
        ctx.toast('已触发增量维护任务（已排除自动令牌续期）');
        page.refresh();
      } else if (act === 'pauseTasks') {
        const res = await mutate(ctx, 'maintenance', (o) => ctx.provider.pauseTasks(o));
        ctx.toast(res?.paused ? '已暂停自动任务（令牌续期不受影响）' : '已恢复自动任务');
        page.refresh();
      } else if (act === 'testAllNodes') {
        const res = await mutate(ctx, 'egress', (o) => ctx.provider.testAllNodes(o));
        ctx.toast(`已完成 ${res?.tested ?? 0} 个节点真实测速`);
        page.refresh();
      } else if (act === 'refreshModels') {
        const result = await mutate(ctx, 'models', (o) => ctx.provider.refreshModels(o));
        modelRefreshAt = Date.parse(result?.refresh_available_at) || Date.now() + 120000;
        ctx.toast('模型列表已刷新（2 分钟全局冷却已开启）');
        page.refresh();
      } else if (act === 'checkVersion') {
        const res = await ctx.provider.checkVersion({ signal: ctx.scope.signal });
        ctx.toast(`当前版本 v${res.current}（最新 v${res.latest}，只读模式）`);
      } else if (act === 'importAccounts') {
        openImportAccountDrawer(ctx, () => page.refresh());
      } else if (act === 'importNode') {
        openImportNodeDrawer(ctx, () => page.refresh());
      } else if (act === 'addSubscription') {
        openAddSubscriptionDrawer(ctx, () => page.refresh());
      }
    } catch (e) {
      if (e.name !== 'AbortError') ctx.toast(e.message || '操作失败', 'error');
    } finally {
      if (b.isConnected) b.disabled = act === 'refreshModels' && Date.now() < modelRefreshAt;
    }
  });

  delegate(ctx.scope, ctx.root, 'click', '[data-act]', async (_, b) => {
    const item = page.data && cfg.items(page.data).find((x) => (x.uid || x.id || x.key) === b.dataset.id);
    if (!item) return;
    if (b.disabled) return;
    b.disabled = true;
    const act = b.dataset.act;
    try {
      if (act === 'deleteAccount') {
        await mutate(
          ctx,
          'accounts',
          (o) => ctx.provider.deleteAccount(item.uid, o),
          ['overview', 'points', 'maintenance', 'egress', 'logs'],
          item.revision
        );
        await disintegrate(b.closest('tr'), ctx.scope);
        ctx.toast(`账号 ${item.name} 已完成 12 阶段注销并移入 7 天隔离区`);
        page.refresh();
      } else if (act === 'updateAccount') {
        await mutate(
          ctx,
          'accounts',
          (o) => ctx.provider.updateAccount(item.uid, { disabled: item.status !== 'disabled' }, o),
          ['overview', 'points'],
          item.revision
        );
        ctx.toast(`账号 ${item.name} 状态已更新`);
        page.refresh();
      } else if (act === 'bindAccount') {
        openBindAccountDrawer(ctx, item, () => page.refresh());
      } else if (act === 'runTask') {
        const res = await mutate(ctx, 'maintenance', (o) => ctx.provider.runTask(item.key, o), ['logs']);
        ctx.toast(`已执行 ${item.name}（后置刷新队列入队 ${res?.enqueued_refreshes ?? 0} 张工单）`);
        page.refresh();
      } else if (act === 'testNode') {
        const res = await mutate(ctx, 'egress', (o) => ctx.provider.testNode(item.id, o), [], item.revision);
        ctx.toast(res?.latency_ms != null ? `节点 ${item.name} 延迟 ${res.latency_ms} ms` : `节点 ${item.name} 测速超时`);
        page.refresh();
      } else {
        const value =
          act === 'getAccount'
            ? await ctx.provider.getAccount(item.uid, { signal: ctx.scope.signal })
            : act === 'getNode'
              ? await ctx.provider.getNode(item.id, { signal: ctx.scope.signal })
              : act === 'getLog'
                ? await ctx.provider.getLog(item.id, { signal: ctx.scope.signal })
                : act === 'getModelProbes'
                  ? await ctx.provider.getModelProbes(item.id, { signal: ctx.scope.signal })
                  : item;
        openDataDrawer(ctx, {
          title: item.name || item.id || '详情',
          subtitle: cfg.title,
          load: async () => value,
          render(v, r) {
            r.innerHTML = `<pre class="json-view">${esc(JSON.stringify(v, null, 2))}</pre>`;
          }
        });
      }
    } catch (e) {
      if (e.name !== 'AbortError') ctx.toast(e.message || '操作失败', 'error');
    } finally {
      if (b.isConnected) b.disabled = false;
    }
  });

  return page;
}

function openImportAccountDrawer(ctx, onDone) {
  ctx.drawer.open({
    title: '导入账号',
    subtitle: '账号池 · 原子凭证写入',
    content:
      '<form class="stack set-card" data-form="import-account">' +
      '<label class="field"><span>账号 UID（字母/数字/_/-）</span><span class="input-wrap"><input class="input" name="uid" placeholder="例如 wb_cn_01" required></span></label>' +
      '<label class="field"><span>展示名称</span><span class="input-wrap"><input class="input" name="name" placeholder="例如 青柠" required></span></label>' +
      '<label class="field"><span>区域</span><select class="d-select" name="realm"><option value="cn_personal">CN 个人版 (cn_personal)</option><option value="global">国际版 (global)</option></select></label>' +
      '<label class="field"><span>访问令牌 (Access Token)</span><span class="input-wrap"><input class="input" name="access_token" placeholder="粘贴令牌（将原子写入 auths/）" required></span></label>' +
      '<label class="field"><span>初始已知积分（可选）</span><span class="input-wrap"><input class="input" name="credits" type="number" step="1" placeholder="留空表示待校准"></span></label>' +
      '<button class="btn btn-primary" type="submit">确认导入</button>' +
      '</form>',
    mount(root, scope) {
      scope.on(root.querySelector('form'), 'submit', async (e) => {
        e.preventDefault();
        const fd = new FormData(e.target);
        const creditsRaw = String(fd.get('credits') || '').trim();
        const item = {
          uid: String(fd.get('uid') || '').trim(),
          name: String(fd.get('name') || '').trim(),
          realm: String(fd.get('realm') || 'cn_personal'),
          access_token: String(fd.get('access_token') || '').trim(),
          ...(creditsRaw !== '' ? { credits: Number(creditsRaw) } : {})
        };
        try {
          const res = await ctx.provider.importAccounts({ accounts: [item] }, { signal: scope.signal });
          if (res.imported?.length) {
            ctx.toast(`已导入账号 ${item.name}`);
            ctx.drawer.close();
            onDone();
          } else {
            const reason = res.skipped?.[0]?.reason || '未导入';
            ctx.toast(`导入跳过：${reason}`, 'error');
          }
        } catch (err) {
          if (err.name !== 'AbortError') ctx.toast(err.message, 'error');
        }
      });
    }
  });
}

function openBindAccountDrawer(ctx, account, onDone) {
  openDataDrawer(ctx, {
    title: `绑定出口 · ${account.name}`,
    subtitle: '1:1 独占绑定（热切不断流）',
    mode: 'open',
    load: (signal) => ctx.provider.getEgress({ signal }),
    render(egress, root, scope) {
      const nodes = egress.nodes || [];
      root.innerHTML =
        '<form class="stack set-card" data-form="bind-account">' +
        `<label class="field"><span>选择出口节点</span><select class="d-select" name="node_id"><option value="">解绑（使用默认出口）</option>${nodes
          .map(
            (n) =>
              `<option value="${esc(n.id)}" ${n.id === account.node_id ? 'selected' : ''}>${esc(n.name)} (${esc(n.id)})${n.account_uid && n.account_uid !== account.uid ? ` · 已绑定 ${esc(n.account_name || n.account_uid)}` : ''}</option>`
          )
          .join('')}</select></label>` +
        '<label class="toggle-row"><span>强制抢占已占用节点 (force)</span><input type="checkbox" name="force"></label>' +
        '<button class="btn btn-primary" type="submit">保存绑定</button>' +
        '</form>';
      scope.on(root.querySelector('form'), 'submit', async (e) => {
        e.preventDefault();
        const fd = new FormData(e.target);
        const nodeId = String(fd.get('node_id') || '').trim() || null;
        const force = fd.get('force') === 'on';
        try {
          await mutate(
            ctx,
            'accounts',
            (o) => ctx.provider.bindAccount(account.uid, { node_id: nodeId, force }, o),
            ['overview', 'egress'],
            account.revision
          );
          ctx.toast('出口绑定已热更新');
          ctx.drawer.close();
          onDone();
        } catch (err) {
          if (err.name !== 'AbortError') ctx.toast(err.message, 'error');
        }
      });
    }
  });
}

function openImportNodeDrawer(ctx, onDone) {
  ctx.drawer.open({
    title: '导入代理节点',
    subtitle: '单进程 InProcessEgress 目录',
    content:
      '<form class="stack set-card">' +
      '<label class="field"><span>节点名称</span><span class="input-wrap"><input class="input" name="name" placeholder="例如 香港 03" required></span></label>' +
      '<label class="field"><span>区域标签</span><span class="input-wrap"><input class="input" name="region" placeholder="例如 香港" value="自定义"></span></label>' +
      '<label class="field"><span>代理 URI（http / socks5 / direct）</span><span class="input-wrap"><input class="input" name="uri" placeholder="socks5://127.0.0.1:1080" required></span></label>' +
      '<button class="btn btn-primary" type="submit">注册节点</button>' +
      '</form>',
    mount(root, scope) {
      scope.on(root.querySelector('form'), 'submit', async (e) => {
        e.preventDefault();
        const fd = new FormData(e.target);
        try {
          await ctx.provider.importNode(
            {
              name: String(fd.get('name') || '').trim(),
              region: String(fd.get('region') || '自定义').trim(),
              uri: String(fd.get('uri') || '').trim()
            },
            { signal: scope.signal }
          );
          ctx.toast('节点已注册到单进程代理内核');
          ctx.drawer.close();
          onDone();
        } catch (err) {
          if (err.name !== 'AbortError') ctx.toast(err.message, 'error');
        }
      });
    }
  });
}

function openAddSubscriptionDrawer(ctx, onDone) {
  ctx.drawer.open({
    title: '添加订阅源',
    subtitle: '支持 URI 列表 / Base64 / Clash YAML',
    content:
      '<form class="stack set-card">' +
      '<label class="field"><span>订阅名称</span><span class="input-wrap"><input class="input" name="name" placeholder="例如 亚太主线" required></span></label>' +
      '<label class="field"><span>订阅链接（可选）</span><span class="input-wrap"><input class="input" name="url" placeholder="https://..."></span></label>' +
      '<label class="field"><span>节点内容（每行一个代理 URI）</span><textarea class="d-textarea" name="content" rows="4" placeholder="socks5://127.0.0.1:1080#HK-01"></textarea></label>' +
      '<button class="btn btn-primary" type="submit">保存订阅</button>' +
      '</form>',
    mount(root, scope) {
      scope.on(root.querySelector('form'), 'submit', async (e) => {
        e.preventDefault();
        const fd = new FormData(e.target);
        try {
          const res = await ctx.provider.addSubscription(
            {
              name: String(fd.get('name') || '').trim(),
              url: String(fd.get('url') || '').trim(),
              content: String(fd.get('content') || '').trim()
            },
            { signal: scope.signal }
          );
          ctx.toast(`订阅 ${res.name} 已添加（解析 ${res.node_count} 个节点）`);
          ctx.drawer.close();
          onDone();
        } catch (err) {
          if (err.name !== 'AbortError') ctx.toast(err.message, 'error');
        }
      });
    }
  });
}
