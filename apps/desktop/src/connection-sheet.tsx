import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ProfileCheck, ProfileDraft, ProfileFields, WorkbenchContext } from "../../../packages/contracts/src/index";
import { ConnectionPath, ProfilePanel, TransportPanel, validateFields, type SettingsTab } from "./connection-fields";
import { Icon } from "./icons";
import { navigateTabs } from "./layout";
import { closedProfileMessage, type SessionContext, type Target } from "./native";
import { profileApi } from "./profiles";
import "./connection-sheet.css";

type SheetProps = {
  profileId: string | null; context: SessionContext; close: () => void; reload: () => Promise<void>;
  accept: (context: WorkbenchContext) => void; disconnect: (target: Target) => Promise<boolean>;
};
type Note = { title: string; message: string; tone: "info" | "pass" | "warn" | "error"; code?: string | null; action?: SettingsTab };
const safeMessage = (error: unknown) => typeof error === "string" ? error : "The native operation could not be completed.";
function hostIdentity(host: string) {
  if (!host.includes(":")) return host.toLowerCase();
  const bare = host.startsWith("[") && host.endsWith("]") ? host.slice(1, -1) : host;
  if (/^[a-f\d:.]+$/i.test(bare)) {
    try { return new URL("http://[" + bare + "]").hostname; } catch { /* Incomplete IP while editing. */ }
  }
  return host;
}
const sshScope = (v: ProfileFields) => v.ssh ? JSON.stringify([hostIdentity(v.ssh.host), v.ssh.port, v.ssh.username]) : null;
const credentialScope = (v: ProfileFields) => JSON.stringify([hostIdentity(v.host), v.port, v.database, v.username, v.storage, sshScope(v)]);

function checkNote(result: ProfileCheck, pin: boolean): Note {
  const common = { message: result.message, code: result.sqlstate };
  switch (result.status) {
    case "ok": return { ...common, title: pin ? "Host key verified" : "Connection test passed", tone: "pass" };
    case "needs_host_key": return { ...common, title: "SSH host trust required", tone: "warn", action: "trust" };
    case "changed_host_key": return { ...common, title: "Connection blocked · SSH host key changed", tone: "error", action: "trust" };
    case "tls_error": return { ...common, title: "Database TLS verification failed", tone: "error", action: "trust" };
    case "auth_error": return { ...common, title: "Database authentication failed", tone: "error", action: "profile" };
    case "unavailable": return { ...common, title: "Connection check unavailable", tone: "warn" };
    case "error": return { ...common, title: pin ? "Host key verification failed" : "Connection test failed", tone: "error" };
  }
}

export function ConnectionSheet({ profileId, close, ...props }: SheetProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  const lease = useRef<string | null>(null);
  const [draft, setDraft] = useState<ProfileDraft | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useLayoutEffect(() => {
    const previous = document.activeElement;
    const panel = dialog.current!;
    panel.showModal();
    document.getElementById("close-profile")?.focus();
    return () => {
      panel.close();
      if (previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length) previous.focus();
      else (document.getElementById("new-connection") ?? document.getElementById("open-commands"))?.focus();
    };
  }, []);
  useEffect(() => {
    let current = true;
    setError(null);
    void profileApi.open(profileId).then(value => {
      if (!current) { void profileApi.discard(value.draftId).catch(() => {}); return; }
      if (value.profileId !== profileId) {
        void profileApi.discard(value.draftId).catch(() => {});
        setError("The native draft belongs to a different profile.");
        return;
      }
      lease.current = value.draftId;
      setDraft(value);
    }, (reason: unknown) => { if (current) setError(safeMessage(reason)); });
    return () => {
      current = false;
      if (lease.current) { void profileApi.discard(lease.current).catch(() => {}); lease.current = null; }
    };
  }, [profileId, attempt]);

  async function closeDraft() {
    if (lease.current) { await profileApi.discard(lease.current); lease.current = null; }
    close();
  }
  return <dialog className="profile-sheet" ref={dialog} aria-labelledby="sheet-title"
    onCancel={event => { event.preventDefault(); document.getElementById("close-profile")?.click(); }}>
    {draft ? <SheetContents initial={draft} {...props} close={closeDraft} /> : <>
      <header className="sheet-head"><div className="title-icon"><Icon name="database" /></div>
        <div><div className="eyebrow">PostgreSQL</div><h1 id="sheet-title">{profileId ? "Edit connection" : "New connection"}</h1></div>
        <button id="close-profile" className="icon-button" aria-label="Close connection setup" onClick={close}><Icon name="close" /></button></header>
      <div className="sheet-pending" role="status">{error ?? "Opening connection profile…"}
        {error && <button className="btn small" onClick={() => setAttempt(n => n + 1)}>Try again</button>}</div>
    </>}
  </dialog>;
}

function SheetContents({ initial, context, close, reload, accept, disconnect }: {
  initial: ProfileDraft; context: SessionContext; close: () => Promise<void>;
  reload: () => Promise<void>; accept: (context: WorkbenchContext) => void; disconnect: (target: Target) => Promise<boolean>;
}) {
  const [draft, setDraft] = useState(initial);
  const [fields, setFields] = useState(initial.fields);
  const [savedFields, setSavedFields] = useState(initial.fields);
  const [tab, setTab] = useState<SettingsTab>("profile");
  const [storageOpen, setStorageOpen] = useState(!initial.vaultAvailable && initial.fields.storage === "native");
  const [check, setCheck] = useState<ProfileCheck | null>(null);
  const [observation, setObservation] = useState<ProfileCheck | null>(null);
  const [observedPin, setObservedPin] = useState<{ scope: string | null; fingerprint: string } | null>(null);
  const [expected, setExpected] = useState("");
  const [note, setNote] = useState<Note | null>(null);
  const [busy, setBusy] = useState("");
  const working = useRef(false);
  const wasActive = useRef(false);
  const confirm = useRef<HTMLDialogElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const activeTarget = context.state === "connected" ? context.target : null;
  const active = !!draft.profileId && activeTarget?.connectionId === draft.profileId;
  const unknown = context.state === "loading" || context.state === "unavailable";
  const differentActive = !!activeTarget && !active;
  const locked = active || !!busy || (unknown && !!draft.profileId);
  const fieldsEdited = JSON.stringify(savedFields) !== JSON.stringify(fields);
  const dirty = draft.credentialPending || fieldsEdited;
  const needsSave = !draft.profileId || dirty;
  const attached = draft.credentialAttached && credentialScope(draft.fields) === credentialScope(fields);
  const scope = sshScope(fields);
  const pinned = observation?.pinnedFingerprint ?? (observedPin?.scope === scope ? observedPin.fingerprint : null)
    ?? (scope && scope === sshScope(draft.fields) ? draft.pinnedFingerprint : null);
  const failedCheck = !!check && check.status !== "ok";
  const trustBlocked = !!fields.ssh && (observation?.status === "needs_host_key" || observation?.status === "changed_host_key");
  const sessionOverride = attached && draft.credentialSessionOverride;
  const noVault = fields.storage === "native" && !draft.vaultAvailable && !sessionOverride;
  const unconfirmed = draft.credentialOutcomeUnconfirmed;

  useLayoutEffect(() => { document.getElementById("close-profile")?.focus(); }, []);
  useEffect(() => { if (scroller.current) scroller.current.scrollTop = 0; }, [tab]);
  useEffect(() => {
    if (active) { wasActive.current = true; return; }
    if (context.state === "disconnected") { wasActive.current = false; return; }
    if (!wasActive.current || context.state !== "profile_closed" || busy) return;
    wasActive.current = false;
    if (!dirty && !unconfirmed) void close().catch(() => setNote({ title: "Session closed", message: closedProfileMessage(context.changed), tone: "warn" }));
    else setNote({ title: "Session closed", message: closedProfileMessage(context.changed), tone: "warn" });
  }, [active, context, busy, dirty, unconfirmed, close]);
  function change(next: ProfileFields) {
    if (locked || working.current) return;
    if (sshScope(next) !== scope) { setObservation(null); setExpected(""); }
    setFields(next); setCheck(null); setNote(null);
  }
  function showTab(next: SettingsTab, focus?: string) {
    setTab(next);
    if (focus) requestAnimationFrame(() => document.getElementById(focus)?.focus());
  }
  function valid() {
    const problem = validateFields(fields);
    if (!problem) return true;
    setNote({ title: "Check the connection fields", message: problem.message, tone: "warn" });
    showTab(problem.tab, problem.id);
    return false;
  }
  async function perform(label: string, operation: () => Promise<void>) {
    if (working.current) return;
    working.current = true; setBusy(label);
    try { await operation(); } catch (reason) {
      setNote({ title: label + " could not complete", message: safeMessage(reason), tone: "error" });
    } finally { working.current = false; setBusy(""); }
  }
  function closeRequested() {
    if (working.current) return;
    if (dirty) { if (!confirm.current?.open) confirm.current?.showModal(); }
    else void perform("Close profile", close);
  }
  function rememberCheck(result: ProfileCheck) {
    if (result.status === "ok" || result.status === "needs_host_key" || result.status === "changed_host_key" || result.pinnedFingerprint || result.presentedFingerprint) {
      setObservation(result);
    }
  }
  function test() {
    if (!valid() || locked) return;
    void perform("Test connection", async () => {
      const result = await profileApi.test(draft.draftId, fields);
      setCheck(result); rememberCheck(result); setNote(checkNote(result, false));
    });
  }
  function pin() {
    if (!expected.trim() || observation?.status !== "needs_host_key" || !valid() || locked) return;
    void perform("Verify host key", async () => {
      const result = await profileApi.pin(draft.draftId, fields, expected.trim());
      if (result.status === "ok" && result.pinnedFingerprint) {
        setObservedPin({ scope, fingerprint: result.pinnedFingerprint });
        setExpected(""); setCheck(null); setObservation(result);
      } else if (result.status !== "error" || result.presentedFingerprint !== observation.presentedFingerprint) {
        rememberCheck(result);
      }
      setNote(checkNote(result, true));
    });
  }
  function credential(reconciling = false) {
    if (locked || (reconciling ? !unconfirmed : unconfirmed || !valid())) return;
    const requested = reconciling ? draft.fields : fields;
    void perform(reconciling ? "Check status" : "Native credential entry", async () => {
      const next = await (reconciling ? profileApi.reconcile : profileApi.credential)(draft.draftId, requested);
      const adoptedNewProfile = reconciling && draft.profileId === null && next.profileId !== null && !next.credentialOutcomeUnconfirmed;
      if (next.draftId !== draft.draftId || (next.profileId !== draft.profileId && !adoptedNewProfile) || next.revision < draft.revision) {
        setNote({ title: "Credential binding unavailable", message: "The native handoff returned a different profile revision. Reopen this profile.", tone: "error" });
        return;
      }
      const changed = next.revision !== draft.revision || next.credentialAttached !== draft.credentialAttached
        || next.credentialSessionOverride !== draft.credentialSessionOverride || next.credentialPending !== draft.credentialPending
        || next.credentialOutcomeUnconfirmed !== draft.credentialOutcomeUnconfirmed || next.fields.storage !== requested.storage;
      const keepEdits = reconciling && JSON.stringify(fields) !== JSON.stringify(requested);
      setDraft(next);
      if (!keepEdits) setFields(next.fields);
      const savedRevisionChanged = adoptedNewProfile || next.revision > draft.revision;
      if (next.profileId && !next.credentialPending && !next.credentialOutcomeUnconfirmed
        && (savedRevisionChanged || (!fieldsEdited && !keepEdits))) setSavedFields(next.fields);
      if (!changed) {
        // Replacing a temporary or pending value can leave the public attachment status unchanged.
        if (next.credentialPending || next.credentialSessionOverride) {
          setCheck(previous => previous?.status === "ok" ? null : previous);
          setNote(previous => previous?.title === "Connection test passed" ? null : previous);
        }
        return;
      }
      setCheck(null);
      if (next.credentialOutcomeUnconfirmed) { setNote(null); return; }
      if (next.credentialPending) {
        setNote(reconciling ? { title: "Credential update still pending", message: "The native draft holds the credential. Choose Save profile to try again.", tone: "info" }
          : { title: "Credential ready for this target", message: "Save the profile to keep the credential in the selected storage.", tone: "info" });
      } else if (next.credentialSessionOverride) {
        setNote({ title: "Session-only credential active", message: "The temporary credential expires when DataStratum exits.", tone: "info" });
      } else {
        setNote({ title: reconciling ? "Credential status confirmed" : "Credential status updated",
          message: next.credentialAttached ? "A credential is attached to this saved target." : "This target has no attached credential.", tone: "info" });
      }
      if (next.profileId && !next.credentialPending) await reload();
    });
  }
  function primary() {
    if (working.current) return;
    if (active && activeTarget && draft.profileId) {
      void perform("Disconnect", async () => {
        try {
          if (!await disconnect(activeTarget)) return;
          setCheck(null);
          setNote({ title: "Session disconnected", message: "The local connection profile is available to edit.", tone: "info" });
        } catch (reason) {
          setNote({ title: "Disconnect confirmation unavailable", message: safeMessage(reason), tone: "warn" });
        }
      });
      return;
    }
    if (!valid()) return;
    if (needsSave && !unconfirmed) {
      void perform("Save profile", async () => {
        const next = await profileApi.save(draft.draftId, fields);
        if (next.draftId !== draft.draftId || (!next.profileId && !next.credentialOutcomeUnconfirmed) || (draft.profileId && next.profileId !== draft.profileId)) {
          await reload();
          setNote({ title: "Save result unavailable", message: "Reopen this profile to verify its saved revision.", tone: "error" });
          return;
        }
        setDraft(next); setFields(next.fields);
        if (next.credentialOutcomeUnconfirmed) { setNote(null); return; }
        setSavedFields(next.fields);
        await reload();
        setNote({ title: "Profile saved on this device", message: differentActive ? "Disconnect the active session before connecting this profile."
          : failedCheck || trustBlocked || noVault ? "Resolve the connection issue and test again." : "Choose Connect to open a database session.", tone: "info" });
      });
    } else if (!needsSave && !unconfirmed && !unknown && !differentActive && !failedCheck && !trustBlocked && !noVault) {
      void perform("Connect", async () => {
        const next = await profileApi.connect(draft.draftId, fields);
        if (next.state === "connected" && next.target.connectionId === draft.profileId && next.target.connectionRevision === draft.revision) {
          accept(next);
          setNote({ title: "Session connected", message: next.target.connectionName + " · " + next.target.database, tone: "pass" });
        } else setNote({ title: "Session not confirmed", message: "The native session does not match this saved profile revision.", tone: "warn" });
        await reload();
      });
    }
  }
  const shared = { fields, change, locked, reject: () => setNote({ title: "Use individual connection fields",
    message: "Enter a hostname and database user separately. Use trusted native entry for the credential.", tone: "warn" }) };
  const primaryText = active ? "Disconnect" : needsSave ? "Save profile" : "Connect";
  const preventsConnect = !needsSave && !active && (differentActive || unknown || failedCheck || trustBlocked || noVault);
  return <>
    <header className="sheet-head"><div className="title-icon"><Icon name="database" /></div>
      <div><div className="eyebrow">PostgreSQL</div><h1 id="sheet-title">{draft.profileId ? "Edit connection" : "New connection"}</h1></div>
      <button className="icon-button" id="close-profile" aria-label="Close connection setup" disabled={!!busy} onClick={closeRequested}><Icon name="close" /></button></header>
    <div className="profile-tabs" role="tablist" aria-label="Profile settings" onKeyDown={navigateTabs}>
      {(["profile", "trust"] as const).map(key => <button key={key} id={`tab-${key}`} role="tab" aria-selected={tab === key}
        aria-controls={`panel-${key}`} tabIndex={tab === key ? 0 : -1} onClick={() => showTab(key)}>
        <Icon name={key === "profile" ? "sliders" : "shield"} />{key === "profile" ? "Profile" : "Transport & trust"}</button>)}
    </div>
    <div className="sheet-body" ref={scroller}><div className="main-panel">
      <section id="panel-profile" role="tabpanel" aria-labelledby="tab-profile" hidden={tab !== "profile"}>
        <ProfilePanel {...shared} vaultAvailable={draft.vaultAvailable} attached={attached} credentialPending={draft.credentialPending}
          sessionOverride={sessionOverride} unconfirmed={unconfirmed} storageOpen={storageOpen}
          toggleStorage={() => setStorageOpen(open => !open)} credential={() => credential()} /></section>
      <section id="panel-trust" role="tabpanel" aria-labelledby="tab-trust" hidden={tab !== "trust"}>
        <TransportPanel {...shared} pinned={pinned} check={observation} expected={expected} setExpected={setExpected} pin={pin} /></section>
    </div><ConnectionPath fields={fields} active={active} unknown={unknown} tested={check?.status === "ok"} pinned={pinned} check={observation} /></div>
    {unconfirmed && <div className="profile-feedback" data-tone="warn" role="status"><Icon name="warning" /><div>
      <strong>Credential outcome unconfirmed</strong><p>Check the original native item to confirm the outcome before another credential update.</p></div>
      <button className="text-button" disabled={locked} onClick={() => credential(true)}>Check status</button></div>}
    {(note || !unconfirmed && (differentActive || noVault)) && <div className="profile-feedback" data-tone={note?.tone ?? "warn"} role="status">
      <Icon name={note?.tone === "pass" ? "check" : note?.tone === "info" ? "info" : "warning"} /><div>
        <strong>{note?.title ?? (noVault ? "System keychain unavailable" : "Another session is active")}</strong>
        <p>{note?.message ?? (noVault ? "Choose session-only storage or restore access to the system keychain."
          : "Disconnect the active session before connecting this profile.")}{note?.code && <span className="error-code">SQLSTATE {note.code}</span>}</p></div>
      {note?.action && <button className="text-button" onClick={() => showTab(note.action!, "tab-" + note.action)}>
        {note.action === "trust" ? "Inspect transport" : "Inspect credential"}</button>}
    </div>}
    <footer className="sheet-foot"><div className="profile-state"><Icon name="laptop" /><div>
      <strong>{busy ? busy + "…" : !draft.profileId ? "Unsaved profile" : dirty ? "Unsaved changes" : "Saved on this device"}</strong>
      {needsSave && <small>Profile settings stay on this device</small>}</div></div>
      <button className="btn" disabled={locked} onClick={test}><Icon name="activity" />Test connection</button>
      <button className="btn primary" disabled={!!busy || preventsConnect || (unconfirmed && !active) || (unknown && !!draft.profileId)}
        onKeyDown={event => { if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault(); }}
        onClick={event => { if (event.detail < 2) primary(); }}>{primaryText}</button></footer>
    <dialog ref={confirm} className="profile-confirm" aria-labelledby="discard-heading"
      onCancel={event => { event.preventDefault(); event.stopPropagation(); confirm.current?.close(); }}>
      <div className="confirm-body"><h2 id="discard-heading">Discard profile changes?</h2><p>Your edits to this connection profile have not been saved.</p></div>
      <footer className="confirm-foot"><button className="btn" autoFocus onClick={() => confirm.current?.close()}>Keep editing</button>
        <button className="btn primary" onClick={() => { confirm.current?.close(); void perform("Discard changes", close); }}>Discard changes</button></footer>
    </dialog>
  </>;
}
