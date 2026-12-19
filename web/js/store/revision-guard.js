// Revisions protect server writes; epochs also protect against stale reads
// initiated before a bind/settings mutation but resolved afterwards.
export class RevisionGuard {
  #entries = new Map();
  #entry(key) { if(!this.#entries.has(key)) this.#entries.set(key,{epoch:0,issued:0,accepted:0,revision:null}); return this.#entries.get(key); }
  begin(key) { const e=this.#entry(key); return {key,epoch:e.epoch,sequence:++e.issued}; }
  invalidate(key) { this.#entry(key).epoch++; }
  revision(key) { return this.#entry(key).revision; }
  accept(ticket, revision) {
    const e=this.#entry(ticket.key);
    if(e.epoch!==ticket.epoch || ticket.sequence<e.accepted) return false;
    if(revision!=null && e.revision!=null && Number.isFinite(Number(revision)) && Number.isFinite(Number(e.revision)) && Number(revision)<Number(e.revision)) return false;
    e.accepted=ticket.sequence; if(revision!=null) e.revision=revision; return true;
  }
  commit(key, revision) { const e=this.#entry(key); e.epoch++; if(revision!=null)e.revision=revision; }
  clear() { this.#entries.clear(); }
}
