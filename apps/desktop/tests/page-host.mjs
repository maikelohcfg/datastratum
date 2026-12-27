// The native host gives each page a number with `workbench_page`; `native.ts` sends it with
// every command. Every page the suites open gets a stand-in for that host: it answers
// `workbench_page` before the suite's own mock sees it, and reports any other command that
// reaches the mock without the number. `window.__pageHost.fault` makes the answer a
// refusal ("refuse"), never come ("silent"), or come after the page's 10 s wait ("late").
// It also answers the usage statistics question every page asks at start with a build that
// shares nothing, so the suites' strict mocks need not know it; a suite that tests usage
// statistics sets `window.__pageHost.usage` to its own handler for every `usage_statistics_*`
// command.
export function pageHost({ emptyInbox = false } = {}) {
  if ("__pageHost" in window) return;
  const host = window.__pageHost = { number: 1, fault: null, usage: null };
  let inner;
  const outer = new Proxy({}, {
    get(_, key) {
      if (key !== "invoke") return Reflect.get(inner, key);
      // Wrap the invoke current now, so a mock that keeps an earlier one as its fallback
      // reaches that one and not this wrapper again.
      const current = inner.invoke;
      return (command, args, options) => {
        if (command === "workbench_page") {
          if (host.fault === "refuse") return Promise.reject("This window's page could not be confirmed. Reload the window to continue.");
          if (host.fault === "silent") return new Promise(() => {});
          if (host.fault === "late") return new Promise(resolve => window.setTimeout(() => resolve(host.number), 10_500));
          return Promise.resolve(host.number);
        }
        const headers = options?.headers;
        const sent = headers instanceof Headers ? headers.get("datastratum-page") : headers?.["datastratum-page"];
        if (emptyInbox && command === "mcp_inbox") return Promise.resolve({ paired: 0, pending: 0, clients: [], pairing: [], pairingEnded: [] });
        const usage = command.startsWith("usage_statistics_");
        if (usage && options !== undefined && sent !== String(host.number)) console.error(`datastratum-page-header: ${command} carried ${sent}`);
        if (usage && typeof host.usage === "function") return Promise.resolve().then(() => host.usage(command, args));
        if (command === "usage_statistics_state") return Promise.resolve({ available: false, decision: "off", ask: false, installationId: null });
        // Plugin commands (events, windows) go to Tauri's plugins, not through `authorize`.
        // A call without options is a suite's mock handing a command on to the mock it
        // replaced; the page's own call, with its options, was checked on the way in.
        if (options !== undefined && !command.startsWith("plugin:") && sent !== String(host.number)) console.error(`datastratum-page-header: ${command} carried ${sent}`);
        return current.call(inner, command, args, options);
      };
    },
    set: (_, key, value) => Reflect.set(inner, key, value),
    has: (_, key) => key in inner,
  });
  Object.defineProperty(window, "__TAURI_INTERNALS__", {
    configurable: true, get: () => inner === undefined ? undefined : outer, set: value => { inner = value; },
  });
}
