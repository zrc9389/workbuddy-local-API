export class HttpError extends Error {
  constructor(status,message,data) { super(message); this.name='HttpError'; this.status=status; this.data=data; }
}
export function createHttp({fetch:fetcher=globalThis.fetch,events=new EventTarget()}={}) {
  let csrf=''; const pending=new Set();
  async function request(path,{method='GET',body,signal,expectedRevision,query}={}) {
    const controller=new AbortController();
    const relay=()=>controller.abort(signal?.reason);
    if(signal?.aborted) relay(); else signal?.addEventListener('abort',relay,{once:true});
    pending.add(controller);
    const url=new URL(path,globalThis.location?.origin || 'http://localhost');
    if(query) for(const [k,v] of Object.entries(query)) if(v!=null && v!=='') url.searchParams.set(k,v);
    const headers={'Accept':'application/json'};
    if(method!=='GET' && method!=='HEAD' && csrf) headers['X-CSRF-Token']=csrf;
    let payload=body;
    if(expectedRevision!=null) payload={...body,expected_revision:expectedRevision};
    if(payload!=null) headers['Content-Type']='application/json';
    const timeout=setTimeout(()=>controller.abort(new DOMException('请求超时，请重试。','TimeoutError')),20000);
    try {
      const response=await fetcher(url.pathname+url.search,{method,credentials:'include',cache:'no-store',headers,body:payload==null?undefined:JSON.stringify(payload),signal:controller.signal});
      const type=response.headers.get('content-type')||'';
      let data=null;
      if(response.status!==204) {
        if(type.includes('json')) {try{data=await response.json();}catch{throw new HttpError(response.status,'服务返回了无效 JSON。');}}
        else if(response.ok) throw new HttpError(response.status,'接口未返回 JSON，请确认后端已部署对应 API。');
      }
      const token=response.headers.get('X-CSRF-Token') || data?.csrf_token;
      if(token) csrf=token;
      if(response.status===401) {csrf='';events.dispatchEvent(new CustomEvent('unauthorized'));}
      if(response.status===409) events.dispatchEvent(new CustomEvent('conflict',{detail:{path,data}}));
      if(!response.ok) throw new HttpError(response.status,data?.message || data?.error?.message || (typeof data?.error==='string'?data.error:null) || `服务请求失败 (${response.status})`,data);
      return data?.data ?? data ?? {};
    } finally {clearTimeout(timeout);signal?.removeEventListener('abort',relay);pending.delete(controller);}
  }
  return {request,events,setCSRF:value=>{csrf=value||'';},dispose(){pending.forEach(c=>c.abort());pending.clear();csrf='';}};
}
