import { $, esc, createScope, delegate } from './dom.js';
import { icon } from './icons.js';

export function createDrawer(dialog,appScope) {
  const stack=[];let contentScope=null;let opener=null;let closeTimer=null;
  function render(entry,animation='') {
    contentScope?.dispose();contentScope=appScope.child();
    const nested=stack.length>1;
    dialog.innerHTML=`<header class="drawer-head"><div class="drawer-head-left"><span class="d-avatar">${entry.mark || icon('box',16)}</span><div><h2 id="drawer-title">${esc(entry.title)}</h2><p class="drawer-sub">${esc(entry.subtitle||'工作台')}</p></div></div><div class="drawer-head-actions">${nested?'<button class="btn-icon" data-drawer-back aria-label="返回上层">'+icon('back')+'</button>':''}<button class="btn-icon" data-drawer-close aria-label="关闭抽屉">${icon('close')}</button></div></header><div class="drawer-scroll ${animation}" data-drawer-content></div>${entry.footer?`<footer class="drawer-foot">${entry.footer}</footer>`:''}`;
    dialog.querySelector('[data-drawer-content]').innerHTML=entry.content||'';
    delegate(contentScope,dialog,'click','[data-drawer-close]',()=>close());
    delegate(contentScope,dialog,'click','[data-drawer-back]',()=>pop());
    entry.mount?.(dialog.querySelector('[data-drawer-content]'),contentScope);
  }
  function open(entry) {
    clearTimeout(closeTimer);dialog.classList.remove('closing');
    if(!dialog.open){opener=document.activeElement;stack.splice(0,stack.length,entry);dialog.showModal();render(entry);}
    else {stack.push(entry);render(entry,'push-in');}
    dialog.classList.remove('closing');
  }
  function push(entry){if(!dialog.open || !stack.length)return open(entry);stack.push(entry);render(entry,'push-in');}
  function replace(entry){if(!dialog.open || !stack.length)return open(entry);stack[stack.length-1]=entry;render(entry,'tab-morph');}
  function pop(){if(stack.length<=1)return close();stack.pop();render(stack.at(-1),'pop-in');}
  function close() {
    if(!dialog.open)return;
    contentScope?.dispose();contentScope=null;stack.length=0;dialog.classList.add('closing');
    const finish=()=>{if(dialog.open)dialog.close();dialog.classList.remove('closing');dialog.replaceChildren();opener?.focus?.();opener=null;};
    clearTimeout(closeTimer);closeTimer=setTimeout(finish,220);
  }
  const scope=appScope.child();
  scope.on(dialog,'click',e=>{if(e.target===dialog)close();});
  scope.on(dialog,'close',()=>{contentScope?.dispose();contentScope=null;stack.length=0;dialog.classList.remove('closing');});
  scope.on(document,'keydown',e=>{if(dialog.open&&e.key==='Escape'&&stack.length>1){e.preventDefault();pop();}});
  scope.add(()=>{clearTimeout(closeTimer);contentScope?.dispose();if(dialog.open)dialog.close();});
  return {open,push,replace,pop,close,get depth(){return stack.length;},get current(){return stack.at(-1)||null;}};
}
