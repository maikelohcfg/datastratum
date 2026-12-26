import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { KeyEditObservation, KeyEditReceipt } from "../../../packages/contracts/src/index";
import { base64, byteCount, editableText, escapedKey, formatBytes, hex, replacementBytes, sameBytes, type ByteFormat } from "./key-bytes";
import { Icon } from "./icons";
import { KeyName, Observation } from "./key-inspector";
import { keyAuthentication } from "./key-profile";
import type { KeyEditing, StringEdit } from "./key-edit";
import "./key-edit.css";

function KeyTarget({ edit, compact }: { edit: StringEdit; compact?: boolean }) {
  const review = edit.review, target = review?.target ?? edit.source.target, key = review?.key ?? edit.source.key;
  const address = target.host.includes(":") && !target.host.startsWith("[") ? "[" + target.host + "]" : target.host;
  const identity = target.engine.endsWith(" (configured)") ? target.engine.replace(" (configured)"," · configured only") : target.engine + " · reported";
  const authentication = keyAuthentication(target.keyUsername);
  return <div className="ks-key"><p className="ks-key-caption"><Icon name="key"/><span>Selected key</span><span>{byteCount(key.length)}</span></p>
    <h3 id="key-edit-name"><KeyName label={escapedKey(key)} empty={!key.length}/></h3>
    {!compact && <div role="group" aria-label={`Reviewed target · ${target.environment} · ${target.connectionName} · DB ${target.database} · ${authentication.label} ${authentication.value} · Key session ${target.sessionId} · revision ${target.connectionRevision} · ${identity}`}><div className="ks-target"><span className="target-tag">{target.environment}</span><strong>{target.connectionName}</strong><span>·</span><span>DB {target.database}</span></div>
      <div className="ks-target-facts"><span>{authentication.label} <bdi>{authentication.value}</bdi></span><span>Key session {target.sessionId} · revision {target.connectionRevision}</span><span>{identity}</span></div></div>}
    <details><summary>{compact ? "Key bytes" : "Key and endpoint details"}</summary><dl><dt>Key · Hex</dt><dd>{key.length ? hex(key) : "0 bytes"}</dd>
      <dt>Key · Base64</dt><dd>{key.length ? base64(key) : "0 bytes"}</dd>
      {!compact && <><dt>{review?.verifiedTls ? "Verified TLS endpoint" : "Endpoint"}</dt><dd>{address}:{target.port}</dd></>}</dl></details></div>;
}
function ByteCard({ label, bytes, format, after, id }: { label:string; bytes:number[]; format:ByteFormat; after?:boolean; id?:string }) {
  const value = formatBytes(bytes,format);
  const encoding = value === null ? "Hex" : format;
  const display = encoding === "UTF-8" ? JSON.stringify(value) : value ?? hex(bytes);
  return <div className="ks-bytes" data-after={!!after}><header><strong>{label}</strong><span>{encoding} · {byteCount(bytes.length)}</span></header>
    <code id={id} tabIndex={bytes.length > 24 ? 0 : undefined}>{bytes.length ? display : "Empty string"}</code></div>;
}
function Encodings({ label, format, set, disabled, textAllowed }: { textAllowed?: boolean; label:string; format:ByteFormat; set:(next:ByteFormat) => void; disabled?:boolean }) {
  return <div className="ks-choices" role="group" aria-label={label}>{(["Hex","Base64","UTF-8"] as const).filter(v => v !== "UTF-8" || textAllowed !== undefined).map(v => <button key={v}
    disabled={disabled || v === "UTF-8" && !textAllowed} aria-pressed={format === v} onClick={() => set(v)}>{v}</button>)}</div>;
}
function Comparison({ s, format, set }: { s:StringEdit; format:ByteFormat; set:(v:ByteFormat) => void }) {
  return <section aria-label="Reviewed byte comparison"><div className="ks-format"><h3>Value comparison</h3>
    <Encodings label="Comparison encoding" format={format} set={set} textAllowed={editableText(s.source.original) !== null && editableText(s.proposal) !== null}/></div><div className="ks-comparison">
    <ByteCard label="Captured value" bytes={s.review?.original ?? s.source.original} format={format}/>
    <ByteCard label="Proposed value" bytes={s.review?.proposed ?? s.proposal} format={format} after/></div></section>;
}
function Expiry() {
  return <div className="ks-expiry"><Icon name="clock"/><div><strong>Keep existing expiry</strong><p>The replacement retains the expiry in effect when the server writes it.</p></div></div>;
}
function Guard() {
  return <details className="ks-guard"><summary>What Apply checks</summary>
    <p>On the reviewed session, the host watches this key, checks its native type and complete original bytes, then requests an existing-key replacement with the current expiry. A change during the watch aborts the transaction.</p>
    <p>An earlier change that restored the same bytes can be indistinguishable. An earlier expiry change is preserved as it stands at write time.</p></details>;
}
function Notice({ title, children, tone = "warning" }: { title:string; children:ReactNode; tone?:"warning"|"success"|"neutral" }) {
  return <div className="ks-status" data-tone={tone} role="status" aria-label={title + (typeof children === "string" ? ". " + children : "")}>
    <h3><Icon name={tone === "success" ? "check" : tone === "neutral" ? "info" : "warning"}/>{title}</h3><p>{children}</p></div>;
}
function Button({ children, action, primary, quiet, disabled }: { children:ReactNode; action:() => void; primary?:boolean; quiet?:boolean; disabled?:boolean }) {
  return <button className={quiet ? "ks-quiet" : "kb-button" + (primary ? " kb-primary" : "")} disabled={disabled}
    onKeyDown={e => { if (e.repeat && (e.key === "Enter" || e.key === " ")) e.preventDefault(); }} onClick={e => { if (e.detail < 2) action(); }}>{children}</button>;
}

function Layout({ title, children, actions, back, escape, tool, focusInput, phase, fresh }: {
  title:string; children:ReactNode; actions:ReactNode; back:() => void; escape:() => void; tool?:ReactNode; focusInput?:boolean; phase:string; fresh?:KeyEditObservation;
}) {
  const h = useRef<HTMLHeadingElement>(null), scroll = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    scroll.current?.scrollTo(0,0);
    const pane = scroll.current;
    const field = focusInput ? pane?.querySelector<HTMLTextAreaElement>(".ks-replacement") : null;
    (field ?? h.current)?.focus({preventScroll:true});
    if (pane && field) {
      const end = field.getBoundingClientRect().bottom - pane.getBoundingClientRect().bottom;
      if (end > 0) pane.scrollTop += end + 10;
    }
  }, [phase,focusInput]);
  useLayoutEffect(() => { if (fresh) scroll.current?.querySelector<HTMLElement>("#key-fresh-heading")?.focus(); }, [fresh]);
  return <section className="kb-inspector ks-pane" data-phase={phase} aria-labelledby="key-edit-title" onKeyDown={e => {
    if (e.key === "Escape" && !e.nativeEvent.isComposing) { e.preventDefault(); e.stopPropagation(); if (!e.repeat) escape(); }
  }}><div className="browser-inspector-nav">
      <button type="button" onClick={back}><Icon name="arrowLeft"/>Back to keys</button></div>
    <div className="kb-inspector-scroll" ref={scroll}><header className="ks-title"><h2 id="key-edit-title" tabIndex={-1} ref={h}>{title}</h2>{tool}</header>
      {children}</div><footer className="ks-actions">{actions}</footer></section>;
}
function Entry({ s, edit, back }: { s:StringEdit; edit:KeyEditing; back:() => void }) {
  const [format,setFormat] = useState<ByteFormat>(() => s.input?.format ?? (editableText(s.proposal) ? "UTF-8" : "Hex"));
  const [text,setText] = useState(() => s.input?.text ?? formatBytes(s.proposal, format) ?? "");
  const [empty,setEmpty] = useState(() => s.input?.empty ?? (!s.proposal.length && (!sameBytes(s.proposal,s.source.original) || !!s.fromStaged)));
  const id = useId(), field = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => { edit.remember(s.source.id,{format,text,empty}); }, [s.source.id,format,text,empty]);
  const parsed = replacementBytes(text,format,empty), equal = !!parsed.bytes && sameBytes(parsed.bytes,s.source.original);
  const validation = parsed.problem ?? (equal ? "Unchanged · " + byteCount(parsed.bytes!.length)
    : byteCount(parsed.bytes!.length) + " · 4 KiB maximum");
  function convert(next: ByteFormat) {
    if (next === format) return;
    const converted = parsed.bytes ? formatBytes(parsed.bytes,next) : text ? null : "";
    if (converted !== null) { setText(converted); setFormat(next); }
    field.current?.focus();
  }
  function review() {
    if (!s.busy && parsed.bytes && !equal) void edit.stage(parsed.bytes, true);
  }
  return <Layout title="Edit string value" phase="edit" back={back} escape={edit.cancel} focusInput actions={<>
    <Button disabled={!!s.busy} action={edit.cancel}>Cancel</Button>
    <Button disabled={!!s.busy || !parsed.bytes || equal} quiet action={() => { if (parsed.bytes) void edit.stage(parsed.bytes); }}>Stage change</Button>
    <Button disabled={!!s.busy || !parsed.bytes || equal} primary action={review}>{s.busy ? "Preparing…" : "Review change…"}</Button></>}>
    <KeyTarget edit={s} compact/>
    <div className="ks-format"><label htmlFor={id}>{format === "UTF-8" ? "New value" : "Replacement bytes"}</label><Encodings label="Input encoding" textAllowed={!text || !!parsed.bytes && editableText(parsed.bytes) !== null} format={format} set={convert} disabled={empty || !!s.busy}/></div>
    <textarea id={id} className="ks-replacement" ref={field} aria-keyshortcuts="Control+Enter Meta+Enter"
      onKeyDown={event => {
        if (event.key === "Enter" && (event.ctrlKey || event.metaKey) && !event.nativeEvent.isComposing) {
          event.preventDefault(); event.stopPropagation();
          if (!event.repeat) review();
        }
      }} value={empty ? "" : text} onChange={e => setText(e.target.value)} disabled={empty || !!s.busy} spellCheck={false}
      autoComplete="off" autoCapitalize="none" aria-invalid={!!parsed.problem} aria-describedby={id + "-help " + id + "-validation"} placeholder={empty ? "Empty string · 0 bytes" : undefined}/>
    <p id={id + "-help"} className="ks-help">{format === "UTF-8" ? "Press ⌘ + Enter or Ctrl + Enter to review. Enter adds a line." : format === "Hex" ? "Use pairs of hexadecimal digits. Spaces between bytes are optional." : "Use standard Base64 on one line with its required padding."}</p>
    <label className="ks-empty"><input type="checkbox" checked={empty} disabled={!!s.busy} onChange={e => setEmpty(e.target.checked)}/>Use empty string (0 bytes)</label>
    <p id={id + "-validation"} className="ks-help" role="status" data-error={!!parsed.problem}>{validation}</p>
    {s.problem && <Notice title={s.problem.title}>{s.problem.text}</Notice>}
    <h3 className="ks-section-title">Original value</h3>
    <ByteCard label="Captured bytes" bytes={s.source.original} format={format}/><Expiry/></Layout>;
}
function resultNotice(s: StringEdit): {heading:string; title:string; text:string} {
  const r = s.receipt, code = r?.code ? " · " + r.code : "", cmd = r?.command ?? "Write";
  switch (r?.status) {
    case "applied": return {heading:"String change applied",title:"Replacement acknowledged",text:"The server acknowledged this reviewed replacement. The inspector still holds an earlier read."};
    case "unknown": return {heading:"Write outcome unknown",title:s.uncertainBridge ? "Native receipt unavailable" : "EXEC acknowledgement unavailable",
      text:s.uncertainBridge ? "The native write receipt could not be confirmed. This reviewed edit is locked. Verify the current value on a fresh session."
        : "The server’s acknowledgement could not be confirmed. This reviewed edit is locked. Verify the current value on a fresh session."};
    case "denied": return {heading:"Write permission denied",title:cmd + " denied" + code,text:r?.command === "WATCH" ? "The server denied the guard command before a write was queued." : "The server denied the reviewed operation. The replacement was not applied."};
    case "rejected": return r?.code === "ACTIVITY_UNAVAILABLE"
      ? {heading:"String change rejected",title:"Local activity journal unavailable",text:"The change was not sent. Inspect the current key before staging a new change."}
      : {heading:"String change rejected",title:cmd + " rejected" + code,text:"The reviewed replacement did not take effect. Inspect the current key before staging a new change."};
    case "missing": return {heading:"String change conflicted",title:"Key no longer exists",text:"The guarded read reported a missing key. An existing-key replacement was not applied."};
    case "type_changed": return {heading:"String change conflicted",title:"Native type changed",text:"The key no longer had the captured string type. The replacement was not applied."};
    case "watched": return {heading:"String change conflicted",title:"Key changed during WATCH",text:"The server aborted EXEC. A competing update, expiry change or removal can cause this result."};
    case "conflict": return {heading:"String change conflicted",title:"Original bytes changed",text:"The guarded read found different original bytes. The replacement was not applied."};
    default: return {heading:"Editing session ended",title:"Change was not sent",text:s.review
      ? "The original session ended before the replacement could be applied. Inspect this key on a new session, then stage and review a new change."
      : "Open a new session, start a scan and select this key. Edit string… restores your local input after a fresh inspection."};
  }
}
function Fresh({ f, s, format }: { f:KeyEditObservation; s:StringEdit; format:ByteFormat }) {
  const unknown = s.receipt?.status === "unknown", v = f.value, t = f.keyType;
  let observation: ReactNode;
  if (t.kind === "error") observation = <Notice title={"TYPE failed · " + t.code}>The fresh session could not confirm this key’s native type.</Notice>;
  else if (t.value === "none") observation = <Notice title="Key observed missing" tone="neutral">The fresh read reported no key at this exact name.</Notice>;
  else if (t.value !== "string") observation = <Notice title={"Observed type · " + t.value} tone="neutral">A string comparison is unavailable.</Notice>;
  else if (v.kind === "error") observation = <Notice title={(v.code === "NOPERM" ? "Verification denied · " : "GETRANGE failed · ") + v.code}>The fresh session could not read the key bytes.</Notice>;
  else if (v.kind === "skipped") observation = <Notice title="Value unavailable" tone="neutral">The fresh read returned no string value observation.</Notice>;
  else if (v.more) observation = <Notice title="Value exceeds 4 KiB" tone="neutral">Only the bounded prefix was observed. A complete comparison is unavailable.</Notice>;
  else {
    const disposition = sameBytes(v.bytes,s.proposal) ? "Matches proposed bytes" : sameBytes(v.bytes,s.source.original) ? "Matches captured bytes" : "Differs from both values";
    observation = <><p id="key-edit-disposition">{disposition}{unknown && " · Original outcome unknown"}</p>
      <ByteCard id="key-edit-observed-bytes" label="Observed bytes" bytes={v.bytes} format={format}/></>;
  }
  return <section className="ks-fresh" aria-label="Fresh key observation"><h3 id="key-fresh-heading" tabIndex={-1}>Fresh observation · Key session {f.sessionId}</h3>
    {f.identity === "configured_only" ? <Notice title="Original server identity unavailable" tone="neutral">The endpoint, account and database match the profile. INFO was denied on the original connection. This observation describes the configured endpoint.</Notice>
      : unknown && <p className="ks-help">The fresh connection matched the reviewed server run ID.</p>}{observation}</section>;
}
export function KeyEditPane({ edit, back }: { edit:KeyEditing; back:() => void }) {
  const s = edit.view!, [choice,set] = useState<{id?: string; format: ByteFormat}>();
  const readable = editableText(s.source.original) !== null && editableText(s.proposal) !== null;
  const format = choice && choice.id === s.review?.reviewId ? choice.format : readable && s.input?.format === "UTF-8" ? "UTF-8" : "Hex";
  if (s.phase === "edit") return <Entry key={s.source.id} s={s} edit={edit} back={back}/>;
  const busy = !!s.busy, actions = { disabled:busy }, forget = <Button {...actions} quiet action={edit.forget}>Discard change</Button>;
  const result = resultNotice(s), status = s.receipt?.status, unknown = status === "unknown";
  const compare = <Comparison s={s} format={format} set={format => set({id:s.review?.reviewId, format})}/>;
  if (s.phase === "inspected" && s.fresh) return <Layout title="Key inspector" phase="inspected" back={back} escape={back}
    tool={<Button {...actions} action={() => void edit.observe()}>Inspect again</Button>}
    actions={<Button disabled={busy || !s.fresh.captureId} primary action={edit.useFresh}>Edit string…</Button>}>
    <Observation r={s.fresh} bytes={s.fresh.key} snapshot/>{s.problem && <Notice title={s.problem.title}>{s.problem.text}</Notice>}</Layout>;
  if (s.phase === "result" || s.phase === "lost") {
    const eligible = !unknown && status !== "denied" && !!s.fresh?.captureId;
    const action = unknown ? s.busy ? "Verifying…" : s.fresh ? "Verify again in fresh session" : "Verify in fresh session"
      : s.busy ? "Reading…" : s.phase === "lost" || status === "session_lost" ? "Reinspect in new session" : "Inspect again";
    return <Layout title={result.heading} phase={result.heading} back={back} escape={back} fresh={s.fresh} actions={<>
      {!unknown && status !== "applied" && <>{forget}<span className="ks-spacer"/></>}
      {s.review && <Button {...actions} primary={!eligible} action={() => void edit.observe()}><Icon name="refresh"/>{action}</Button>}
      {!s.review && s.phase === "lost" && <Button {...actions} primary action={() => void edit.recoverEntry(back)}><Icon name="refresh"/>{busy ? "Opening session…" : "Reinspect in new session"}</Button>}
      {eligible && <Button {...actions} primary action={edit.useFresh}>Use fresh read for new edit</Button>}</>}>
      <KeyTarget edit={s}/><Notice title={result.title} tone={status === "applied" ? "success" : "warning"}>{result.text}</Notice>{compare}
      {s.problem && <Notice title={s.problem.title}>{s.problem.text}</Notice>}{s.fresh && <Fresh s={s} f={s.fresh} format={format}/>}</Layout>;
  }
  const staged = s.phase === "staged";
  return <Layout title={staged ? "Key inspector" : "Review string change"} phase={s.phase} back={back} escape={staged ? back : edit.cancel} actions={<>
    {forget}<span className="ks-spacer"/><Button {...actions} action={edit.form}>{staged ? "Edit staged bytes" : "Back to edit"}</Button>
    <Button {...actions} primary action={staged ? edit.review : () => void edit.apply()}>{!staged && <Icon name="check"/>}{staged ? "Review change" : busy ? "Applying…" : "Apply change"}</Button></>}>
    <KeyTarget edit={s}/>{staged && <div className="ks-staged" role="status" aria-label="String change staged"><strong>String change staged</strong><p>Review the replacement before sending it to the server.</p></div>}
    {compare}<Expiry/>{!staged && <Guard/>}{s.busy === "apply" && <Notice title="Applying change…" tone="neutral">Waiting for the native transaction outcome.</Notice>}</Layout>;
}
export function EditConfirmation({ edit }: {edit:KeyEditing}) {
  const dialog = useRef<HTMLDialogElement>(null), c = edit.confirmation!;
  useLayoutEffect(() => { const sheet = dialog.current!, previous = document.activeElement; sheet.showModal(); sheet.querySelector("button")?.focus();
    return () => { sheet.close(); if (previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length) previous.focus(); }; }, []);
  return <dialog className="ks-confirm" ref={dialog} aria-labelledby="ks-confirm-title" onCancel={e => { e.preventDefault(); edit.keep(); }}>
    <h2 id="ks-confirm-title">{c.title}</h2><p>{c.text}</p><footer><Button action={edit.keep}>{c.keep}</Button><Button primary action={c.proceed}>{c.action}</Button></footer></dialog>;
}
export const receiptLabels: Record<KeyEditReceipt["status"],string> = {applied:"Applied",conflict:"Conflict",missing:"Conflict",type_changed:"Conflict",watched:"Conflict",
  denied:"Permission denied",rejected:"Rejected",unknown:"Outcome unknown",session_lost:"Session ended"};
