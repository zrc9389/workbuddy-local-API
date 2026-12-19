import { createProvider,providerForSession } from './api/index.js';
import { $,createScope,hydrate,esc } from './core/dom.js';
import { icon } from './core/icons.js';
import { createRouter,ROUTES } from './core/router.js';
import { createDrawer } from './core/drawer.js';
import { createCommandPalette } from './core/cmdk.js';
import { createSonner,initMotion } from './core/motion.js';
import { createAppStore } from './store/app-store.js';
import { createPreferences } from './store/preferences.js';
import { createAuthGate } from './core/auth-gate.js';

async function boot() {
const scope=createScope();
try {
const store=createAppStore();const preferences=createPreferences();const toast=createSonner(scope);let provider=await createProvider();
hydrate(document.body);
const foldBtn=$('fold-menu');if(foldBtn)foldBtn.innerHTML=icon('side',15);
const openBtn=$('open-menu');if(openBtn)openBtn.innerHTML=icon('menu',15);
const drawer=createDrawer($('drawer'),scope);const router=createRouter({root:$('page'),provider,store,drawer,preferences,toast,appScope:scope,onNavigate:()=>document.body.classList.remove('menu-open')});
createCommandPalette({dialog:$('cmdk'),routes:ROUTES,navigate:router.navigate,store,scope});initMotion(scope);
let unauthController=null;
function bindUnauthorized(){
  unauthController?.abort();unauthController=new AbortController();
  provider.events?.addEventListener('unauthorized',()=>{
    if(!document.body.classList.contains('console-locked')) auth.lock();
  },{signal:unauthController.signal});
}
const auth=createAuthGate({
  provider:()=>provider,
  scope,toast,
  onAuthenticated:async session=>{
    provider=await providerForSession(provider,session);
    router.setProvider(provider);
    bindUnauthorized();
    document.body.classList.toggle('demo-mode',provider.mode==='demo');
    $('mode-badge').textContent=provider.mode.toUpperCase();
    $('connection-label').textContent=provider.mode==='demo'?'演示数据':'本地实机连接';
    $('side-version').textContent=session.version?'v'+session.version:'v4.0';
    const route=location.hash.slice(1);
    await router.navigate(ROUTES.some(r=>r.id===route)?route:'overview',{replace:true,authenticated:true});
  },
  onLogout:()=>{router.suspend();drawer.close();store.clear();}
});
bindUnauthorized();
scope.add(()=>{unauthController?.abort();router.close();drawer.close();provider.dispose();});
await auth.init();
} catch (error) { scope.dispose(); throw error; }
}

boot().catch(error => {
  document.body.classList.remove('console-locked');
  $('main').inert = false; $('sidebar').inert = false;
  const overlay = $('login-overlay');
  overlay.classList.remove('open', 'splitting');
  overlay.setAttribute('aria-hidden', 'true');
  overlay.replaceChildren();
  $('page').innerHTML = `<section class="panel error-state" role="alert"><div class="empty-state"><b>控制台启动失败</b><p>${esc(error.message || '请检查本地服务连接后重试。')}</p></div><button class="btn btn-primary" type="button" data-retry-boot>重新启动控制台</button></section>`;
  $('page').querySelector('[data-retry-boot]').addEventListener('click', () => location.reload());
});
