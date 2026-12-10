// Preserve the real event names when several WebView listeners are registered.
export function mcpEventFixture() {
  const native=window.__TAURI_INTERNALS__,base=native.invoke.bind(native);
  const callbacks=new Map(),events=new Map();
  native.transformCallback=handler=>{const id=callbacks.size+1;callbacks.set(id,handler);return id;};
  window.emitMcpFixture=(event,payload)=>{for(const id of events.get(event) ?? [])callbacks.get(id)?.({event,payload});};
  window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener(event,id){events.get(event)?.delete(id);}};
  native.invoke=(cmd,args={},options)=>{
    if(cmd==="plugin:event|listen"){
      const handlers=events.get(args.event) ?? new Set();handlers.add(args.handler);events.set(args.event,handlers);return Promise.resolve(args.handler);
    }
    if(cmd==="plugin:event|unlisten")return Promise.resolve();
    return base(cmd,args,options);
  };
}
