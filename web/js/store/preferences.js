const KEY='workbuddy.console.preferences.v1';
const defaults={fold:false,hideTimeoutNodes:false};
export function createPreferences(storage = globalThis.localStorage) {
  let state={...defaults}; const listeners=new Set();
  try { const raw=JSON.parse(storage?.getItem(KEY)||'{}'); for(const key of Object.keys(defaults)) if(typeof raw[key]==='boolean') state[key]=raw[key]; } catch { /* private/blocked storage */ }
  return {
    get:key=>state[key],
    set(key,value) { if(!(key in defaults))return; state[key]=Boolean(value); try{storage?.setItem(KEY,JSON.stringify(state));}catch{} listeners.forEach(fn=>fn(key,state[key])); },
    subscribe(fn) { listeners.add(fn); return ()=>listeners.delete(fn); }
  };
}
