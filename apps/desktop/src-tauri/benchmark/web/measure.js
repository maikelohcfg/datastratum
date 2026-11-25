"use strict";

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true });
const invoke = window.__TAURI__.core.invoke;

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

function scalar(value, kind, expected) {
  assert(value?.kind === kind && value.value === expected, "incorrect " + kind + " value");
}

function validate(page, pageIndex, settings) {
  assert(Array.isArray(page.rows) && page.rows.length === settings.rows, "incorrect row count");
  const wide = settings.shape === "wide";
  for (let i = 0; i < page.rows.length; i++) {
    const n = pageIndex * settings.rows + i;
    const row = page.rows[i];
    assert(Array.isArray(row) && row.length === (wide ? 9 : 3), "incorrect column count");
    const exactId = String(9007199254740993n + BigInt(n));
    scalar(row[0], "int64", exactId);
    scalar(row[1], "decimal", "12345678901234567890." + String(n).padStart(8, "0"));
    scalar(row[2], "bool", n % 2 === 0);
    if (wide) {
      scalar(row[3], "text", "row " + n + " café \"quoted\"\n" + "abcdef".repeat(64));
      assert(row[4].kind === "bytes" && row[4].value.length === 128, "incorrect binary cell");
      for (let j = 0; j < 128; j++) assert(row[4].value[j] === (n + j) % 251, "incorrect byte");
      const seconds = String(n % 60).padStart(2, "0");
      scalar(row[5], "temporal", "2026-11-25T12:34:" + seconds + "." + String(n).padStart(6, "0") + "Z");
      scalar(row[6], "json", '{"id":' + exactId + "}");
      scalar(row[7], n % 3 === 0 ? "null" : "text", n % 3 === 0 ? undefined : "");
      scalar(row[8], "uint64", String(18446744073709551615n - BigInt(n)));
    }
  }
  const rowsJson = JSON.stringify(page.rows, ["kind", "value"]);
  assert(encoder.encode(rowsJson).byteLength === page.encodedBytes, "incorrect encoded row bytes");
}

function checksum(bytes) {
  let hash = 0x811c9dc5;
  for (const byte of bytes) hash = Math.imul(hash ^ byte, 0x01000193);
  return hash >>> 0;
}

async function run() {
  const settings = await invoke("bench_settings");
  const samples = [];
  for (let i = 0; i <= settings.repeats; i++) {
    const index = i % settings.pages;
    const start = performance.now();
    const received = await invoke("bench_page", { index });
    const endReceive = performance.now();
    let page, wire;
    if (settings.transport === "binary") {
      assert(received instanceof ArrayBuffer, "binary IPC did not return an ArrayBuffer");
      wire = new Uint8Array(received);
      page = JSON.parse(decoder.decode(wire));
    } else {
      page = received;
    }
    const endDecode = performance.now();
    validate(page, index, settings);
    if (!wire) {
      const json = JSON.stringify(page, ["rows", "encodedBytes", "kind", "value"]);
      wire = encoder.encode(json);
    }
    samples.push({ index, rows: page.rows.length, bytes: wire.byteLength, checksum: checksum(wire),
      receivedMs: endReceive - start, decodedMs: endDecode - start });
  }
  await invoke("bench_finish", { report: { userAgent: navigator.userAgent, samples } });
}

run().catch((error) => invoke("bench_fail", { reason: String(error) }));
