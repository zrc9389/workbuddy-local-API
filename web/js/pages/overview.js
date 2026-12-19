import { createPage, notice } from './shared.js';
import { esc, fmt, empty, head, refreshButton, duration } from '../core/dom.js';
import { mountDual, mountLine } from '../core/charts.js';

export function mount(ctx) {
  return createPage(ctx, {
    key: 'overview',
    load: (o) => ctx.provider.getOverview(o),
    render(d, s) {
      const u = d.usage || {};
      const tel = d.telemetry || {};
      const rssText = tel.rss_mb != null ? `${fmt(tel.rss_mb, 2)} MB` : '—';
      const cpuText = tel.cpu_percent != null ? `${fmt(tel.cpu_percent, 1)}%` : '—';
      const diskText = tel.disk_guard_ok === false ? '空间告警' : '正常';
      const upstreamText = `${fmt(d.upstream_calls_triggered ?? 0)} 次`;

      ctx.root.innerHTML =
        head('运行概览', refreshButton) +
        '<div class="kpi-grid">' +
        [
          ['账号总数', fmt(d.total_accounts)],
          ['可用账号', fmt(d.available_accounts)],
          ['24h 请求', fmt(d.requests_24h)],
          ['Rust 进程内存', rssText]
        ]
          .map(
            ([label, val]) =>
              `<article class="kpi-card"><div class="kpi-top"><span class="kpi-label">${esc(label)}</span></div><b class="kpi-val">${esc(val)}</b></article>`
          )
          .join('') +
        '</div>' +
        '<div class="ov-row-2">' +
        '<section class="panel route-hero"><div class="route-header"><div class="route-title-wrap"><h2>实时路由事件流</h2></div></div><div data-stream class="stream-feed">' +
        empty('等待路由事件', '实时推理请求经过网关时立即推送，无事件时零轮询待机。') +
        '</div></section>' +
        '<section class="panel chart-card"><div class="card-head"><h2>运行态与零上游保护</h2></div><div class="health-strip">' +
        [
          ['账号总额度', fmt(d.credits)],
          ['今日奖励', fmt(d.today_bonus)],
          ['CPU / 活跃流', `${cpuText} · ${fmt(tel.active_streams ?? 0)}`],
          ['磁盘保护 / 面板上游', `${diskText} · ${upstreamText}`],
          ['连续运行时长', duration(d.uptime_seconds ?? 0)],
          ['成功请求 / 24H', fmt(d.success_24h)]
        ]
          .map(([k, v]) => `<div class="health-box"><span>${esc(k)}</span><b>${esc(v)}</b></div>`)
          .join('') +
        '</div></section>' +
        '</div>' +
        '<div class="ov-row-2">' +
        '<section class="panel chart-card"><div class="card-head"><h2>CPU、内存与上下行采样</h2></div><div data-host class="svg-box mini-chart"></div></section>' +
        '<section class="panel chart-card"><div class="card-head"><h2>请求量分布 · 24H</h2></div><div data-usage class="svg-box mini-chart"></div></section>' +
        '</div>';

      mountDual(
        ctx.root.querySelector('[data-host]'),
        [
          { values: d.host?.cpu || [], color: '#3fb97a' },
          { values: d.host?.mem || [], color: '#6b9bd2' },
          { values: d.host?.up || [], color: '#d99b38' },
          { values: d.host?.down || [], color: '#b77ddd' }
        ],
        s
      );
      mountLine(
        ctx.root.querySelector('[data-usage]'),
        { values: u['24H']?.trend || [], labels: u['24H']?.labels || [], zero: true },
        s
      );

      if (ctx.provider.capabilities.routingStream) {
        const streamHost = ctx.root.querySelector('[data-stream]');
        streamHost.innerHTML = notice('已订阅实时脱敏路由流（SSE），等待请求到达。');
        const rows = [];
        const ac = new AbortController();
        const close = ctx.provider.subscribeRouting(
          (e) => {
            if (!s.active) return;
            rows.unshift(e);
            if (rows.length > 6) rows.pop();
            streamHost.innerHTML = rows
              .map(
                (r) =>
                  `<div class="stream-row"><time>${esc(new Date(r.time || Date.now()).toLocaleTimeString('zh-CN', { hour12: false }))}</time><b class="stream-proto">${esc(r.protocol)}</b><span>${esc(r.model)}</span><span>${esc(r.account || r.uid)}</span><span class="hide-md">${esc(r.node || '—')}</span><strong>${fmt(r.ttft_ms)} ms</strong></div>`
              )
              .join('');
          },
          { signal: ac.signal }
        );
        s.add(() => {
          ac.abort();
          close?.();
        });
      }
    }
  });
}

export function refresh() {}
export function unmount() {}
