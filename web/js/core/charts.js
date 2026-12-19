import { esc, empty, fmt } from './dom.js';

export const chartRegistry=new Map();let counter=0;
const finite=values=>Array.isArray(values)&&values.length>=2&&values.every(v=>v!=null && Number.isFinite(Number(v)));
const colorValue=color=>/^#[0-9a-f]{3,8}$/i.test(color||'')?color:'#3fb97a';
const normalize=values=>values.map(Number);
function geometry(values,w,h,zero=false,maxValue) {
  const p=8,min=zero?0:Math.min(...values),max=Math.max(maxValue||0,...values),span=max-min||1;
  const points=values.map((v,i)=>({x:p+i/(values.length-1)*(w-2*p),y:h-p-(v-min)/span*(h-2*p)}));
  return {points,d:points.map((p,i)=>`${i?'L':'M'}${p.x.toFixed(2)},${p.y.toFixed(2)}`).join(' ')};
}
export function sparkSvg(values,color='#6b9bd2',w=80,h=26) {
  if(!finite(values))return '<span class="muted mono mini-empty">—</span>';
  const {d}=geometry(normalize(values),w,h);
  return `<svg class="kpi-spark" viewBox="0 0 ${w} ${h}" aria-label="迷你趋势" role="img"><path d="${d}" fill="none" stroke="${colorValue(color)}" stroke-width="1.6" stroke-linejoin="round"/></svg>`;
}
export function dualAreaSvg(series,w=520,h=136) {
  const valid=series.filter(s=>finite(s.values));if(!valid.length)return empty('等待资源采样','至少积累两次真实采样后绘制趋势。');
  const uid=`dual-${++counter}`;
  return `<svg viewBox="0 0 ${w} ${h}" preserveAspectRatio="none" role="img" aria-label="双面积趋势图"><defs>${valid.map((s,i)=>`<linearGradient id="${uid}-${i}" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="${colorValue(s.color)}" stop-opacity=".24"/><stop offset="100%" stop-color="${colorValue(s.color)}" stop-opacity=".01"/></linearGradient>`).join('')}</defs>${[.25,.5,.75].map(t=>`<path d="M8 ${h*t}H${w-8}" fill="none" stroke="rgba(255,255,255,.055)" stroke-dasharray="3 4"/>`).join('')}${valid.map((s,i)=>{const {d,points}=geometry(normalize(s.values),w,h,true,s.max);return `<path class="ichart-area" d="${d} L${points.at(-1).x} ${h-8} L8 ${h-8}Z" fill="url(#${uid}-${i})"/><path class="ichart-line" d="${d}" fill="none" stroke="${colorValue(s.color)}" stroke-width="1.6"/>`;}).join('')}</svg>`;
}
function register(element,handle,scope) {chartRegistry.get(element)?.destroy();chartRegistry.set(element,handle);scope?.add(handle.destroy);return handle;}
export function mountDual(element,series,scope) {
  if(!element)return null;element.innerHTML=dualAreaSvg(series);
  return register(element,{destroy(){chartRegistry.delete(element);element.replaceChildren();}},scope);
}
export function mountLine(element,{values=[],labels=[],color='#3fb97a',unit='',zero=false,dashedTail=false,w=520,h=136}={},scope) {
  if(!element)return null;chartRegistry.get(element)?.destroy();
  if(!finite(values)){element.innerHTML=empty('正在采集历史','至少两次有效记录后展示趋势。');return null;}
  const nums=normalize(values),{points,d}=geometry(nums,w,h,zero);const uid=`line-${++counter}`;
  element.classList.add('chart-scrub');element.tabIndex=0;element.setAttribute('role','img');element.setAttribute('aria-label',`趋势图，使用左右方向键查看 ${nums.length} 条记录`);
  element.innerHTML=`<svg viewBox="0 0 ${w} ${h}" preserveAspectRatio="none" aria-hidden="true"><defs><linearGradient id="${uid}" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="${colorValue(color)}" stop-opacity=".20"/><stop offset="100%" stop-color="${colorValue(color)}" stop-opacity="0"/></linearGradient></defs>${[.25,.5,.75].map(t=>`<path d="M8 ${h*t}H${w-8}" stroke="rgba(255,255,255,.055)"/>`).join('')}<path class="ichart-area" d="${d} L${points.at(-1).x} ${h-8} L8 ${h-8}Z" fill="url(#${uid})"/><path class="ichart-line" d="${d}" fill="none" stroke="${colorValue(color)}" stroke-width="2" ${dashedTail?'stroke-dasharray="5 3"':''}/><line class="scrub-line" y1="0" y2="${h}"/><circle class="scrub-dot" r="4" fill="${colorValue(color)}" stroke="#111112" stroke-width="2"/></svg><output class="chart-readout" aria-live="off"></output>`;
  const line=element.querySelector('.scrub-line'),dot=element.querySelector('.scrub-dot'),readout=element.querySelector('output');const events=new AbortController();let selected=nums.length-1;
  function select(i){selected=Math.max(0,Math.min(nums.length-1,i));const p=points[selected];line.setAttribute('x1',p.x);line.setAttribute('x2',p.x);dot.setAttribute('cx',p.x);dot.setAttribute('cy',p.y);readout.textContent=`${labels[selected]??selected+1} · ${fmt(nums[selected])}${unit}`;element.classList.add('hovering');}
  element.addEventListener('pointermove',e=>{const r=element.getBoundingClientRect();select(Math.round((e.clientX-r.left)/r.width*(nums.length-1)));},{signal:events.signal});
  element.addEventListener('pointerleave',()=>element.classList.remove('hovering'),{signal:events.signal});
  element.addEventListener('focus',()=>select(selected),{signal:events.signal});
  element.addEventListener('blur',()=>element.classList.remove('hovering'),{signal:events.signal});
  element.addEventListener('keydown',e=>{if(['ArrowLeft','ArrowRight','Home','End'].includes(e.key)){e.preventDefault();select(e.key==='Home'?0:e.key==='End'?nums.length-1:selected+(e.key==='ArrowLeft'?-1:1));}},{signal:events.signal});
  const handle={destroy(){events.abort();element.classList.remove('chart-scrub','hovering');element.removeAttribute('role');element.removeAttribute('tabindex');element.replaceChildren();chartRegistry.delete(element);}};
  return register(element,handle,scope);
}
export function destroyCharts(root) {for(const [element,chart] of chartRegistry)if(!root || root.contains(element))chart.destroy();}
