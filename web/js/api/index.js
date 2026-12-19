import { createLiveProvider } from './live-provider.js';
import { assertDataProvider } from './capabilities.js';

export async function createProvider({search=globalThis.location?.search || '',...options}={}) {
  if(new URLSearchParams(search).get('demo')==='1') {
    const {createDemoProvider}=await import('./demo-provider.js');
    return assertDataProvider(createDemoProvider(options));
  }
  return assertDataProvider(createLiveProvider(options));
}
export async function providerForSession(provider,session) {
  if(session?.demo===true && provider.mode!=='demo') {
    provider.dispose();
    const {createDemoProvider}=await import('./demo-provider.js');
    return assertDataProvider(createDemoProvider({authenticated:session.authenticated===true}));
  }
  return provider;
}
