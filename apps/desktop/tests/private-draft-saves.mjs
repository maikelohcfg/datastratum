import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";

// Exercise the actual debounced editor controller while varying native reply delivery.
const root = fileURLToPath(new URL("../", import.meta.url));
const modules = await createServer({ root, configFile: false, appType: "custom",
  // This test only loads two modules through SSR. Avoid starting a background
  // optimization of the entire desktop bundle while the test is shutting down.
  optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, ws: false, watch: null }, logLevel: "error" });
try {
  const { PrivateDraftSession } = await modules.ssrLoadModule("/src/private-draft-session.ts");
  const { privateDraftApi: api } = await modules.ssrLoadModule("/src/private-draft-native.ts");
  const target = { sessionId: "catalog", connectionRevision: 1, environmentLaunched: false };
  const records = new Map(), receipts = new Map();
  let creates = 0, updates = 0, reads = 0, lose = "", pending, refuse = false;
  api.prepare = async () => "generation";
  api.create = async (_session, _editor, request, _generation, title, source) => {
    if (refuse) throw { kind: "limit" };
    const id = receipts.get(request) ?? "file-" + ++creates;
    const summary = { id, title, version: 1, updatedAtMs: 1, connectionRevision: 1 };
    records.set(id, { summary, source });
    receipts.set(request, id);
    if (lose === "create") { lose = ""; throw new Error("interrupted reply"); }
    return summary;
  };
  api.read = async (_session, _revision, id) => {
    reads++;
    if (!records.has(id)) throw { kind: "missing" };
    return records.get(id);
  };
  api.receipt = async (_session, _editor, request) => {
    reads++;
    return records.get(receipts.get(request)) ?? null;
  };
  api.update = async (_session, _editor, id, expected, source) => {
    const old = records.get(id);
    if (old?.summary.version !== expected) throw { kind: "conflict" };
    const summary = { ...old.summary, version: expected + 1 };
    records.set(id, { source, summary });
    updates++;
    if (pending) { const wait = pending; pending = null; await wait.promise; }
    if (lose === "update") { lose = ""; throw new Error("interrupted reply"); }
    return summary;
  };
  const session = new PrivateDraftSession(target, "one", "query-1.sql", "", null);
  const source = "\uFEFF-- unfinished 🐘\r\nSELECT 'typed literal', :unbound\r\nWHERE ";
  session.edit(source);
  assert.equal(await session.flush(), true);
  assert.equal(creates, 0);

  lose = "create";
  session.keep();
  assert.equal(await session.flush(), false);
  assert.equal(session.snapshot().phase, "unknown");
  await session.check();
  assert.equal(session.snapshot().phase, "saved");
  assert.equal(records.get("file-1").source, source);
  assert.deepEqual([creates, reads, updates], [1, 1, 0]);

  let release;
  pending = { promise: new Promise(resolve => { release = resolve; }) };
  session.edit(source + "x");
  const closing = session.flush();
  session.edit(source + "xy");
  release();
  assert.equal(await closing, true);
  assert.equal(records.get("file-1").source, source + "xy");
  assert.equal(updates, 2);

  lose = "update";
  session.edit(source + "xyz");
  assert.equal(await session.flush(), false);
  const before = updates;
  await session.check();
  assert.equal(updates, before);
  assert.equal(session.snapshot().phase, "saved");

  const stored = records.get("file-1").summary;
  records.set("file-1", { summary: { ...stored, version: stored.version + 1 }, source: "edit from a second window" });
  session.edit("my concurrent edit");
  assert.equal(await session.flush(), false);
  assert.equal(session.snapshot().phase, "conflict");
  assert.equal((await session.compare()).source, "edit from a second window");
  session.keep(true);
  assert.equal(await session.flush(), true);
  assert.equal(records.get("file-2").source, "my concurrent edit");
  assert.equal(records.get("file-1").source, "edit from a second window");
  session.remove("file-2");
  assert.equal(session.snapshot().phase, "temporary");

  refuse = true;
  session.keep();
  assert.equal(await session.flush(), false);
  assert.equal(session.snapshot().phase, "failed");
  refuse = false;
  session.edit("corrected");
  session.retry();
  assert.equal(await session.flush(), true);
  assert.equal(records.get("file-3").source, "corrected");
  session.dispose();
  console.log("Private draft saves passed: opt-in, exact text, interrupted replies, queued changes, conflicts and corrected retries.");
} finally {
  await modules.close();
}
