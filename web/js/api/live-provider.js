import { createHttp } from './http.js';
import { LIVE_CAPABILITIES, resolveCapabilities } from './capabilities.js';

// Paths are centralized here because wb-api is currently a service skeleton.
// The auth, routing and maintenance paths follow the Revision 21 ledger;
// resource paths are the control-plane integration contract, never fallbacks
// to demo data. A 404/501 is surfaced to the page as a retryable real error.
export const ENDPOINTS=Object.freeze({
  session:'/auth/session',login:'/auth/login',logout:'/auth/logout',overview:'/panel/api/overview',accounts:'/panel/api/accounts',accountMeta:'/panel/api/meta/accounts',
  oauthStart:'/panel/api/login/start',oauthPoll:'/panel/api/login/poll',egress:'/panel/api/egress',nodes:'/panel/api/egress/nodes',subscriptions:'/panel/api/egress/subscriptions',
  maintenance:'/panel/api/maintenance/status',tasks:'/panel/api/maintenance',models:'/panel/api/models',modelProbes:'/panel/api/model_probes',points:'/panel/api/credits',
  history:'/panel/api/credits/history',usage:'/panel/api/usage',logs:'/panel/api/logs',settings:'/panel/api/settings',password:'/auth/password',pairing:'/panel/api/pairing',version:'/panel/api/version',routing:'/panel/api/events/routing'
});
const id=encodeURIComponent;
export function createLiveProvider(options={}) {
  const http=options.http || createHttp(options); const streams=new Set();
  const get=(path,o)=>http.request(path,o);
  const write=(path,body={},o={},method='POST')=>http.request(path,{...o,method,body,expectedRevision:o.expectedRevision ?? body.expected_revision});
  const provider={
    mode:'live',events:http.events,capabilities:LIVE_CAPABILITIES,
    async getSession(o) {const s=await get(ENDPOINTS.session,o);provider.capabilities=resolveCapabilities(s.capabilities);return s;},
    async login(body,o) {const s=await write(ENDPOINTS.login,body,o);provider.capabilities=resolveCapabilities(s.capabilities);return s;},
    async logout(o) {try{return await write(ENDPOINTS.logout,{},o);}finally{http.setCSRF('');}},
    getOverview:o=>get(ENDPOINTS.overview,o),
    getAccounts:o=>get(ENDPOINTS.accounts,o),
    getAccount:(uid,o)=>get(`${ENDPOINTS.accounts}/${id(uid)}`,o),
    updateAccount:(uid,body,o)=>write(`${ENDPOINTS.accountMeta}/${id(uid)}`,body,o,'PATCH'),
    bindAccount:(uid,body,o)=>write(`${ENDPOINTS.accountMeta}/${id(uid)}/bind`,body,o),
    deleteAccount:(uid,o)=>write(`${ENDPOINTS.accounts}/${id(uid)}`,{},o,'DELETE'),
    startOAuth:(body,o)=>write(ENDPOINTS.oauthStart,{realm:body.realm},o),
    pollOAuth:(loginId,o)=>get(ENDPOINTS.oauthPoll,{...o,query:{id:loginId}}),
    importAccounts:(body,o)=>write(`${ENDPOINTS.accounts}/import`,body,o),
    getEgress:o=>get(ENDPOINTS.egress,o),
    getNode:(nodeId,o)=>get(`${ENDPOINTS.nodes}/${id(nodeId)}`,o),
    addSubscription:(body,o)=>write(ENDPOINTS.subscriptions,body,o),
    updateSubscription:(subId,body,o)=>write(`${ENDPOINTS.subscriptions}/${id(subId)}`,body,o,'PATCH'),
    deleteSubscription:(subId,o)=>write(`${ENDPOINTS.subscriptions}/${id(subId)}`,{},o,'DELETE'),
    importNode:(body,o)=>write(`${ENDPOINTS.nodes}/import`,body,o),
    testNode:(nodeId,o)=>write(`${ENDPOINTS.nodes}/${id(nodeId)}/test`,{},o),
    testAllNodes:o=>write(`${ENDPOINTS.egress}/test`,{},o),
    getMaintenance:o=>get(ENDPOINTS.maintenance,o),
    runTask:(key,o)=>{if(key==='token')return Promise.reject(new Error('令牌续期仅由系统自动执行。'));return write(`${ENDPOINTS.tasks}/run`,{task:key,incremental:true},o);},
    runAllTasks:o=>write(`${ENDPOINTS.tasks}/run`,{incremental:true,exclude:['token']},o),
    pauseTasks:o=>write(`${ENDPOINTS.tasks}/pause`,{},o),
    getModels:o=>get(ENDPOINTS.models,o),
    refreshModels:o=>write(`${ENDPOINTS.models}/refresh`,{},o),
    getModelProbes:(modelId,o)=>get(ENDPOINTS.modelProbes,{...o,query:{model:modelId}}),
    getPoints:o=>get(ENDPOINTS.points,o),
    getCreditHistory:o=>get(ENDPOINTS.history,o),
    getUsage:o=>get(ENDPOINTS.usage,o),
    getLogs:o=>get(ENDPOINTS.logs,o),
    getLog:(logId,o)=>get(`${ENDPOINTS.logs}/${id(logId)}`,o),
    getSettings:o=>get(ENDPOINTS.settings,o),
    updateSettings:(body,o)=>write(ENDPOINTS.settings,body,o,'PATCH'),
    changePassword:(body,o)=>write(ENDPOINTS.password,body,o),
    getPairing:o=>get(ENDPOINTS.pairing,o),
    createPairingCode:o=>write(`${ENDPOINTS.pairing}/code`,{},o),
    updatePairing:(body,o)=>write(ENDPOINTS.pairing,body,o,'PATCH'),
    rotateSPKI:o=>write(`${ENDPOINTS.pairing}/tls/rotate`,{},o),
    revokeDevice:(deviceId,o)=>write(`${ENDPOINTS.pairing}/devices/${id(deviceId)}`,{},o,'DELETE'),
    getVersion:o=>get(ENDPOINTS.version,o),
    checkVersion:o=>get(`${ENDPOINTS.version}/check`,o),
    subscribeRouting(onEvent,{signal,onError}={}) {
      if(!provider.capabilities.routingStream || typeof EventSource==='undefined') return ()=>{};
      const source=new EventSource(ENDPOINTS.routing,{withCredentials:true});streams.add(source);
      const receive=e=>{try{const event=JSON.parse(e.data);onEvent(event);}catch(error){onError?.(error);}};
      source.addEventListener('message',receive);source.addEventListener('routing',receive);
      source.onerror=()=>onError?.(new Error('实时流连接中断，等待服务恢复。'));
      const close=()=>{source.close();streams.delete(source);signal?.removeEventListener('abort',close);};
      if(signal?.aborted)close();else signal?.addEventListener('abort',close,{once:true});
      return close;
    },
    dispose(){streams.forEach(s=>s.close());streams.clear();http.dispose();}
  };
  return provider;
}
