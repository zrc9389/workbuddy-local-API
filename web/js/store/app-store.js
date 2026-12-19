import { RevisionGuard } from './revision-guard.js';

export function createAppStore() {
  const values=new Map(); const listeners=new Set(); const guard=new RevisionGuard();
  const notify=(key)=>listeners.forEach(fn=>fn(key,values.get(key)));
  return {
    guard,
    get:(key)=>values.get(key),
    set(key,value) { values.set(key,value); notify(key); return value; },
    async read(key, loader) {
      const ticket=guard.begin(key); const value=await loader();
      if(!guard.accept(ticket,value?.revision)) return values.get(key);
      values.set(key,value); notify(key); return value;
    },
    async mutate(key, writer, invalidate = []) {
      // Invalidate before sending, so an older read cannot win while in flight.
      const revision=guard.revision(key) ?? values.get(key)?.revision;
      guard.invalidate(key); invalidate.forEach(k=>guard.invalidate(k));
      const value=await writer(revision);
      guard.commit(key,value?.revision);
      if(value!=null) { values.set(key,value); notify(key); }
      invalidate.forEach(k=>values.delete(k));
      return value;
    },
    subscribe(fn) { listeners.add(fn); return ()=>listeners.delete(fn); },
    clear() { values.clear(); guard.clear(); notify('*'); }
  };
}
