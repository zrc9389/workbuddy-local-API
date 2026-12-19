import { $ } from './dom.js';
import { icon } from './icons.js';
import { reducedMotion } from './motion.js';

export function createAuthGate({ provider, onAuthenticated, onLogout = () => {}, scope, toast = () => {} }) {
  const host = $('login-overlay');
  const getProvider = () => (typeof provider === 'function' ? provider() : provider);
  let busy = false;
  let request = null;
  let initialized = true;
  let locking = false;
  const setLocked = (locked) => {
    document.body.classList.toggle('console-locked', locked);
    $('sidebar').inert = locked;
    $('main').inert = locked;
  };

  function show(isInitialized = initialized) {
    initialized = isInitialized;
    request?.dispose();
    busy = false;
    setLocked(true);
    document.querySelectorAll('dialog[open]').forEach(dialog => dialog.close());
    host.classList.remove('splitting');
    host.setAttribute('aria-hidden', 'false');
    const hint = isInitialized
      ? '访问密钥仅提交到当前本地控制面，不经过任何外部服务。'
      : '首次启动：输入至少 6 位新密钥初始化并解锁';
    const btnText = isInitialized ? '解锁控制台' : '初始化并解锁';
    host.innerHTML =
      '<div class="login-shutter login-shutter-top" aria-hidden="true"></div>' +
      '<div class="login-shutter login-shutter-bot" aria-hidden="true"></div>' +
      '<div class="login-hud login-hud-top" aria-hidden="true"><span>WB-GW // <b>4.0.21</b></span><span>LOCAL GATEWAY</span></div>' +
      '<div class="login-hud login-hud-bot" aria-hidden="true"><span>LOCAL ACCESS CONTROL</span><span>RUST GATEWAY</span></div>' +
      `<form class="login-card" role="dialog" aria-modal="true" aria-labelledby="login-heading">` +
      '<div class="login-brand-center"><div class="login-kicker">Console Access Gate</div>' +
      `<div class="login-orb"><div class="brand-mark">${icon('brand', 22)}</div></div>` +
      `<h1 id="login-heading">${isInitialized ? '本地访问验证' : '初始化管理密钥'}</h1>` +
      `<p id="login-hint">${hint}</p></div>` +
      `<div class="login-key-dots" aria-hidden="true">${Array.from({ length: 6 }, () => '<span class="lk-slot"></span>').join('')}</div>` +
      `<label class="field"><span>访问密钥</span><span class="input-wrap"><input name="password" type="password" ${isInitialized ? '' : 'minlength="6"'} autocomplete="${isInitialized ? 'current-password' : 'new-password'}" aria-describedby="login-hint login-status" placeholder="输入访问密钥" required autofocus></span></label>` +
      `<button class="btn btn-primary" type="submit">${btnText}</button>` +
      '<div class="login-status-bar"><span id="login-status" role="status">等待验证</span><span class="mono">LOCAL ONLY</span></div>' +
      `</form>`;
    host.classList.add('open');
    requestAnimationFrame(() => {
      const input = host.querySelector('input[name="password"]');
      input?.focus();
    });
  }

  function hide() {
    host.classList.remove('open', 'splitting');
    setLocked(false);
    $('page')?.focus({ preventScroll: true });
    host.setAttribute('aria-hidden', 'true');
    host.replaceChildren();
  }

  async function lock() {
    if (locking) return;
    locking = true;
    onLogout();
    show(true);
    try {
      await getProvider().logout({ signal: scope.signal });
    } catch {
      // Ignore logout network error during forced lock.
    } finally {
      locking = false;
    }
  }

  host.addEventListener(
    'input',
    (e) => {
      if (e.target.name === 'password') {
        host
          .querySelectorAll('.lk-slot')
          .forEach((n, i) => n.classList.toggle('lit', i < Math.min(6, e.target.value.length)));
      }
    },
    { signal: scope.signal }
  );

  host.addEventListener(
    'submit',
    async (e) => {
      e.preventDefault();
      if (busy) return;
      const form = e.target;
      const password = String(new FormData(form).get('password') || '');
      const btn = form.querySelector('button[type="submit"]');
      if (locking) { host.querySelector('#login-status').textContent = '正在退出上一会话，请稍后重试'; return; }
      if (!password || (!initialized && password.length < 6)) {
        host.querySelector('#login-status').textContent = initialized ? '请输入访问密钥' : '新密钥至少需要 6 位';
        form.querySelector('.input-wrap input')?.focus();
        return;
      }
      busy = true;
      const attempt = scope.child();
      request = attempt;
      const status = host.querySelector('#login-status');
      status.textContent = '正在验证…';
      if (btn) btn.disabled = true;
      try {
        const session = await getProvider().login({ password }, { signal: attempt.signal });
        if (attempt.active) {
          initialized = true;
          await onAuthenticated(session);
          if (!attempt.active) return;
          if (!reducedMotion()) {
            host.classList.add('splitting');
            form.classList.add('unlocked');
            await new Promise(resolve => {
              const timer = setTimeout(resolve, 740);
              attempt.add(() => { clearTimeout(timer); resolve(); });
            });
          }
          if (attempt.active) hide();
        }
      } catch (x) {
        if (attempt.active && x.name !== 'AbortError') {
          status.textContent = x.message || '认证失败，请重试';
          toast(x.message || '认证失败', 'error');
        }
      } finally {
        attempt.dispose();
        if (request === attempt) { request = null; busy = false; }
        if (btn && btn.isConnected) btn.disabled = false;
      }
    },
    { signal: scope.signal }
  );

  scope.on($('logout'), 'click', lock);
  scope.on(document, 'keydown', e => {
    if (!host.classList.contains('open')) return;
    if (e.key === 'Escape') e.preventDefault();
    if (e.key !== 'Tab') return;
    const input = host.querySelector('input[name="password"]');
    const submit = host.querySelector('button[type="submit"]');
    if (submit?.disabled) { e.preventDefault(); input?.focus(); return; }
    if (e.shiftKey && document.activeElement === input) { e.preventDefault(); submit?.focus(); }
    else if (!e.shiftKey && document.activeElement === submit) { e.preventDefault(); input?.focus(); }
  });
  scope.add(() => request?.dispose());

  return {
    show,
    hide,
    lock,
    async init() {
      try {
        const s = await getProvider().getSession({ signal: scope.signal });
        if (s.authenticated) {
          initialized = true;
          await onAuthenticated(s);
          hide();
        } else {
          show(s.initialized !== false);
        }
      } catch (x) {
        show(true);
        if (x.name !== 'AbortError') toast(x.message || '无法连接本地控制面', 'error');
      }
    }
  };
}
