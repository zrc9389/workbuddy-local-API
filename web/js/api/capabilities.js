export const DEFERRED_CAPABILITIES = Object.freeze({
  G01: {key:'routingStream',label:'实时路由事件',description:'仅消费订阅期间的脱敏事件，无事件时待机；支持 Chat / Responses / Anthropic。'},
  G02: {key:'accountHourly',label:'单账号 24h 切片',description:'仅展示本地聚合 hourly_24h 与 today_bonus，缺失时显示灰槽。'},
  G03: {key:'scheduleSlots',label:'真实执行窗',description:'执行窗来自 schedule_slots，Live 不模拟推进。'},
  G04: {key:'creditHistory',label:'余额历史采集',description:'7D / 30D 仅读取真实日快照，数据不足时等待采集。'},
  G05: {key:'nodeHistory',label:'节点测速采样',description:'至少两次真实测速才绘制曲线，不推算可用率。'},
  G06: {key:'onlineModelProbe',label:'在线模型探针',description:'默认关闭，只读已有探针元数据。'},
  G07: {key:'selfUpdate',label:'签名升级与回滚',description:'二期扩展；当前版本页只读核对构建信息和更新。'},
  G08: {key:'oauthPrebind',label:'登录后绑定出口',description:'先完成 OAuth，再以稳定节点 id 与账号 revision 绑定。'},
  G09: {key:'topbar',label:'完整顶栏',description:'命令面板、最近更新时间、退出登录与模式标。'}
});
export const LIVE_CAPABILITIES=Object.freeze({routingStream:false,accountHourly:true,scheduleSlots:true,creditHistory:true,nodeHistory:true,onlineModelProbe:false,selfUpdate:false,oauthPrebind:true,topbar:true});
export const DEMO_CAPABILITIES=Object.freeze({...LIVE_CAPABILITIES,routingStream:true});
export const PROTOCOLS=Object.freeze([['chat','OpenAI Chat'],['responses','Responses'],['anthropic','Anthropic']]);
export function resolveCapabilities(server={}) {
  const result={...LIVE_CAPABILITIES};
  for(const key of Object.keys(result)) if(typeof server[key]==='boolean') result[key]=server[key];
  // These write capabilities remain disabled until the second-phase design.
  result.onlineModelProbe=false; result.selfUpdate=false;
  return Object.freeze(result);
}
// The single DataProvider contract is checked for both implementations at boot.
// Read methods take an options object (including AbortSignal); mutations take
// payload + options. All payloads are JSON, with expected_revision for writes.
export const DATA_PROVIDER_METHODS=Object.freeze([
  'getSession','login','logout','getOverview','getAccounts','getAccount','updateAccount','bindAccount','deleteAccount',
  'startOAuth','pollOAuth','importAccounts','getEgress','getNode','addSubscription','updateSubscription','deleteSubscription','importNode','testNode','testAllNodes',
  'getMaintenance','runTask','runAllTasks','pauseTasks','getModels','refreshModels','getModelProbes','getPoints','getCreditHistory','getUsage','getLogs','getLog',
  'getSettings','updateSettings','changePassword','getPairing','createPairingCode','updatePairing','rotateSPKI','revokeDevice','getVersion','checkVersion','subscribeRouting','dispose'
]);
export function assertDataProvider(provider) {
  for(const name of DATA_PROVIDER_METHODS) if(typeof provider[name]!=='function') throw new TypeError(`DataProvider 缺少 ${name}`);
  return provider;
}
