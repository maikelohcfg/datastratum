export function hostIdentity(host: string) {
  if (!host.includes(":")) return host.toLowerCase();
  const bare = host.startsWith("[") && host.endsWith("]") ? host.slice(1, -1) : host;
  if (/^[a-f\d:.]+$/i.test(bare)) {
    try { return new URL("http://[" + bare + "]").hostname; } catch { /* Incomplete IP while editing. */ }
  }
  return host;
}
