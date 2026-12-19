import { seedAccounts, ALL_NODES, MODELS, PACKAGES, TASKS, USAGE_SETS, LOGS } from './demo-data.js';
import { DEMO_CAPABILITIES } from './capabilities.js';
import { HttpError } from './http.js';

const clone=value=>structuredClone(value);
const taskKeys=['token','checkin','activity','travel','growth','night'];
export function createDemoProvider({authenticated=false}={}) {
  const events=new EventTarget();const timers=new Set();let revision=1;let loggedIn=authenticated;let cursor=0;
  let paused=false;let refreshAvailableAt=0;
  const states=['healthy','node_timeout','locked','cooldown','disabled','banned','import_cooldown','low_quota'];
  let accounts=seedAccounts().map((a,i)=>({uid:`WB-${String(i+1).padStart(3,'0')}`,name:a.name,realm:i%3?'global':'cn_personal',status:states[[0,1,0,2,0,3,5,6,7][i]],force_enabled:i===8,revision:1,
    node_id:`node-${i+1}`,node_name:a.node,credits:a.credit,credits_known:a.credit!==null,today_bonus:a.bonus,ok:a.ok,failed:a.bad,last_seen:a.time,latency_ms:a.ping,source:a.source,
    hourly_24h:Array.from({length:24},(_,h)=>({hour:h,ok:(h+i)%7===0?0:8+(h*3+i)%17,failed:(h+i*2)%19===0?1:0})),hist7:a.hist7,hist30:Array.from({length:30},(_,d)=>Math.max(0,a.hist7[0]-1800+d*60+((d*47+i*19)%120))),
    packages:PACKAGES[i].map((p,j)=>({id:`pkg-${i}-${j}`,name:p.name,remaining:p.remain,total:p.total,days:p.days,expires_at:new Date(Date.now()+p.days*86400000).toISOString()}))}));
  let nodes=ALL_NODES.map(([name,ping],i)=>({id:`node-${i+1}`,name,latency_ms:ping,status:ping==null?'timeout':i<accounts.length?'occupied':'idle',account_uid:accounts[i]?.uid,account_name:accounts[i]?.name,subscription_id:i%2?'sub-2':'sub-1',region:name.split(' ')[0],revision:1,node_history:ping==null?[]:[44,48,42,49,45,ping].map((v,j)=>({time:new Date(Date.now()-(5-j)*180000).toISOString(),latency_ms:v})),sampled_at:new Date().toISOString()}));
  let subscriptions=[{id:'sub-1',name:'亚太主线',url:'https://example.invalid/primary',node_count:6,updated_at:new Date().toISOString(),revision:1},{id:'sub-2',name:'备用线路',url:'https://example.invalid/backup',node_count:6,updated_at:new Date().toISOString(),revision:1}];
  const tasks=TASKS.map((t,i)=>({...clone(t),schedule_slots:accounts.map((a,j)=>({uid:a.uid,name:a.name,time:`${String(8+i).padStart(2,'0')}:${String(j*5).padStart(2,'0')}`,state:j===0?'running':j<3?'done':'pending',scheduled_at:new Date(Date.now()+(j-1)*300000).toISOString()}))}));
  let settings={revision:1,threshold:100,refreshHours:12,dailyTasks:true,maxBodyMb:16,maxConcurrent:4,minDiskFreeGb:1,queueTimeoutSec:60,default_node_id:null};
  let pairing={revision:1,endpoint:'https://mobile.workbuddy.local:27864',auto_endpoint:'https://mobile.workbuddy.local:27864',pair_code:'482916',expires_at:new Date(Date.now()+60000).toISOString(),spki:'9vK3mP8xQ2rL7nT4wB6yH1cF5dJ0sA8eU3zX9vM2qR4=',devices:[{id:'d1',name:'ROG Phone 8',platform:'Android',masked_ip:'113.87.*.*',last_seen:new Date().toISOString()},{id:'d2',name:'WorkBuddy Pad',platform:'Android',masked_ip:'192.168.*.*',last_seen:new Date().toISOString()}]};
  const logs=LOGS.map(l=>({...l,created_at:new Date().toISOString(),message:l.msg,category:l.type}));
  const session=()=>({authenticated:loggedIn,demo:true,csrf_token:'demo-local-only',capabilities:DEMO_CAPABILITIES});
  function read(value,options) {if(options?.signal?.aborted)return Promise.reject(new DOMException('Aborted','AbortError'));return Promise.resolve(clone(value));}
  function check(current,options={}) {if(options.signal?.aborted)throw new DOMException('Aborted','AbortError');if(options.expectedRevision!=null && Number(options.expectedRevision)!==Number(current.revision)){const error=new HttpError(409,'演示状态已经更新，请重新读取。',clone(current));events.dispatchEvent(new CustomEvent('conflict',{detail:{data:current}}));throw error;}}
  function acc(uid) {const a=accounts.find(a=>a.uid===uid);if(!a)throw new HttpError(404,'账号不存在。');return a;}
  const version={version:'4.0.0',build:'revision-21-demo',commit:'DEMO',built_at:'2026-12-18',sha256:null,platform:'演示环境',uptime_seconds:389895,components:[{name:'WorkBuddy Core',version:'4.0.0',status:'演示'},{name:'HTTP Gateway',version:'Axum',status:'演示'},{name:'代理内核',version:'演示',status:'演示'},{name:'存储',version:'SQLite',status:'演示'}],changelog:[{version:'4.0.0',date:'2026-12-18',changes:['模块化控制台与垂直百叶窗登录','账号额度与真实事件流','多层工作台抽屉与精密交互']}]};
  const provider={
    mode:'demo',events,capabilities:DEMO_CAPABILITIES,
    getSession:o=>read(session(),o),
    login:async(body,o)=>{if(!body.password && !body.key)throw new HttpError(400,'请输入访问密钥。');loggedIn=true;return read(session(),o);},
    logout:async o=>{loggedIn=false;return read({authenticated:false},o);},
    getOverview:o=>read({revision,accounts,total_accounts:accounts.length,available_accounts:accounts.filter(a=>a.status==='healthy').length,requests_24h:1992,success_24h:1977,uptime_seconds:389895,started_at:new Date(Date.now()-389895000).toISOString(),credits:accounts.reduce((s,a)=>s+(a.credits||0),0),today_bonus:175,cache:{input_tokens:8600000,cached_tokens:3300000,points:1840},host:{cpu:[14,16,15,19,24,21,18,22,27,25,20,18,23,28,31,26,22,19,24,21,18,20,23,19],mem:[1642,1648,1656,1672,1688,1676,1664,1680,1704,1712,1696,1684,1700,1728,1740,1716,1704,1692,1708,1700,1688,1696,1712,1704],up:[1.2,1.8,1.5,2.1,3.4,2.8,1.9,2.4,3.8,3.1,2.2,1.7,2.9,4.1,4.5,3.2,2.5,2,3.1,2.7,2.1,2.4,3,2.3],down:[8.4,11.2,9.5,14.1,18.6,15.2,12,14.8,21.3,17.5,13.4,10.8,16.2,22.9,24.4,18.1,14.6,12.2,17.4,15.8,13.1,14.2,16.9,14.5]},usage:USAGE_SETS},o),
    getAccounts:o=>read({revision,accounts},o),getAccount:(uid,o)=>read(acc(uid),o),
    updateAccount:async(uid,body,o)=>{const a=acc(uid);check(a,o);Object.assign(a,body);if('disabled'in body)a.status=body.disabled?'disabled':'healthy';a.revision++;revision++;return read(a,o);},
    bindAccount:async(uid,body,o)=>{
      const a=acc(uid);check(a,o);const node=nodes.find(n=>n.id===body.node_id);
      if(body.node_id && !node)throw new HttpError(404,'节点不存在。');
      if(node?.account_uid && node.account_uid!==uid && !body.force)throw new HttpError(409,'节点已被占用；勾选强制抢占后重试。');
      if(node?.account_uid && node.account_uid!==uid){const previous=acc(node.account_uid);previous.node_id=null;previous.node_name='默认出口';previous.revision++;}
      nodes.filter(n=>n.account_uid===uid).forEach(n=>{n.account_uid=null;n.account_name=null;n.status='idle';n.revision++;});
      if(node){node.account_uid=uid;node.account_name=a.name;node.status='occupied';node.revision++;}
      a.node_id=node?.id || null;a.node_name=node?.name || '默认出口';a.revision++;revision++;return read(a,o);
    },
    deleteAccount:async(uid,o)=>{check(acc(uid),o);accounts=accounts.filter(a=>a.uid!==uid);nodes.filter(n=>n.account_uid===uid).forEach(n=>{n.account_uid=null;n.account_name=null;n.status='idle';n.revision++;});revision++;return read({revision,deleted:true,stages:Array.from({length:12},(_,i)=>({stage:i+1,status:'done'}))},o);},
    startOAuth:(body,o)=>read({id:'demo-oauth',url:'https://example.invalid/oauth-demo',status:'pending',realm:body.realm},o),
    pollOAuth:(loginId,o)=>{let a=accounts.find(a=>a.uid==='WB-DEMO');if(!a){a={...clone(accounts[0]||{revision:1,hourly_24h:[],packages:[]}),uid:'WB-DEMO',name:'新账号',node_id:null,node_name:'默认出口',status:'healthy',revision:1};accounts.push(a);revision++;}return read({status:'complete',uid:a.uid,revision:a.revision,account:a},o);},
    importAccounts:async(body,o)=>{const imported=[];for(const value of body.accounts||[]){if(!value.uid || accounts.some(a=>a.uid===value.uid))continue;const a={uid:value.uid,name:value.name||value.uid,realm:value.realm||'global',status:'import_cooldown',revision:1,credits:null,hourly_24h:[],packages:[]};accounts.push(a);imported.push(a.uid);}revision++;return read({revision,imported},o);},
    getEgress:o=>read({revision,nodes,subscriptions},o),getNode:(nodeId,o)=>read(nodes.find(n=>n.id===nodeId)||{},o),
    addSubscription:async(body,o)=>{const sub={...body,id:`sub-${++revision}`,revision:1,node_count:0,updated_at:new Date().toISOString()};subscriptions.push(sub);return read(sub,o);},
    updateSubscription:async(subId,body,o)=>{const sub=subscriptions.find(s=>s.id===subId);if(!sub)throw new HttpError(404,'订阅不存在。');check(sub,o);Object.assign(sub,body,{revision:sub.revision+1});return read(sub,o);},
    deleteSubscription:async(subId,o)=>{const sub=subscriptions.find(s=>s.id===subId);if(sub)check(sub,o);subscriptions=subscriptions.filter(s=>s.id!==subId);return read({revision:++revision,deleted:true},o);},
    importNode:async(body,o)=>{const node={id:`node-import-${++revision}`,name:body.name||'导入节点',region:body.region||'自定义',protocol:(body.uri||'direct:').split(':')[0],status:'idle',latency_ms:null,revision:1,node_history:[]};nodes.push(node);return read(node,o);},
    testNode:async(nodeId,o)=>{const node=nodes.find(n=>n.id===nodeId);if(!node)throw new HttpError(404,'节点不存在。');check(node,o);node.latency_ms=42;node.status=node.account_uid?'occupied':'idle';node.sampled_at=new Date().toISOString();node.node_history.push({time:node.sampled_at,latency_ms:42});node.revision++;revision++;return read(node,o);},
    testAllNodes:async o=>{await Promise.all(nodes.map(n=>provider.testNode(n.id,{signal:o?.signal})));return read({tested:nodes.length,revision:++revision},o);},
    getMaintenance:o=>read({revision,tasks,schedule_slots:tasks.flatMap(t=>t.schedule_slots.map(s=>({...s,task:t.key}))),summary:{completed:33,skipped:6,failed:1,waiting:5,previous:'昨日 40 项完成 · 昨夜 7/9'},running:tasks.some(t=>t.state==='执行中')},o),
    runTask:async(key,o)=>{if(key==='token')throw new Error('令牌续期仅自动执行。');const t=tasks.find(t=>t.key===key);if(t){t.state='已完成';t.processed=accounts.length;}return read({revision:++revision,task:key,incremental:true},o);},
    runAllTasks:async o=>{tasks.filter(t=>t.key!=='token').forEach(t=>{t.state='已完成';t.processed=accounts.length;});return read({revision:++revision},o);},
    pauseTasks:async o=>{paused=!paused;tasks.forEach(t=>{if(t.key!=='token'){if(paused){t.resumeState=t.state;t.state='已暂停';}else{t.state=t.resumeState||'待执行';delete t.resumeState;}}});return read({revision:++revision,paused},o);},
    getModels:o=>read({revision,models:MODELS,refreshed_at:new Date().toISOString(),refresh_available_at:refreshAvailableAt?new Date(refreshAvailableAt).toISOString():null},o),
    refreshModels:async o=>{if(Date.now()<refreshAvailableAt)throw new HttpError(429,'模型刷新处于 2 分钟冷却期。');refreshAvailableAt=Date.now()+120000;return read({revision:++revision,refresh_available_at:new Date(refreshAvailableAt).toISOString()},o);},
    getModelProbes:(modelId,o)=>read({model:modelId,probes:[],observed_at:null},o),
    getPoints:o=>read({revision,accounts,total:accounts.reduce((s,a)=>s+(a.credits||0),0),today_bonus:175},o),
    getCreditHistory:o=>{const days=o?.query?.range==='30D'?30:7;const data=Array.from({length:days},(_,i)=>({date:new Date(Date.now()-(days-1-i)*86400000).toISOString().slice(0,10),balance:accounts.reduce((sum,a)=>sum+((days===30?a.hist30?.[i]:a.hist7?.[i])||0),0)}));return read({points:data,days,collecting:false},o);},
    getUsage:o=>read({...USAGE_SETS[o?.query?.range||'24H'],revision},o),
    getLogs:o=>read({revision,logs},o),getLog:(logId,o)=>read(logs.find(l=>l.id===logId)||{},o),
    getSettings:o=>read(settings,o),updateSettings:async(body,o)=>{check(settings,o);settings={...settings,...body,revision:settings.revision+1};return read(settings,o);},
    changePassword:(body,o)=>read({changed:true},o),
    getPairing:o=>read(pairing,o),
    createPairingCode:o=>{pairing={...pairing,pair_code:String((Number(pairing.pair_code)+137293)%1000000).padStart(6,'0'),revision:pairing.revision+1,expires_at:new Date(Date.now()+60000).toISOString()};return read(pairing,o);},
    updatePairing:async(body,o)=>{check(pairing,o);pairing={...pairing,...body,revision:pairing.revision+1};return read(pairing,o);},
    rotateSPKI:o=>{pairing.spki='DEMO-'+String(++revision).padStart(40,'0');pairing.revision++;return read(pairing,o);},
    revokeDevice:async(deviceId,o)=>{check(pairing,o);pairing.devices=pairing.devices.filter(d=>d.id!==deviceId);pairing.revision++;return read(pairing,o);},
    getVersion:o=>read(version,o),checkVersion:o=>read({current:'4.0.0',latest:'4.0.0',update_available:false,checked_at:new Date().toISOString()},o),
    subscribeRouting(onEvent,{signal}={}) {
      const timer=setInterval(()=>{if(signal?.aborted)return;const a=accounts[cursor++%accounts.length];if(a)onEvent({time:new Date().toISOString(),protocol:['chat','responses','anthropic'][cursor%3],model:MODELS[cursor%MODELS.length].name,uid:a.uid,account:a.name,node_id:a.node_id,node:a.node_name,ttft_ms:154+cursor%73,status:200,active:cursor%5,qps:3.4});},2400);
      timers.add(timer);const close=()=>{clearInterval(timer);timers.delete(timer);signal?.removeEventListener('abort',close);};if(signal?.aborted)close();else signal?.addEventListener('abort',close,{once:true});return close;
    },
    dispose(){timers.forEach(clearInterval);timers.clear();}
  };
  return provider;
}
