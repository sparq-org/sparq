import { withBasePath } from "./base-path";

/** Where this site used to register service workers: everywhere, then a page and the scripts. */
export function retiredWorkerScopes(): string[] {
  return ["/", "/showcase/zk-car-hire/", "/_next/static/"].map((path) => withBasePath(path));
}

/**
 * Inline script for every page: remove the service workers that this site used to register. A
 * browser that was here before keeps them, and their costs, until somebody does. Another site on the
 * same origin may have its own, so only these scopes go.
 */
export function retireServiceWorkersScript(): string {
  const scopes = JSON.stringify(retiredWorkerScopes());
  return `navigator.serviceWorker?.getRegistrations().then((all)=>all.forEach((r)=>${scopes}.includes(new URL(r.scope).pathname)&&r.unregister())).catch(()=>{})`;
}
