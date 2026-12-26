import { memo, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import { Icon, type IconName } from "./icons";
import type { KeyInspection } from "../../../packages/contracts/src/index";
import type { KeyRead } from "./key-read";
import type { KeyEditing } from "./key-edit";
import { base64, byteCount, decodedText, editableText, escapedKey, hex, replacementBytes } from "./key-bytes";
export const KeyName = memo(function KeyName({ label, empty, emptyLabel = "Empty key" }: { label: string; empty: boolean; emptyLabel?: string }) {
  if (empty) return <em className="kb-empty-key">{emptyLabel}</em>;
  // A full 128 KiB batch can contain alternating printable and escaped bytes. Keep the list DOM bounded.
  if (label.length > 256) return <>{label}</>;
  return <>{label.split(/((?:(?:\\x[\dA-F]{2}|\\\\))+)/g).map((part, i) => i % 2 ? <span key={i} className="kb-escape">{part}</span> : part)}</>;
});

export function KeyState({ title, body, icon, warning, children }: { title: string; body: string; icon: IconName; warning?: boolean; children?: ReactNode }) {
  return <div className="kb-state" data-warning={!!warning}><span className="kb-state-icon"><Icon name={icon}/></span>
    <h3>{title}</h3><p>{body}</p>{children}</div>;
}
function escapedText(text: string) {
  return Array.from(text, char => {
    if (char === "\\") return "\\\\";
    if (char === "\n") return "\\n";
    if (char === "\r") return "\\r";
    if (char === "\t") return "\\t";
    return /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(char) ? "\\u{" + char.codePointAt(0)!.toString(16).toUpperCase() + "}" : char;
  }).join("");
}
const HexTable = memo(function HexTable({ bytes, field }: { bytes: number[]; field?: boolean }) {
  const rows: ReactNode[] = [];
  for (let i = 0; i < bytes.length; i += 8) {
    const part = bytes.slice(i, i + 8);
    rows.push(<tr key={i}><td>{i.toString(16).toUpperCase().padStart(4, "0")}</td><td>{hex(part)}</td>
      <td>{part.map(b => b >= 32 && b <= 126 ? String.fromCharCode(b) : "·").join("")}</td></tr>);
  }
  return <table className="kb-hex" aria-label={field ? "Returned hexadecimal field value" : "Returned hexadecimal bytes"}><thead><tr>{["Offset", "Hex bytes", "ASCII"].map(v => <th scope="col" key={v}>{v}</th>)}</tr></thead>
    <tbody>{rows}</tbody></table>;
});
const modes = ["Hex", "Base64", "UTF-8"] as const;
type Mode = typeof modes[number];
type InlineText = { text: string; dirty: boolean; disabled: boolean; invalid: boolean;
  change: (text: string) => void; review: () => void };
export function ByteViews({ bytes, more=false, snapshot, field=false, inline }: { inline?: InlineText; bytes: number[]; more?: boolean; snapshot?: boolean; field?: boolean }) {
  const text = useMemo(() => decodedText(bytes), [bytes]);
  const [mode, setMode] = useState<Mode>(() => inline || !more && text && !/[^\P{Cc}\n\t\r]/u.test(text) ? "UTF-8" : "Hex");
  const panel = useRef<HTMLDivElement>(null);
  const prefix = field ? "hash-byte-" : "kb-byte-", panelId = field ? "hash-value-bytes" : "bytes-panel";
  useLayoutEffect(() => { panel.current?.scrollTo(0, 0); }, [mode]);
  function key(event: KeyboardEvent<HTMLDivElement>) {
    const valid = modes.filter(m => m !== "UTF-8" || text !== null), index = valid.indexOf(mode);
    const next = event.key === "Home" ? 0 : event.key === "End" ? valid.length - 1 : event.key === "ArrowRight" ? (index + 1) % valid.length
      : event.key === "ArrowLeft" ? (index + valid.length - 1) % valid.length : null;
    if (next === null) return;
    event.preventDefault(); setMode(valid[next]); document.getElementById(prefix + valid[next])?.focus();
  }
  const typing = inline && mode === "UTF-8";
  const note = typing ? "Edit here. Ctrl or ⌘ + Enter opens review. The expiry is kept." : !bytes.length ? field ? "HGET returned a zero-length bulk string." : snapshot ? "The snapshot contained an empty string." : "An empty string and a key that disappeared after TYPE can both return zero bytes."
    : (mode === "Base64" ? field ? "Base64 encodes the complete returned field value." : "Base64 encodes the displayed bytes." : mode === "UTF-8" ? "Control characters and backslashes are escaped." : "Dots in the ASCII column represent nonprintable bytes.")
      + (more ? " More bytes were observed beyond this prefix." : text === null && mode === "Hex" ? " UTF-8 is unavailable for this sequence." : "");
  return <><div className="kb-byte-tabs" role="tablist" aria-label={field ? "Field value encoding" : "String byte representation"} onKeyDown={key}>
    {modes.map(m => <button id={prefix + m} key={m} role="tab" aria-selected={m === mode} aria-controls={panelId} tabIndex={m === mode ? 0 : -1}
      disabled={!!inline?.dirty || m === "UTF-8" && text === null} title={m === "UTF-8" && text === null ? "These returned bytes do not form valid UTF-8." : undefined} onClick={() => setMode(m)}>{m}</button>)}</div>
    <div id={panelId} className="kb-byte-panel" ref={panel} role="tabpanel" tabIndex={typing ? -1 : 0} aria-labelledby={prefix + mode}>
      {typing && inline ? <textarea className="kb-inline-value" aria-label="String value" spellCheck={false} autoComplete="off"
        autoCapitalize="none" readOnly={inline.disabled} value={inline.text} onChange={event => inline.change(event.target.value)}
        aria-invalid={inline.invalid} aria-describedby="encoding-note" aria-keyshortcuts="Control+Enter Meta+Enter"
        onKeyDown={event => {
          if (event.key === "Enter" && (event.ctrlKey || event.metaKey) && !event.nativeEvent.isComposing) {
            event.preventDefault(); event.stopPropagation();
            if (!event.repeat) inline.review();
          }
        }}/> : !bytes.length ? <p className="kb-encoded">{field ? "Empty value · 0 bytes" : "0 bytes returned"}</p> : mode === "Hex" ? <HexTable bytes={bytes} field={field}/>
        : <pre className="kb-encoded">{mode === "Base64" ? base64(bytes) : escapedText(text ?? "")}</pre>}</div>
    <p id={field ? "hash-encoding-note" : "encoding-note"} className="kb-note">{note}</p></>;
}
function ValueState({ title, body, warning = false }: { title: string; body: string; warning?: boolean }) {
  return <div id="value-state" className="kb-value-state" data-warning={warning}><strong>{title}</strong>{body}</div>;
}
function duration(ms: string) {
  const n = BigInt(ms);
  if (n < 60_000n) return null;
  const minutes = n / 60_000n;
  if (minutes < 60n) return minutes + " min " + (n / 1000n % 60n) + " s";
  if (minutes < 1440n) return minutes / 60n + " h " + minutes % 60n + " min";
  return minutes / 1440n + " d " + (minutes / 60n % 24n) + " h";
}

export function Observation({ r, bytes, snapshot = false, browse, inline }: { inline?: InlineText; r: Pick<KeyInspection,"keyType"|"ttl"|"value">; bytes: number[]; snapshot?: boolean; browse?:() => void }) {
  const label = useMemo(() => escapedKey(bytes), [bytes]), [rawKey, setRawKey] = useState(false);
  const observedType = r.keyType.kind === "value" ? r.keyType.value : null;
  const typeReply = r.keyType.kind === "value" ? r.keyType.value : r.keyType.code;
  const ttlReply = r.ttl.kind === "value" ? r.ttl.value : r.ttl.code;
  const typeLabel = observedType ?? (typeReply === "NOPERM" ? "Access denied" : "Unavailable");
  const ttlLabel = r.ttl.kind === "error" ? ttlReply === "NOPERM" ? "Access denied" : "Unavailable" : ttlReply === "-1" ? "Persistent"
    : ttlReply === "-2" ? "Missing" : BigInt(ttlReply).toLocaleString("en-US") + " ms";
  const remaining = r.ttl.kind === "value" ? duration(ttlReply) : null;
  const value = r.value;
  const missing = observedType === "none" || r.ttl.kind === "value" && ttlReply === "-2";
  const changed = value.kind === "error" && value.code === "WRONGTYPE";
  const caption = value.kind === "bytes" ? value.more ? "First 4,096 bytes · More bytes observed" : byteCount(value.bytes.length) + " returned"
    : value.kind === "error" && value.code === "NOPERM" ? "Request denied" : "";
  const notices = changed ? ["Type changed during inspection", "TYPE returned string. " + (ttlReply === "-2" ? "PTTL reported a missing key. " : "") + "GETRANGE then returned WRONGTYPE."]
    : observedType === "none" && r.ttl.kind === "value" && ttlReply !== "-2" ? ["Key changed during inspection", "TYPE found no key. PTTL then observed an existing key."]
    : ttlReply === "-2" && value.kind === "bytes" && value.bytes.length ? ["Key changed during inspection", "PTTL found no key. GETRANGE then returned value bytes."]
    : missing ? ["Key no longer present", "The key was returned by SCAN and was missing when inspected."] : null;
  return <div id="evidence">
    <div className="kb-identity"><p className="kb-identity-caption"><Icon name="key"/>Selected key<span id="key-size">{byteCount(bytes.length)}</span></p>
      <h3 id="key-name"><KeyName label={label} empty={!bytes.length}/></h3>
      <details id="raw-key" onToggle={e => setRawKey(e.currentTarget.open)}><summary>Key bytes<Icon name="chevron"/></summary>
        {rawKey && <div className="kb-raw"><span>Hex</span><code id="raw-hex">{bytes.length ? hex(bytes) : "0 bytes"}</code>
          <span>Base64</span><code id="raw-base">{bytes.length ? base64(bytes) : "0 bytes"}</code></div>}</details></div>
    <div className="kb-meta-pair"><div className="kb-metadata" data-problem={r.keyType.kind === "error"}><span><Icon name="nativeType"/>Native type</span>
      <strong id="type-label">{typeLabel}</strong><code id="type-reply">{"TYPE → " + typeReply}</code></div>
      <div className="kb-metadata" data-problem={r.ttl.kind === "error"}><span><Icon name="clock"/>Time to live</span>
        <strong id="ttl-label">{remaining ? "≈ " + remaining : ttlLabel}</strong><code id="ttl-reply" title={ttlLabel}>{"PTTL → " + ttlReply}</code></div></div>
    {notices && <div id="detail-alert" className="kb-detail-alert" role="status" aria-label={notices.join(". ")}><strong>{notices[0]}</strong>{notices[1]}</div>}
    {browse ? <div className="kh-entry"><div><h3>Hash fields</h3><p>Scan field names, then choose a field to read its value.</p></div>
      <button className="kb-button kb-primary" id="kb-browse-fields" onClick={browse}><Icon name="table"/>Browse fields</button></div>
      : <section className="kb-value" aria-labelledby="value-title"><header><div><h3 id="value-title">String value</h3><p id="value-caption">{caption}</p></div>
      {value.kind !== "skipped" && <span className="kb-range">GETRANGE</span>}</header>
      {value.kind === "bytes" ? <ByteViews bytes={value.bytes} more={value.more} snapshot={snapshot} inline={inline}/> : changed ?
        <ValueState title="Value unavailable" body="Inspect again to read the current native type."/> : value.kind === "error" ?
        <ValueState title={(value.code === "NOPERM" ? "GETRANGE permission denied" : "GETRANGE failed") + " · " + value.code} warning
          body={value.code === "NOPERM" ? "The server denied access to the value bytes." : "Inspect again to make a fresh observation."}/> : missing ?
        <ValueState title="Value unavailable" body="Inspect again to make a fresh observation."/> : r.keyType.kind === "error" ?
        <ValueState title="Native type unavailable" warning body={(typeReply === "NOPERM" ? "The server denied TYPE." : "TYPE returned " + typeReply + ".") + " A string read requires an observed string type."}/> :
        observedType !== "string" ? <ValueState title={"Native " + observedType + " key"} body="This browser previews string values. The native type and expiry appear above."/> :
        <ValueState title="Value unavailable" body="The native session did not return value bytes."/>}
    </section>}{!browse && <p className="kb-observation"><Icon name="info"/>{snapshot ? "Native type and value were read together. Expiry was observed separately." : "Type, expiry and value are observed separately."}</p>}
  </div>;
}

export function KeyInspector({ read, edit, back, again, region, browse, remove, navigation }: { navigation: ReactNode; remove?: () => void; read: KeyRead; edit: KeyEditing; back: () => void; again: () => void; region: RefObject<HTMLElement | null>; browse?:() => void }) {
  const { detail, ended, scan } = read, selected = detail && scan.page?.keys[detail.index];
  const scroll = useRef<HTMLDivElement>(null);
  const evidence = detail?.evidence, reason = evidence && selected ? edit.blockReason(evidence,selected) : "";
  const draft = edit.view?.inline ? edit.view : null;
  const original = !reason && evidence?.value.kind === "bytes" ? editableText(evidence.value.bytes) : null;
  const text = draft?.input?.text ?? original;
  const value = draft && text !== null ? replacementBytes(text, "UTF-8", false) : null;
  const issue = draft && !text ? "Use the full editor to confirm an empty string." : value?.problem;
  function review() {
    if (draft && !draft.busy && value?.bytes) void edit.stage(value.bytes, true);
  }
  const inline: InlineText | undefined = selected && evidence && original !== null && text !== null && !ended
    ? { text, dirty: !!draft, disabled: !!draft?.busy || (!draft && !remove), invalid: !!issue,
        change: proposed => edit.typeInPlace(evidence, selected, proposed), review } : undefined;
  useLayoutEffect(() => { if (detail?.reading) scroll.current?.scrollTo(0, 0); }, [detail]);
  return <section className="kb-inspector" ref={region} tabIndex={-1} aria-labelledby="inspect-title" onKeyDown={e => {
    if (e.key === "Escape" && !e.nativeEvent.isComposing) { e.preventDefault(); e.stopPropagation(); if (draft) edit.cancel(); else back(); }
  }}>{navigation}
    <div className="kb-inspector-scroll" ref={scroll}><header className="kb-pane-heading kb-detail-heading">
      <h2 id="inspect-title">Key inspector</h2><button className="kb-button" id="kb-inspect-again" disabled={!detail || detail.reading || ended || !!draft} onClick={again}><Icon name="refresh"/>Inspect again</button></header>
      {detail?.reading ? <KeyState title="Inspecting key" body="Reading the selected key on this session." icon="key"/>
        : detail?.error ? <KeyState title="Key inspection failed" body={detail.error.message + (detail.error.code ? " · " + detail.error.code : "")} icon="warning" warning/>
        : evidence && selected ? <><Observation r={evidence} bytes={selected} browse={browse} inline={inline}/>
          {reason && !browse && <div className="ks-status" data-tone="neutral" role="status" aria-label={"Editing unavailable. " + reason}><h3>Editing unavailable</h3><p>{reason}</p></div>}
          {!browse && read.owner.engine.endsWith(" (configured)") && <div className="ks-status" data-tone="neutral"><h3>Configured engine only</h3>
            <p>INFO was denied. Apply uses this authenticated socket. A fresh connection cannot independently confirm the original server.</p></div>}</> : <KeyState title={ended ? "Inspector unavailable" : "Select a key"}
          body={ended ? "A new session starts with a fresh scan." : "Choose a returned key to inspect its bytes, native type and expiry."} icon="key"/>}
    </div>{draft ? <>
      {(issue || draft.problem) && <p className="kb-inline-error" role="alert">{issue ?? draft.problem?.text}</p>}
      <footer className="ks-actions">
        <button className="kb-button" disabled={!!draft.busy} onClick={edit.cancel}>Cancel</button>
        <button className="ks-quiet" disabled={!!draft.busy} onClick={edit.fullEditor}>Full editor</button>
        <button className="kb-button kb-primary" disabled={!!draft.busy || !value?.bytes} onClick={review}>
          {draft.busy ? "Preparing…" : "Review change…"}</button>
      </footer></> : evidence && selected && <footer className="ks-actions">
      <button className="kb-button nosql-delete" disabled={!remove} onClick={remove}><Icon name="trash"/>Delete key…</button>
      {!browse && <button id="kb-edit-string" className="kb-button kb-primary" disabled={!!reason} onClick={() => edit.start(evidence,selected)}><Icon name="edit"/>Edit string…</button>}</footer>}</section>;
}
