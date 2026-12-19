import { $, esc, createScope, renderError, empty, delegate, kv, fmt } from '../core/dom.js';
import { enhance, action, bindHolds, holdButton, refreshFx } from '../core/motion.js';
import { destroyCharts } from '../core/charts.js';

export function createPage(ctx,{key,load,render,autoLoad=true}) {
  let data=null,renderScope=null,requestScope=null;let sequence=0;
  const page={
    get data(){return data;},get scope(){return renderScope;},
    paint(){if(!ctx.scope.active || data==null)return;renderScope?.dispose();destroyCharts(ctx.root);renderScope=ctx.scope.child();render(data,renderScope,page);enhance(ctx.root,renderScope);},
    async refresh(button){
      const generation=++sequence;requestScope?.dispose();requestScope=ctx.scope.child();
      if(button){button.disabled=true;button.classList.add('spinning');}
      else if(data==null)ctx.root.innerHTML='<div class="loading-state" role="status"><i class="spin-ring"></i>正在读取本地快照</div>';
      try{
        const value=await ctx.store.read(typeof key==='function'?key():key,()=>load({signal:requestScope.signal}));
        if(!ctx.scope.active || generation!==sequence || value==null)return;
        data=value;page.paint();refreshFx(ctx.root,renderScope);$('last-updated').textContent=new Date().toLocaleTimeString('zh-CN',{hour12:false});
      }catch(error){if(error.name!=='AbortError' && ctx.scope.active && generation===sequence){renderScope?.dispose();renderError(ctx.root,error);}}
      finally{button?.classList.remove('spinning');if(button)button.disabled=false;}
    }
  };
  delegate(ctx.scope,ctx.root,'click','[data-action="refresh"]',(_,button)=>page.refresh(button));
  ctx.scope.add(()=>{requestScope?.dispose();renderScope?.dispose();destroyCharts(ctx.root);});
  if(autoLoad) queueMicrotask(()=>{if(ctx.scope.active)page.refresh();});
  return page;
}
export function openDataDrawer(ctx,{title,subtitle,mark,load,render,mode='push',footer=''}) {
  const entry={title,subtitle,mark,footer,content:'<div class="loading-state"><i class="spin-ring"></i>正在读取</div>',mount(root,scope){
    (async()=>{try{const data=await load(scope.signal);if(!scope.active)return;render(data,root,scope);enhance(root,scope);}catch(error){if(scope.active && error.name!=='AbortError')renderError(root,error);}})();
  }};
  ctx.drawer[mode==='replace'?'replace':mode==='open'?'open':'push'](entry);
}
export const summaryCards = rows => `<div class="health-strip">${rows.map(([label,value,detail])=>`<article class="health-box"><span class="health-box-top">${esc(label)}</span><strong>${esc(value??'—')}</strong><small>${esc(detail||'')}</small></article>`).join('')}</div>`;
export const drawerStats = rows => `<div class="drawer-stats">${rows.map(([label,value])=>`<div class="drawer-stat"><span>${esc(label)}</span><b>${esc(value??'—')}</b></div>`).join('')}</div>`;
export const detailJSON = value => `<pre class="json-view">${esc(JSON.stringify(value,null,2))}</pre>`;
export const notice = text => `<p class="collection-note">${esc(text)}</p>`;
export async function mutate(ctx,key,writer,invalidate=[],explicitRevision=undefined) {
  if(explicitRevision!==undefined) {
    ctx.store.guard.invalidate(key);
    invalidate.forEach(k=>ctx.store.guard.invalidate(k));
    const result=await writer({signal:ctx.scope.signal,expectedRevision:explicitRevision});
    invalidate.forEach(k=>ctx.store.clear && ctx.store.set(k,undefined));
    return result;
  }
  return ctx.store.mutate(key,revision=>writer({signal:ctx.scope.signal,expectedRevision:revision}),invalidate);
}
export function bindDrawerHolds(ctx,root,scope,actions){bindHolds(root,scope,actions,ctx.toast);}
export { action, holdButton, bindHolds, empty, kv, fmt };
