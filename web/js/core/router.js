import { $ , esc, createScope, delegate } from './dom.js';
import { icon } from './icons.js';
import { destroyCharts } from './charts.js';

export const ROUTES=Object.freeze([
  {id:'overview',label:'概览',group:'运行',icon:'overview',load:()=>import('../pages/overview.js')},
  {id:'tasks',label:'任务管理',group:'运行',icon:'tasks',load:()=>import('../pages/tasks.js')},
  {id:'people',label:'账号池',group:'网关',icon:'people',load:()=>import('../pages/accounts.js')},
  {id:'exit',label:'账号出口',group:'网关',icon:'exit',load:()=>import('../pages/exit.js')},
  {id:'box',label:'模型查看',group:'网关',icon:'box',load:()=>import('../pages/models.js')},
  {id:'pie',label:'积分构成',group:'网关',icon:'pie',load:()=>import('../pages/points.js')},
  {id:'bar',label:'积分用量',group:'观测',icon:'bar',load:()=>import('../pages/usage.js')},
  {id:'logs',label:'日志记录',group:'观测',icon:'logs',load:()=>import('../pages/logs.js')},
  {id:'settings',label:'系统设置',group:'控制',icon:'settings',load:()=>import('../pages/settings.js')},
  {id:'plugin',label:'插件',group:'控制',icon:'plugin',load:()=>import('../pages/plugin.js')},
  {id:'version',label:'版本管理',group:'控制',icon:'version',load:()=>import('../pages/version.js')}
]);

export function createRouter({root,provider:initialProvider,store,drawer,preferences,toast,appScope,onNavigate=()=>{},onPageMounted=()=>{}}) {
  let provider=initialProvider;
  const routes=ROUTES;const routeScope=appScope.child();let pageScope=null;let current='overview';let slider=null;let options={};
  const menu=$('menu');
  function buildNav(){
    menu.innerHTML='<i class="nav-slider" aria-hidden="true"></i>'+['运行','网关','观测','控制'].map(group=>`<section><h3>${group}</h3>${routes.filter(r=>r.group===group).map(r=>`<button class="navitem" data-route="${r.id}" aria-current="false">${icon(r.icon)}<span>${r.label}</span></button>`).join('')}</section>`).join('');
    slider=menu.querySelector('.nav-slider');
  }
  function selectNav(id,animate=true){
    const button=menu.querySelector(`[data-route="${id}"]`);if(!button)return;
    menu.querySelectorAll('.navitem').forEach(el=>{const active=el===button;el.classList.toggle('active',active);el.setAttribute('aria-current',active?'page':'false');});
    if(slider){const from=slider.getBoundingClientRect(),to=button.getBoundingClientRect();const parent=menu.getBoundingClientRect();slider.animate([{transform:`translateY(${from.height?from.top-parent.top:to.top-parent.top}px)`,height:`${from.height||to.height}px`,opacity:from.height?1:0},{transform:`translateY(${to.top-parent.top}px)`,height:`${to.height}px`,opacity:1}],{duration:animate?320:0,easing:'cubic-bezier(.22,1,.36,1)',fill:'forwards'});}
  }
  async function navigate(id,{replace=false,...opts}={}){
    if(document.body.classList.contains('console-locked') && !opts.authenticated)return false;
    const route=routes.find(r=>r.id===id);if(!route)return false;
    if(pageScope){pageScope.dispose();destroyCharts(root);pageScope=null;}
    drawer.close();current=id;options=opts;
    $('crumb-group').textContent=route.group;$('crumb-page').textContent=route.label;
    root.classList.remove('entering');root.replaceChildren();root.className='view active';root.id='page';root.tabIndex=-1;
    selectNav(id,true);onNavigate(id);
    if(location.hash!==`#${id}`){const url=new URL(location.href);url.hash=id;history[replace?'replaceState':'pushState']({page:id},'',url);}
    const scope=appScope.child();pageScope=scope;
    try {
      const module=await route.load();if(!scope.active)return false;
      if(id==='plugin') { // Strictly blank: do not issue any request or provider call.
        module.mount({root,scope});
      } else {
        await module.mount({root,scope,provider,store,drawer,toast,navigate,preferences,options,onPageMounted});
      }
      if(!scope.active)return false;root.classList.add('entering');root.focus({preventScroll:true});onPageMounted(id,root,scope);
    } catch(error){if(error.name!=='AbortError'){const {renderError}=await import('./dom.js');renderError(root,error);}}
    return true;
  }
  buildNav();
  delegate(routeScope,menu,'click','[data-route]',(_,el)=>navigate(el.dataset.route));
  routeScope.on(window,'popstate',()=>navigate(location.hash.slice(1)||'overview',{replace:true}));
  routeScope.on($('fold-menu'),'click',()=>{preferences.set('fold',!preferences.get('fold'));document.body.classList.toggle('fold',preferences.get('fold'));});
  routeScope.on($('open-menu'),'click',()=>document.body.classList.add('menu-open'));
  routeScope.on($('veil'),'click',()=>document.body.classList.remove('menu-open'));
  routeScope.add(preferences.subscribe(key=>{if(key==='fold')document.body.classList.toggle('fold',preferences.get('fold'));}));
  document.body.classList.toggle('fold',preferences.get('fold'));
  return {navigate,setProvider(next){provider=next;},suspend(){pageScope?.dispose();pageScope=null;destroyCharts(root);root.replaceChildren();},close(){pageScope?.dispose();destroyCharts(root);routeScope.dispose();},get current(){return current;},get scope(){return pageScope;}};
}
