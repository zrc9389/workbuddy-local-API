import { createPage, mutate } from './shared.js';
import { esc, head, refreshButton, delegate, timeText, empty, pill, hydrate } from '../core/dom.js';

export function mount(ctx) {
  let activeTab = 'general';
  let pairingState = null;
  let pairingRequest = 0;
  const numericFields = ['threshold', 'refreshHours', 'maxBodyMb', 'maxConcurrent', 'minDiskFreeGb', 'queueTimeoutSec'];

  const page = createPage(ctx, {
    key: 'settings',
    load: (o) => ctx.provider.getSettings(o),
    render(d) {
      ctx.root.innerHTML =
        head('系统设置', refreshButton) +
        `<div class="seg">` +
        `<button type="button" class="${activeTab === 'general' ? 'on' : ''}" data-tab="general">常规设置</button>` +
        `<button type="button" class="${activeTab === 'pairing' ? 'on' : ''}" data-tab="pairing">移动配对 (TLS 1.3 / WBS2)</button>` +
        `</div>` +
        `<section class="settings-stack" data-general ${activeTab !== 'general' ? 'hidden' : ''}><section class="panel set-card"><div class="set-card-head"><div><h2>网关运行参数</h2><p>修改后保存；版本冲突时刷新并核对最新设置。</p></div></div><div class="form-grid">` +
        [
          ['threshold', '积分低额保护阈值'],
          ['refreshHours', '刷新间隔（小时）'],
          ['maxBodyMb', '大请求上限 (MB)'],
          ['maxConcurrent', '推理最大并发数'],
          ['minDiskFreeGb', '最低磁盘余量 (GB)'],
          ['queueTimeoutSec', '推理队列超时（秒）']
        ]
          .map(
            ([name, label]) =>
              `<label class="field"><span class="field-label">${esc(label)}</span><span class="input-wrap"><input name="${name}" type="number" min="0" step="any" required value="${esc(d[name] ?? '')}"></span></label>`
          )
          .join('') +
        `</div><div class="set-foot-bar"><span class="muted mono">Revision ${esc(d.revision)}</span><button type="button" class="btn btn-primary" data-save>保存设置</button></div></section>` +
        `<form data-password class="panel set-card"><div class="set-card-head"><h2>访问安全</h2></div><label class="field"><span class="field-label">新管理密码（至少 6 位）</span><span class="input-wrap"><input type="password" name="new_password" autocomplete="new-password" minlength="6" required></span></label><div class="head-actions"><button class="btn" type="submit">修改管理密码</button></div></form>` +
        `</section>` +
        `<section class="settings-stack" data-pairing ${activeTab !== 'pairing' ? 'hidden' : ''}>` +
        `<div class="head-actions">` +
        `<button type="button" class="btn btn-primary" data-code>生成 60s WBS2 配对码</button>` +
        `<button type="button" class="btn" data-rotate>热轮换 TLS 1.3 SPKI</button>` +
        `<button type="button" class="btn" data-pair>刷新配对状态</button>` +
        `</div>` +
        `<div data-pair-result class="settings-stack"></div>` +
        `</section>`;

      if (activeTab === 'pairing') {
        loadPairing();
      }
    }
  });

  function renderPairing(p) {
    if (!ctx.scope.active) return;
    const box = ctx.root.querySelector('[data-pair-result]');
    if (!box || !p) return;
    pairingState = p;
    const devices = p.devices || [];
    const remaining = Math.max(0, Math.ceil((Date.parse(p.expires_at) - Date.now()) / 1000)) || 0;
    const code = remaining && /^\d{6}$/.test(String(p.pair_code)) ? String(p.pair_code) : '——————';
    box.innerHTML =
      '<div class="pair-grid"><section class="panel set-card"><div class="set-card-head"><h2>WBS2 配对码</h2><span class="muted mono" data-code-expiry></span></div>' +
      `<div class="otp-row" aria-label="配对码">${[...code].map(digit => `<span class="otp-box">${esc(digit)}</span>`).join('')}</div><p class="collection-note">在客户端输入六位配对码，有效期 60 秒。</p></section>` +
      `<section class="panel set-card"><div class="set-card-head"><h2>TLS 1.3 身份指纹</h2></div><div class="spki-box">${esc(p.spki || '尚未生成')}</div><p class="collection-note">SPKI SHA-256 · 热轮换后请核对客户端信任。</p></section></div>` +
      '<div class="health-strip">' +
      [
        ['移动端地址', p.endpoint || p.auto_endpoint || '—'],
        ['已配对设备数', `${devices.length} 台`]
      ]
        .map(([k, v]) => `<div class="health-box"><span>${esc(k)}</span><b class="mono">${esc(v)}</b></div>`)
        .join('') +
      '</div>' +
      (devices.length
        ? '<section class="panel"><div class="panel-head"><h2>已配对设备</h2></div><div class="table-wrap"><table class="data-table"><thead><tr><th>设备</th><th>平台</th><th>脱敏 IP</th><th>最近活跃</th><th>操作</th></tr></thead><tbody>' +
          devices
            .map(
              (dev) =>
                `<tr><td><b>${esc(dev.name)}</b> <small class="muted mono">${esc(dev.id)}</small></td><td>${pill(dev.platform || 'Android', 's3')}</td><td class="mono">${esc(dev.masked_ip)}</td><td>${esc(timeText(dev.last_seen))}</td><td><button type="button" class="btn btn-sm" data-revoke="${esc(dev.id)}">吊销设备</button></td></tr>`
            )
            .join('') +
          '</tbody></table></div></section>'
        : empty('暂无已配对 Android 设备', '点击“生成 60s WBS2 配对码”后在客户端完成 NIST P-256 SPAKE2 握手。'));
    updateExpiry();
  }

  function updateExpiry() {
    const label = ctx.root.querySelector('[data-code-expiry]');
    if (!label || !pairingState) return;
    const seconds = Math.max(0, Math.ceil((Date.parse(pairingState.expires_at) - Date.now()) / 1000)) || 0;
    label.textContent = seconds ? `${seconds}s 后过期` : '已过期，请生成新配对码';
    if (!seconds) ctx.root.querySelectorAll('.otp-box').forEach(box => { box.textContent = '—'; });
  }
  ctx.scope.interval(updateExpiry, 1000);

  async function loadPairing() {
    const generation = ++pairingRequest;
    try {
      const p = await ctx.provider.getPairing({ signal: ctx.scope.signal });
      if (ctx.scope.active && generation === pairingRequest) renderPairing(p);
    } catch (x) {
      if (x.name !== 'AbortError') ctx.toast(x.message, 'error');
    }
  }

  delegate(ctx.scope, ctx.root, 'click', '[data-tab]', (_, b) => {
    activeTab = b.dataset.tab;
    ctx.root.querySelectorAll('[data-tab]').forEach((el) => el.classList.toggle('on', el.dataset.tab === activeTab));
    ctx.root.querySelector('[data-general]').hidden = activeTab !== 'general';
    ctx.root.querySelector('[data-pairing]').hidden = activeTab !== 'pairing';
    if (activeTab === 'pairing') loadPairing();
    hydrate(ctx.root);
  });

  delegate(ctx.scope, ctx.root, 'click', '[data-save]', async (_, button) => {
    if (button.disabled) return;
    const inputs = numericFields.map(name => ctx.root.querySelector(`[data-general] input[name="${name}"]`));
    if (inputs.some(input => !input.reportValidity())) return;
    const body = Object.fromEntries(
      inputs.map((x) => [x.name, Number(x.value)])
    );
    button.disabled = true;
    try {
      await mutate(ctx, 'settings', (o) => ctx.provider.updateSettings(body, o), [], page.data?.revision);
      ctx.toast('系统设置已持久化');
      page.refresh();
    } catch (x) {
      if (x.name !== 'AbortError') ctx.toast(x.status === 409 ? '设置已被其他操作更新，请刷新并核对后保存。' : x.message, 'error');
    } finally {
      button.disabled = false;
    }
  });

  delegate(ctx.scope, ctx.root, 'submit', '[data-password]', async (e) => {
    e.preventDefault();
    try {
      await ctx.provider.changePassword(Object.fromEntries(new FormData(e.target)), { signal: ctx.scope.signal });
      e.target.reset();
      ctx.toast('管理密码已更新');
    } catch (x) {
      if (x.name !== 'AbortError') ctx.toast(x.message, 'error');
    }
  });

  delegate(ctx.scope, ctx.root, 'click', '[data-code]', async () => {
    ++pairingRequest;
    try {
      const p = await ctx.provider.createPairingCode({ signal: ctx.scope.signal });
      renderPairing(p);
      ctx.toast(`已开启 60 秒配对窗口：${p.pair_code}`);
    } catch (x) {
      if (x.name !== 'AbortError') ctx.toast(x.message, 'error');
    }
  });

  delegate(ctx.scope, ctx.root, 'click', '[data-pair]', loadPairing);

  delegate(ctx.scope, ctx.root, 'click', '[data-rotate]', async () => {
    ++pairingRequest;
    try {
      const p = await ctx.provider.rotateSPKI({ signal: ctx.scope.signal });
      renderPairing(p);
      ctx.toast('TLS 1.3 证书与 SPKI 指纹已热轮换（无需重启服务）');
    } catch (x) {
      if (x.name !== 'AbortError') ctx.toast(x.message, 'error');
    }
  });

  delegate(ctx.scope, ctx.root, 'click', '[data-revoke]', async (_, b) => {
    ++pairingRequest;
    try {
      const p = await ctx.provider.revokeDevice(b.dataset.revoke, {
        signal: ctx.scope.signal,
        expectedRevision: pairingState?.revision
      });
      renderPairing(p);
      ctx.toast('设备令牌已吊销并实时切断 SSE 通道');
    } catch (x) {
      if (x.name !== 'AbortError') ctx.toast(x.message, 'error');
    }
  });

  return page;
}

export function refresh() {}
export function unmount() {}
