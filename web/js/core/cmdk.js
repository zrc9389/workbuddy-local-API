import { $ , esc, createScope, delegate } from './dom.js';
import { icon } from './icons.js';

export function createCommandPalette({dialog,routes,navigate,store,scope:parentScope}) {
  const scope=parentScope.child();let active=0;let entries=[];
  const input=document.createElement('input');input.id='cmdk-input';input.type='search';input.placeholder='搜索页面、账号、模型或节点…';input.autocomplete='off';input.setAttribute('aria-label','搜索页面、账号、模型或节点');
  dialog.innerHTML=`<div class="cmd-input-row"><span class="muted">${icon('find')}</span></div><div class="cmd-list" id="cmdk-list" role="listbox"></div>`;dialog.querySelector('.cmd-input-row').append(input);
  const list=dialog.querySelector('#cmdk-list');
  function searchable(){
    const base=routes.map(r=>({type:'page',id:r.id,label:r.label,group:r.group,run:()=>navigate(r.id)}));
    const accounts=store.get('accounts')?.accounts||store.get('accounts')||[];
    for(const a of Array.isArray(accounts)?accounts:[])base.push({type:'account',id:a.uid,label:a.name||a.uid,group:'账号',run:()=>navigate('people',{detail:a.uid})});
    const models=store.get('models')?.models||[];
    for(const m of Array.isArray(models)?models:[])base.push({type:'model',id:m.id,label:m.name||m.id,group:'模型',run:()=>navigate('box',{detail:m.id})});
    return base;
  }
  function render(query=''){
    const q=query.trim().toLocaleLowerCase();entries=searchable().filter(x=>!q||`${x.label} ${x.group} ${x.id}`.toLocaleLowerCase().includes(q));active=Math.min(active,Math.max(0,entries.length-1));
    list.innerHTML=entries.length?entries.map((x,i)=>`<button role="option" aria-selected="${i===active}" class="cmd-item ${i===active?'active':''}" data-cmd-index="${i}"><span><b>${esc(x.label)}</b><small>${esc(x.group)}</small></span><kbd class="kbd">Enter</kbd></button>`).join(''):'<div class="cmd-empty">没有匹配结果</div>';
  }
  function open(){if(document.body.classList.contains('console-locked'))return;render('');dialog.showModal();input.value='';input.focus();}
  function close(){if(dialog.open)dialog.close();}
  function choose(index=active){const item=entries[index];if(!item)return;close();item.run();}
  scope.on(input,'input',()=>{active=0;render(input.value);});
  scope.on(input,'keydown',e=>{if(e.key==='ArrowDown'||e.key==='ArrowUp'){e.preventDefault();active=(active+(e.key==='ArrowDown'?1:-1)+entries.length)%Math.max(1,entries.length);render(input.value);list.querySelector(`[data-cmd-index="${active}"]`)?.scrollIntoView({block:'nearest'});}else if(e.key==='Enter'){e.preventDefault();choose();}});
  delegate(scope,list,'click','[data-cmd-index]',(_,el)=>choose(Number(el.dataset.cmdIndex)));
  scope.on(dialog,'click',e=>{if(e.target===dialog)close();});
  scope.on(document,'keydown',e=>{if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='k'){e.preventDefault();dialog.open?close():open();}});
  scope.on($('open-cmdk'),'click',open);scope.on(dialog,'close',()=>$('open-cmdk')?.focus());
  return {open,close,render};
}
