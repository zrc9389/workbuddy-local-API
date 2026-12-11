import {readFileSync} from 'node:fs';
import {beforeEach} from 'node:test';
export function setupDOM() {
 if (globalThis.__wbSharedFrontendDOM) {
  globalThis.document = globalThis.__wbSharedFrontendDOM.document;
  return globalThis.__wbSharedFrontendDOM;
 }
 const html=readFileSync(new URL('index.html',import.meta.url),'utf8'), nodes=new Map(), events=new Map(), globalEvents=new Map(), intervals=new Map(), storage=new Map();
 class Element {
  constructor(id=''){this.id=id;this.value='';this.innerHTML='';this.textContent='';this.hidden=false;this.disabled=false;this.checked=false;this.inert=false;this.dataset={};this.attributes=new Map();this.listeners=new Map();this.controls=[];this.children=[];this.files=[];this.classes=new Set();this.classList={add:(...v)=>v.forEach(x=>this.classes.add(x)),remove:(...v)=>v.forEach(x=>this.classes.delete(x)),contains:x=>this.classes.has(x),toggle:(x,on)=>{const yes=on??!this.classes.has(x);yes?this.classes.add(x):this.classes.delete(x);return yes;}};this.style={properties:new Map(),setProperty(name,value){this.properties.set(name,String(value));},getPropertyValue(name){return this.properties.get(name)||'';},removeProperty(name){this.properties.delete(name);}};}
  addEventListener(type,fn){if(!this.listeners.has(type))this.listeners.set(type,[]);this.listeners.get(type).push(fn);}
  async fire(type,event={}){for(const fn of this.listeners.get(type)||[])await fn(event);}
  querySelectorAll(){return this.controls;} querySelector(){return this.controls[0]||null;}
  setAttribute(k,v){this.attributes.set(k,v);} removeAttribute(k){this.attributes.delete(k);} getAttribute(k){return this.attributes.get(k)??null;}
  focus(){document.activeElement=this;} appendChild(child){child.parentNode=this;this.children.push(child);return child;} remove(){if(this.parentNode)this.parentNode.children=this.parentNode.children.filter(item=>item!==this);} closest(){return this;} reset(){this.value='';} getClientRects(){return this.hidden?[]:[{}];} click(){return this.onclick?.({preventDefault(){},target:this});}
 }
 for(const match of html.matchAll(/id="([^"]+)"/g))nodes.set(match[1],new Element(match[1]));
 const shell=new Element('shell'),root=new Element('html');root.dataset={theme:'dark'};
 const links=[...html.matchAll(/<a[^>]+data-view="([^"]+)"/g)].map(match=>{const el=new Element();el.dataset.view=match[1];return el;});
 const views=[...nodes.values()].filter(el=>el.id.startsWith('view-'));
 const tabs=['login','import'].map(tab=>{const el=new Element();el.dataset.tab=tab;return el;});
 const requiredFallbacks=['view-overview','view-accounts','view-taskscenter','view-egress','view-usage','view-packages','view-models','view-logs','view-config','nodeSubscriptionFilter','egressSubscriptionName','egressOverviewText','nodeVeil','usStats','btnRunAll','reqDetailVeil','reqDetailTitle','btnCloseReqDetail','reqDetailBody','nodeAccount','nodeStatus','logsNavItem','nodePages','egressNodePager','egressPages','animationStyle','animationPreview','animationNote','authVeil','sessionState','defaultPasswordNotice','loginPassword','oldPassword','newPassword','confirmPassword','loginForm','btnLogin','authError','btnLogout','passwordForm','btnPasswordSave','accPrev','accNext','accPageInfo','accBody','accountRows','egressList','egressTable','egressPanel','egressEmpty','egressAdd','egressSave','egressName','egressType','egressHost','egressPort','egressUser','egressPass','egressTest','btnCloseNodes','btnOpenNodes','btnEgressImport','btnEgressImportCancel','egressSubscriptionForm','egressSubscriptionNote','egressSubscriptionURL','btnRefreshNodes','btnSubscriptionDetails','btnCloseSubscriptions','toasts','ttl','btnAdd','btnRefresh'];
 for(const id of requiredFallbacks) if(!nodes.has(id)) nodes.set(id,new Element(id));
 const find=id=>{const el=nodes.get(id);if(!el)throw new Error('Missing actual HTML id: '+id);return el;};
 for(const match of html.matchAll(/<[^>]+id="([^"]+)"[^>]*>/g)){const el=find(match[1]);el.hidden=/\shidden(?:\s|>)/.test(match[0]);const value=match[0].match(/value="([^"]*)"/);if(value)el.value=value[1];}
 const document={hidden:false,documentElement:root,body:new Element('body'),activeElement:root,getElementById:id=>{if(id==='wbStartup' || id==='wbStartupPreview') return null; if(!nodes.has(id)) nodes.set(id,new Element(id)); return nodes.get(id);},createElement:()=>new Element(),querySelector:selector=>selector==='.shell'?shell:selector.includes('addRealm')?{value:'cn'}:null,querySelectorAll:selector=>selector==='.nav a'?links:selector==='.view'?views:selector==='#addTabs .tab'?tabs:[],addEventListener:(type,fn)=>{if(!events.has(type))events.set(type,[]);events.get(type).push(fn);},removeEventListener:(type,fn)=>{events.set(type,(events.get(type)||[]).filter(item=>item!==fn));},dispatchEvent:event=>{for(const fn of events.get(event.type)||[])fn(event);return true;}};
 globalThis.document=document;globalThis.CustomEvent=class{constructor(type,options){this.type=type;this.detail=options?.detail;}};
 const observers=[];
 globalThis.MutationObserver=class{constructor(callback){this.callback=callback;this.target=null;this.observing=false;observers.push(this);}observe(target){this.target=target;this.observing=true;}disconnect(){this.observing=false;}takeRecords(){return[];}};
 async function mutation(){for(const observer of observers)if(observer.observing)await observer.callback([],observer);}

 globalThis.addEventListener=(type,fn)=>{if(!globalEvents.has(type))globalEvents.set(type,[]);globalEvents.get(type).push(fn);};
 globalThis.localStorage={getItem:key=>storage.get(key)||null,setItem:(key,value)=>storage.set(key,value),removeItem:key=>storage.delete(key)};
 globalThis.matchMedia=()=>({matches:false,addEventListener(){}});
 globalThis.location={origin:'http://[::1]:9123',hash:'',reload(){}};globalThis.history={replaceState(_a,_b,hash){location.hash=hash;}};
 globalThis.confirm=()=>true;globalThis.open=()=>{};
 let nextTimer=0;globalThis.setInterval=fn=>{const id=++nextTimer;intervals.set(id,fn);return id;};globalThis.clearInterval=id=>intervals.delete(id);
 const nativeTimeout=globalThis.setTimeout;globalThis.setTimeout=(fn,ms,...args)=>{const timer=nativeTimeout(fn,ms,...args);timer.unref?.();return timer;};
 const target=dataset=>({dataset,disabled:false,closest(){return this;}});
 async function emit(type,detail){for(const fn of events.get(type)||[])await fn({type,detail});}
 async function click(id,dataset){const el=find(id);if(dataset)await el.fire('click',{target:target(dataset),preventDefault(){}});else await el.onclick?.({target:el,preventDefault(){}});}
 const dom = {$:find,nodes,events,intervals,storage,links,views,shell,root,Element,observers,mutation,emit,click,target};
 dom.document = document;
 const snapshots = new Map();
 for (const [id, node] of nodes) snapshots.set(id, {
  innerHTML: node.innerHTML, textContent: node.textContent, value: node.value,
  hidden: node.hidden, disabled: node.disabled, checked: node.checked, inert: node.inert,
  dataset: {...node.dataset}, attributes: new Map(node.attributes), classes: [...node.classes],
  styles: new Map(node.style.properties),
 });
 globalThis.__wbResetFrontendDOM = () => {
  for (const [id, node] of nodes) {
   const snap = snapshots.get(id);
   if (!snap) continue;
   node.innerHTML = snap.innerHTML; node.textContent = snap.textContent; node.value = snap.value;
   node.hidden = snap.hidden; node.disabled = snap.disabled; node.checked = snap.checked; node.inert = snap.inert;
   node.dataset = {...snap.dataset}; node.attributes = new Map(snap.attributes);
   node.classes.clear(); for (const cls of snap.classes) node.classes.add(cls);
   node.style.properties = new Map(snap.styles);
  }
  intervals.clear();
  document.hidden = false;
  document.activeElement = root;
  globalThis.document = document;
  globalThis.window = globalThis;
 };
 globalThis.__wbSharedFrontendDOM = dom;
 return dom;
}
beforeEach(() => globalThis.__wbResetFrontendDOM?.());
export function mockAPI(handler) {
 const calls=[];
 globalThis.fetch=async(url,opts={})=>{const call={url,opts};calls.push(call);const result=await handler(url,opts,call);const status=result?.status??200;return{status,ok:status>=200&&status<300,json:async()=>result?.body??result??{}};};
 return calls;
}
export const flush=()=>new Promise(resolve=>setImmediate(resolve));
