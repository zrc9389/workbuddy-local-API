import { $, esc, createScope, delegate, hydrate } from './dom.js';
import { icon } from './icons.js';

export const reducedMotion=()=>globalThis.matchMedia?.('(prefers-reduced-motion: reduce)').matches===true;
const receipts=new Map();
export function holdButton(action,label,disabled=false) {
  const receipt=receipts.get(action);
  return `<span class="hold-group"><button type="button" class="hold-btn${receipt?' done':''}" data-hold="${esc(action)}" ${disabled?'disabled':''} title="持续按住 650 毫秒确认（支持空格 / 回车）"><svg class="hold-ring" viewBox="0 0 16 16" aria-hidden="true"><circle class="bg" cx="8" cy="8" r="6.5"/><circle class="fg" cx="8" cy="8" r="6.5"/></svg><span>${esc(label)}</span></button>${receipt?`<span class="hold-readout"><i></i><span>${esc(receipt.text)}</span><time>${esc(receipt.time)}</time></span>`:''}</span>`;
}
export function createSonner(scope=createScope()) {
  const wrap=$('sonner');const entries=new Map();
  const remove=el=>{const timer=entries.get(el);clearTimeout(timer);entries.delete(el);el.remove();};
  scope.add(()=>{for(const el of entries.keys())remove(el);});
  return (message,tone='ok')=>{
    if(!scope.active || !wrap)return;
    const el=document.createElement('div');el.className=`sonner-item${tone==='error'?' err':''}`;
    el.innerHTML=`<span class="${tone==='error'?'red':'green'}">${icon(tone==='error'?'alert':'check')}</span><span>${esc(message)}</span><button class="toast-close" aria-label="关闭通知">${icon('close',12)}</button>`;
    wrap.append(el);scope.on(el.querySelector('button'),'click',()=>remove(el));
    while(wrap.children.length>3)remove(wrap.firstElementChild);
    const timer=setTimeout(()=>{el.classList.add('out');entries.set(el,setTimeout(()=>remove(el),230));},3200);entries.set(el,timer);
  };
}
export function bindHolds(root,scope,actions,toast) {
  let current=null;
  const cancel=()=>{
    if(!current)return;clearTimeout(current.timer);current.button.classList.remove('holding');
    if(!current.fired){current.button.classList.add('hold-cancel');scope.timeout(()=>current?.button?.classList.remove('hold-cancel'),350);}
    current=null;
  };
  const begin=(button,pointerId)=>{
    if(current || button.disabled || button.classList.contains('is-busy'))return;
    const fn=actions[button.dataset.hold];if(!fn)return;
    button.classList.remove('hold-cancel','done');button.classList.add('holding');
    if(pointerId!=null)try{button.setPointerCapture(pointerId);}catch{}
    current={button,fired:false,timer:setTimeout(async()=>{
      if(!current || !scope.active)return;
      current.fired=true;button.classList.remove('holding');button.classList.add('is-busy');button.disabled=true;
      try {
        const result=await fn(button);
        if(result===false || !scope.active)return;
        const text=typeof result==='string'?result:'已完成';const time=new Date().toLocaleTimeString('zh-CN',{hour12:false});
        receipts.set(button.dataset.hold,{text,time});if(receipts.size>100)receipts.delete(receipts.keys().next().value);
        if(button.isConnected){button.classList.add('done');button.closest('.hold-group')?.querySelector('.hold-readout')?.remove();const r=document.createElement('span');r.className='hold-readout';r.innerHTML=`<i></i><span>${esc(text)}</span><time>${time}</time>`;button.parentElement?.append(r);}
      } catch(error) {if(error.name!=='AbortError')toast?.(error.message,'error');}
      finally {button.disabled=false;button.classList.remove('is-busy');if(current?.button===button)current=null;}
    },650)};
  };
  delegate(scope,root,'pointerdown','[data-hold]',(e,b)=>{if(e.button!==0)return;e.preventDefault();begin(b,e.pointerId);});
  delegate(scope,root,'keydown','[data-hold]',(e,b)=>{if((e.key===' '||e.key==='Enter')&&!e.repeat){e.preventDefault();begin(b);}});
  delegate(scope,root,'keyup','[data-hold]',(e)=>{if(e.key===' '||e.key==='Enter'){e.preventDefault();cancel();}});
  delegate(scope,root,'click','[data-hold]',e=>e.preventDefault());
  scope.on(document,'pointerup',cancel);scope.on(document,'pointercancel',cancel);scope.on(window,'blur',cancel);
  scope.on(document,'visibilitychange',()=>{if(document.hidden)cancel();});scope.add(cancel);
  root.querySelectorAll('[data-hold]').forEach(b=>{scope.on(b,'pointerleave',()=>{if(current?.button===b && !current.fired)cancel();});scope.on(b,'blur',cancel);});
}
export async function action(button,fn,toast,message='已完成') {
  if(button?.disabled)return;
  if(button){button.disabled=true;button.classList.add('is-busy','spinning');}
  try {const result=await fn();if(message)toast?.(message);return result;}
  catch(error){if(error.name!=='AbortError')toast?.(error.message,'error');return null;}
  finally{if(button){button.disabled=false;button.classList.remove('is-busy','spinning');}}
}
export function refreshFx(root,scope) {
  if(!root || reducedMotion())return;
  const groups=[['.kpi-val,.pts-card-val,.acc-bal-top b','fx-num-roll'],['.meter i,.sm-seg,.data-meter i','fx-meter-rebound'],['.svg-box svg,.mini-chart svg','fx-svg-redraw'],['.node-card .node-flag','fx-node-ping'],['.log-row','fx-log-slide'],['.timeline-now','fx-playhead-cal'],['.task-queue-win','fx-win-cal'],['.set-card','fx-set-pulse']];
  for(const [selector,cls] of groups)root.querySelectorAll(selector).forEach((el,i)=>{el.classList.remove(cls);void el.offsetWidth;el.classList.add(cls,`stagger-i${Math.min(i,12)}`);scope.timeout(()=>el.classList.remove(cls),1000);});
}
export function enhance(root,scope) {
  hydrate(root);
  if(typeof ResizeObserver!=='undefined'){const observer=new ResizeObserver(()=>hydrate(root));root.querySelectorAll('.seg').forEach(el=>observer.observe(el));scope.add(()=>observer.disconnect());}
  if(reducedMotion())return;
  // The source CSS keeps a restrained centered sheen; no inline style writes
  // are needed, so this remains compatible with style-src 'self'.
}
export function initMotion(scope) {
  delegate(scope,document,'pointerdown','.btn,.btn-primary,.btn-icon,.navitem,.d-option',(e,button)=>{
    if(reducedMotion() || button.disabled)return;
    const wave=document.createElement('i');wave.className='ripple-wave';button.append(wave);scope.timeout(()=>wave.remove(),540);
  });
  const tip=$('tooltip');
  delegate(scope,document,'pointerover','[data-tip]',(e,el)=>{tip.textContent=el.dataset.tip;tip.classList.add('show');});
  delegate(scope,document,'pointerout','[data-tip]',()=>tip.classList.remove('show'));scope.add(()=>tip.classList.remove('show'));
}
export async function flipReorder(container,mutate,scope) {
  const before=new Map([...container.children].map(el=>[el,el.getBoundingClientRect()]));mutate();
  if(reducedMotion() || !scope.active)return;
  for(const el of container.children){const b=before.get(el);if(!b)continue;const a=el.getBoundingClientRect();const animation=el.animate([{transform:`translate(${b.left-a.left}px,${b.top-a.top}px)`},{transform:'translate(0,0)'}],{duration:460,easing:'cubic-bezier(.22,1,.36,1)'});scope.add(()=>animation.cancel());}
}
// Draw a local, same-origin approximation of the visible card into a sampling
// canvas, including its real text. No DOM rasterizer, CDN or screenshot API.
export function disintegrate(element,scope,{accent='#e09145',duration=680}={}) {
  if(!element || !scope.active || reducedMotion())return Promise.resolve();
  const rect=element.getBoundingClientRect();if(!rect.width || !rect.height)return Promise.resolve();
  const canvas=document.createElement('canvas');canvas.className='tg-dust-canvas';const pad=100;
  const dpr=Math.min(2,devicePixelRatio||1);canvas.width=Math.ceil(innerWidth*dpr);canvas.height=Math.ceil(innerHeight*dpr);document.body.append(canvas);
  const ctx=canvas.getContext('2d');if(!ctx){canvas.remove();return Promise.resolve();}
  ctx.scale(dpr,dpr);
  const computed=getComputedStyle(element);const particles=[];const step=Math.max(4,Math.sqrt(rect.width*rect.height/1800));
  for(let y=0;y<rect.height;y+=step)for(let x=0;x<rect.width;x+=step){particles.push({x:x+rect.left,y:y+rect.top,vx:25+(x*7+y*3)%100,vy:-20-(x*11+y*5)%80,size:1+(x+y)%3,color:(x+y)%9===0?accent:computed.color,delay:x/rect.width*.28});}
  return new Promise(resolve=>{
    let raf=0,done=false;const start=performance.now();
    const finish=()=>{if(done)return;done=true;cancelAnimationFrame(raf);canvas.remove();element.classList.remove('tg-eroding');resolve();};scope.add(finish);element.classList.add('tg-eroding');
    function frame(now){if(!scope.active){finish();return;}const progress=Math.min(1,(now-start)/duration);ctx.clearRect(0,0,innerWidth,innerHeight);
      for(const p of particles){const t=Math.max(0,progress-p.delay);if(t<=0)continue;ctx.globalAlpha=Math.max(0,(1-t)*.48);ctx.fillStyle=p.color;ctx.fillRect(p.x+p.vx*t,p.y+p.vy*t+20*t*t,p.size*(1-t*.5),p.size*(1-t*.5));}
      if(progress<1)raf=requestAnimationFrame(frame);else finish();
    }raf=requestAnimationFrame(frame);
  });
}
export function clearReceipts(){receipts.clear();}
