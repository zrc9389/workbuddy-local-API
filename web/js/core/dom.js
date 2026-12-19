import { icon } from './icons.js';

export const $ = (id) => document.getElementById(id);
export const esc = (value) => String(value ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
export const fmt = (value, decimals) => value == null || !Number.isFinite(Number(value)) ? '—' : Number(value).toLocaleString('en-US', decimals == null ? {} : {minimumFractionDigits:decimals,maximumFractionDigits:decimals});
export const list = (value) => Array.isArray(value) ? value : [];
export const pill = (text, tone = 's4') => `<span class="pill ${esc(tone)}">${esc(text)}</span>`;
export const accountStates = Object.freeze({
  healthy: ['正常', 's0'], banned: ['已封禁', 's1'], locked: ['令牌隔离', 's1'], disabled: ['已停用', 's4'],
  node_timeout: ['节点超时', 's1'], import_cooldown: ['导入冷却', 's5'], cooldown: ['限流冷却', 's2'], low_quota: ['低额保护', 's2']
});
export function accountStatus(account) {
  const flags = account.runtime_status || account;
  const state = Object.keys(accountStates).filter(k => k !== 'healthy').find(k => flags[k] === true) || account.display_status || account.status || 'healthy';
  return accountStates[state] ? state : 'unknown';
}
export const statusTag = account => {
  const state = accountStatus(account);
  const [name, tone] = accountStates[state] || ['未知状态', 's4'];
  return `<span class="pill ${tone} status-${esc(state)}">${name}</span>${account.force_enabled || account.credit_state?.force_enabled ? '<span class="pill s3 status-force_enabled">强制启用</span>' : ''}`;
};
export const empty = (title = '暂无数据', detail = '完成配置后，这里会显示真实运行数据。') => `<div class="empty-state"><span class="empty-icon">${icon('box',24)}</span><b>${esc(title)}</b><p>${esc(detail)}</p></div>`;
export const head = (title, actions = '', count) => `<div class="page-head"><h1>${esc(title)}${count == null ? '' : `<span class="count-chip">${fmt(count)}</span>`}</h1><div class="head-actions">${actions}</div></div>`;
export const refreshButton = '<button class="btn btn-refresh" data-action="refresh">'+icon('reset',14)+'<span>刷新</span></button>';
export const searchBox = (placeholder, value = '') => `<label class="search-box">${icon('find',14)}<input type="search" data-search placeholder="${esc(placeholder)}" aria-label="${esc(placeholder)}" value="${esc(value)}"></label>`;
export const segments = (items, active, key = 'filter') => `<div class="seg" role="group">${items.map(([v,n])=>`<button type="button" data-${key}="${esc(v)}" class="${String(v) === String(active) ? 'on' : ''}" aria-pressed="${String(v) === String(active)}">${esc(n)}</button>`).join('')}</div>`;
export const field = (label, name, value = '', type = 'text', extra = '') => `<label class="field"><span>${esc(label)}</span><input class="input" name="${esc(name)}" type="${type}" value="${esc(value)}" ${extra}></label>`;
export const kv = (label, value) => `<div class="kv-inline"><span>${esc(label)}</span><b>${esc(value ?? '—')}</b></div>`;
export const timeText = value => value ? new Date(value).toLocaleString('zh-CN',{hour12:false}) : '—';
export const duration = seconds => { const s=Math.max(0, Math.floor(Number(seconds)||0)); return `${String(Math.floor(s/86400)).padStart(2,'0')}d ${[Math.floor(s/3600)%24,Math.floor(s/60)%60,s%60].map(n=>String(n).padStart(2,'0')).join(':')}`; };
export const widthClass = value => `width-${Math.min(100,Math.max(0,Math.round(Number(value)||0)))}`;
export const toneClass = value => ({green:'tone-green',accent:'tone-green',sky:'tone-sky',violet:'tone-violet',amber:'tone-amber',warn:'tone-amber',red:'tone-red',err:'tone-red'}[value] || 'tone-primary');
export const meter = (value, tone = 'primary') => `<span class="data-meter ${toneClass(tone)}"><i class="${widthClass(value)}"></i></span>`;
export function safeUrl(value, protocols = ['https:','http:']) {
  try { const url=new URL(value, location.origin); return protocols.includes(url.protocol) ? url.href : ''; } catch { return ''; }
}

// Every page, drawer and transient render owns a scope. Disposal aborts pending
// requests as well as observers, timers, listeners and running animations.
export function createScope(parentSignal) {
  const controller = new AbortController();
  const cleanups = new Set();
  const scope = {
    signal: controller.signal,
    get active() { return !controller.signal.aborted; },
    add(fn) { if (scope.active) cleanups.add(fn); else fn(); return fn; },
    on(target, type, fn, options = {}) { target?.addEventListener(type,fn,{...options,signal:controller.signal}); return fn; },
    timeout(fn, ms) { const id=setTimeout(()=>{cleanups.delete(cancel); if(scope.active) fn();},ms); const cancel=()=>clearTimeout(id); scope.add(cancel); return id; },
    interval(fn, ms) { const id=setInterval(()=>{if(scope.active) fn();},ms); scope.add(()=>clearInterval(id)); return id; },
    child() { const child=createScope(controller.signal); scope.add(()=>child.dispose()); return child; },
    dispose() { if(!scope.active) return; controller.abort(); for(const fn of cleanups) {try{fn();}catch{ /* cleanup must finish */ }} cleanups.clear(); parentSignal?.removeEventListener('abort',onParent); }
  };
  const onParent=()=>scope.dispose();
  if(parentSignal?.aborted) scope.dispose(); else parentSignal?.addEventListener('abort',onParent,{once:true});
  return scope;
}
export function delegate(scope, root, type, selector, fn) {
  scope.on(root,type,e=>{const el=e.target.closest?.(selector); if(el && root.contains(el)) fn(e,el);});
}
export function hydrate(root) {
  root.querySelectorAll('[data-icon]').forEach(el=>{el.innerHTML=icon(el.dataset.icon);});
  root.querySelectorAll('[data-width]').forEach(el=>el.classList.add(widthClass(el.dataset.width)));
  root.querySelectorAll('[data-i]').forEach(el=>el.classList.add(`stagger-i${Math.min(12,Math.max(0,Number(el.dataset.i)||0))}`));
  root.querySelectorAll('.seg').forEach(seg=>{
    let thumb=seg.querySelector('.seg-thumb'); if(!thumb){thumb=document.createElement('i');thumb.className='seg-thumb';seg.prepend(thumb);}
    const on=seg.querySelector('button.on'); if(on){const from=thumb.getBoundingClientRect();const box=seg.getBoundingClientRect();const dx=on.getBoundingClientRect().left-box.left-2;thumb.animate([{width:`${from.width||on.offsetWidth}px`,transform:`translateX(${Math.max(0,from.left-box.left-2)}px)`},{width:`${on.offsetWidth}px`,transform:`translateX(${dx}px)`}],{duration:280,easing:'cubic-bezier(.22,1,.36,1)',fill:'forwards'});}
  });
}
export function renderError(root, error) {
  if(error?.name==='AbortError') return;
  root.innerHTML=`<div class="panel error-state">${empty(error?.status===409?'内容已被其他操作更新':'暂时无法读取数据',error?.status===409?'刷新后核对最新状态，再重试本次操作。':error?.message || '请检查服务连接。')}<button class="btn" data-action="refresh">${icon('reset')}重新读取</button></div>`;
}
export async function copyText(text) {
  if(!navigator.clipboard?.writeText) throw new Error('当前环境不支持安全剪贴板，请手动复制。');
  await navigator.clipboard.writeText(String(text));
}
